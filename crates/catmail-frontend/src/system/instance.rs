//! Single-instance coordination per data directory.
//!
//! - The first launch acquires the data directory lock for its engine and listens on a local Unix socket.
//! - Later launches forward activation requests over that socket and exit immediately.
//! - Only the current user can access the socket because the data directory (or runtime fallback) is private.
//! - When the data directory path exceeds the Unix socket length limit, the socket lives in the
//!   user's runtime directory under a deterministic hash of the path. See `docs/architecture/background.md`.

use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use catmail_core::{Config, DataDirLock};
use futures_channel::mpsc;
use serde::{Deserialize, Serialize};

#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(windows)]
use uds_windows::{UnixListener, UnixStream};

/// Grants foreground-focus permission on Windows so the running instance can raise its window
/// when handling a forwarded request.
#[cfg(windows)]
#[allow(unsafe_code, reason = "a Win32 call")]
fn let_the_app_take_the_focus() {
    use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    // SAFETY: Calling `AllowSetForegroundWindow(ASFW_ANY)` is safe; it fails harmlessly if this process lacks foreground rights.
    if let Err(e) = unsafe { AllowSetForegroundWindow(ASFW_ANY) } {
        tracing::debug!(error = %e, "can't let the app take the focus");
    }
}

const SOCKET: &str = "gui.sock";
/// Maximum socket path length; `sun_path` holds 108 bytes on Linux/Windows and 104 bytes on macOS including NUL.
const MAX_SOCKET_PATH: usize = 100;
/// Protocol version; increment when breaking request or reply serialization.
const VERSION: u32 = 2;
/// Timeout for reading or writing a single socket message.
const PATIENCE: Duration = Duration::from_secs(5);
/// Maximum wait for a starting instance to bind its socket after taking the lock;
/// longer waits indicate a non-GUI process such as the CLI.
const STARTING: Duration = Duration::from_secs(1);
/// Maximum wait for a quitting instance to close its MCP server (up to 5 s) and release the data directory lock.
const QUITTING: Duration = Duration::from_secs(30);
/// Maximum byte length accepted for a single-line JSON request.
const MAX_REQUEST: u64 = 64 * 1024;

/// Request forwarded from a secondary launch to the running instance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "request", rename_all = "snake_case")]
pub enum Request {
    /// Focus and show the main window; on Wayland, carries an activation token so the existing
    /// instance can raise its window.
    Activate { activation_token: Option<String> },
}

impl Request {
    /// Creates an activation request carrying `XDG_ACTIVATION_TOKEN` when running on Linux or FreeBSD.
    pub fn activate() -> Self {
        let activation_token = cfg!(any(target_os = "linux", target_os = "freebsd"))
            .then(|| std::env::var("XDG_ACTIVATION_TOKEN").ok())
            .flatten()
            .filter(|v| !v.is_empty());
        Self::Activate { activation_token }
    }
}

#[derive(Serialize, Deserialize)]
struct Envelope {
    version: u32,
    #[serde(flatten)]
    request: Request,
}

/// Parsed before the full request so mismatched protocol versions return a clear version error.
#[derive(Deserialize)]
struct Version {
    version: u32,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Reply {
    error: Option<String>,
    /// Signals that the running instance is shutting down; the caller waits for the lock to
    /// clear and takes over. `error` remains populated for older clients.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    quitting: bool,
}

impl Reply {
    fn error(error: String) -> Self {
        Self {
            error: Some(error),
            quitting: false,
        }
    }

    fn quitting() -> Self {
        Self {
            error: Some("it is quitting".to_owned()),
            quitting: true,
        }
    }
}

/// Error returned when handing a request to the running instance fails.
#[derive(Debug, thiserror::Error)]
pub enum HandError {
    #[error("the running catmail didn't answer")]
    NoAnswer(#[source] io::Error),
    #[error("the running catmail refused: {0}")]
    Refused(String),
}

/// Stream of incoming requests from secondary launches in arrival order.
pub type Requests = mpsc::UnboundedReceiver<Request>;

pub enum Claim {
    /// Another running instance accepted the request; this launch can exit.
    Handed,
    /// This launch owns the data directory lock and receives future requests on `requests`
    /// (`None` if socket binding failed).
    First {
        lock: DataDirLock,
        requests: Option<Requests>,
    },
    /// The data directory is held by a non-GUI process (such as the CLI) or cannot be opened;
    /// engine initialization reports the cause.
    Unavailable,
}

/// Acquires the data directory lock for this launch, or forwards `request` to the running instance.
pub fn claim(config: &Config, request: &Request) -> Result<Claim, HandError> {
    claim_in(config, runtime_dir().as_deref(), request)
}

/// Internal entry point for [`claim`] that accepts an explicit fallback `runtime` directory.
fn claim_in(
    config: &Config,
    runtime: Option<&Path>,
    request: &Request,
) -> Result<Claim, HandError> {
    // Prepare the directory once; lock acquisition retries below, and engine startup reports directory errors.
    if config.prepare_data_dir().is_err() {
        return Ok(Claim::Unavailable);
    }
    let start = Instant::now();
    let mut quitting = false;
    loop {
        match config.lock() {
            Ok(lock) => {
                // Holding the data directory lock guarantees no other instance is serving the socket.
                let requests = socket_path(config.data_dir(), runtime)
                    .and_then(|socket| serve(&socket))
                    .inspect_err(
                        |e| tracing::warn!(error = %e, "other launches won't find this one"),
                    )
                    .ok();
                return Ok(Claim::First { lock, requests });
            }
            Err(catmail_core::Error::AlreadyRunning(_)) => {}
            Err(_) => return Ok(Claim::Unavailable),
        }
        // Retry while another instance holds the lock, even if it is quitting, because another
        // waiting launch may take over first.
        if let Ok(socket) = socket_path(config.data_dir(), runtime) {
            match hand(&socket, request)? {
                Handing::Taken => return Ok(Claim::Handed),
                Handing::Quitting => quitting = true,
                Handing::Nobody => {}
            }
        }
        if start.elapsed() >= if quitting { QUITTING } else { STARTING } {
            return Ok(Claim::Unavailable);
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// Returns the socket path for `dir` (which must exist), falling back to `runtime` when the path
/// exceeds [`MAX_SOCKET_PATH`]. Canonicalizes `dir` so symlinks and relative paths resolve to the
/// same deterministic FNV-1a hashed socket name across builds.
fn socket_path(dir: &Path, runtime: Option<&Path>) -> io::Result<PathBuf> {
    let dir = dunce::canonicalize(dir)?;
    let inside = dir.join(SOCKET);
    if inside.as_os_str().len() < MAX_SOCKET_PATH {
        return Ok(inside);
    }
    let runtime = runtime.ok_or_else(|| {
        io::Error::other(
            "the data directory's path is too long for a socket, and there is no runtime directory",
        )
    })?;
    let name = format!(
        "catmail-{:016x}.sock",
        crate::fnv1a(dir.as_os_str().as_encoded_bytes().iter().copied())
    );
    Ok(runtime.join(name))
}

/// Returns the user-private runtime socket directory (`$XDG_RUNTIME_DIR` on Linux/FreeBSD,
/// avoiding `/tmp`; per-user temporary directory elsewhere).
fn runtime_dir() -> Option<PathBuf> {
    if cfg!(any(target_os = "linux", target_os = "freebsd")) {
        directories::BaseDirs::new()?
            .runtime_dir()
            .map(Path::to_path_buf)
    } else {
        Some(std::env::temp_dir())
    }
}

/// Outcome of attempting to hand a request to an existing instance.
enum Handing {
    Taken,
    Nobody,
    /// The running instance is shutting down and will release the data directory lock.
    Quitting,
}

fn hand(socket: &Path, request: &Request) -> Result<Handing, HandError> {
    // No listener exists if the socket is missing or stale.
    let Ok(stream) = UnixStream::connect(socket) else {
        return Ok(Handing::Nobody);
    };
    #[cfg(windows)]
    let_the_app_take_the_focus();
    let ask = || -> io::Result<Reply> {
        be_patient(&stream)?;
        write_line(
            &stream,
            &Envelope {
                version: VERSION,
                request: request.clone(),
            },
        )?;
        Ok(serde_json::from_str(&read_line(&stream)?)?)
    };
    match ask().map_err(HandError::NoAnswer)? {
        Reply { quitting: true, .. } => Ok(Handing::Quitting),
        Reply {
            error: Some(error), ..
        } => Err(HandError::Refused(error)),
        Reply { error: None, .. } => Ok(Handing::Taken),
    }
}

/// Binds `socket` and spawns a background thread that forwards incoming requests.
fn serve(socket: &Path) -> io::Result<Requests> {
    // Remove any stale socket file left by an ungraceful exit.
    crate::fs::remove_if_present(socket)?;
    let listener = UnixListener::bind(socket)?;
    // Restrict socket permissions in case the user widened directory permissions.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
    }
    let (sender, requests) = mpsc::unbounded();
    thread::Builder::new()
        .name("catmail-instance".into())
        .spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => {
                        if let Err(e) = answer(&stream, &sender) {
                            tracing::debug!(error = %e, "bad request from another launch");
                        }
                    }
                    Err(e) => tracing::warn!(error = %e, "couldn't accept another launch"),
                }
            }
        })?;
    Ok(requests)
}

fn answer(stream: &UnixStream, sender: &mpsc::UnboundedSender<Request>) -> io::Result<()> {
    be_patient(stream)?;
    let line = read_line(stream)?;
    let reply = match serde_json::from_str::<Version>(&line).map(|v| v.version) {
        Ok(VERSION) => match serde_json::from_str::<Envelope>(&line) {
            Ok(Envelope { request, .. }) => match sender.unbounded_send(request) {
                Ok(()) => Reply::default(),
                // The receiver was dropped, so the instance is shutting down.
                Err(_) => Reply::quitting(),
            },
            Err(e) => Reply::error(format!("unknown request: {e}")),
        },
        Ok(version) => Reply::error(format!(
            "it speaks version {VERSION}, not {version}; quit it and start this one again"
        )),
        Err(e) => Reply::error(format!("unknown request: {e}")),
    };
    write_line(stream, &reply)
}

fn be_patient(stream: &UnixStream) -> io::Result<()> {
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.set_write_timeout(Some(PATIENCE))
}

fn write_line(mut stream: &UnixStream, message: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    stream.write_all(&line)
}

fn read_line(stream: &UnixStream) -> io::Result<String> {
    let mut line = String::new();
    BufReader::new(stream)
        .take(MAX_REQUEST)
        .read_line(&mut line)?;
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn activate(token: &str) -> Request {
        Request::Activate {
            activation_token: Some(token.into()),
        }
    }

    /// Claims the data directory lock when no other instance is running.
    fn first(config: &Config, runtime: Option<&Path>) -> (DataDirLock, Requests) {
        match claim_in(config, runtime, &activate("first")).unwrap() {
            Claim::First { lock, requests } => (lock, requests.expect("not serving")),
            Claim::Handed | Claim::Unavailable => panic!("nobody was running"),
        }
    }

    fn hands_over(config: &Config, runtime: Option<&Path>, mut requests: Requests) {
        assert!(matches!(
            claim_in(config, runtime, &activate("second")).unwrap(),
            Claim::Handed
        ));
        assert_eq!(requests.try_recv().ok(), Some(activate("second")));
    }

    #[test]
    fn a_second_launch_hands_its_request_to_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::with_data_dir(dir.path().join("data"));
        let (_lock, requests) = first(&config, None);
        hands_over(&config, None, requests);
    }

    #[test]
    fn a_socket_left_by_an_ended_run_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::with_data_dir(dir.path());
        drop(UnixListener::bind(dir.path().join(SOCKET)).unwrap());
        assert!(dir.path().join(SOCKET).exists());
        let (_lock, requests) = first(&config, None);
        hands_over(&config, None, requests);
    }

    #[test]
    fn a_data_directory_too_long_for_a_socket_still_has_one_app() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = tempfile::tempdir().unwrap();
        let data = dir
            .path()
            .join("a-data-directory-whose-path-is-longer".repeat(3));
        let config = Config::with_data_dir(&data);
        let (_lock, requests) = first(&config, Some(runtime.path()));
        let socket = socket_path(&data, Some(runtime.path())).unwrap();
        assert_eq!(socket.parent(), Some(runtime.path()));
        hands_over(&config, Some(runtime.path()), requests);
    }

    #[test]
    fn a_short_data_directory_keeps_its_socket() {
        let dir = tempfile::tempdir().unwrap();
        let socket = socket_path(dir.path(), None).unwrap();
        assert_eq!(
            socket,
            dunce::canonicalize(dir.path()).unwrap().join(SOCKET)
        );
        // Verify that FNV-1a hashing stays deterministic across builds.
        assert_eq!(crate::fnv1a(*b"/data"), 0x2e61_291c_e2d9_239e);
    }

    /// Skipped on Windows because creating symlinks requires elevated privileges.
    #[cfg(unix)]
    #[test]
    fn a_short_link_to_a_long_data_directory_finds_its_app() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = tempfile::tempdir().unwrap();
        let data = dir
            .path()
            .join("a-data-directory-whose-path-is-longer".repeat(3));
        let link = dir.path().join("d");
        std::fs::create_dir(&data).unwrap();
        std::os::unix::fs::symlink(&data, &link).unwrap();

        let (_lock, requests) = first(&Config::with_data_dir(&data), Some(runtime.path()));
        hands_over(
            &Config::with_data_dir(&link),
            Some(runtime.path()),
            requests,
        );
    }

    #[test]
    fn a_launch_waits_for_one_that_is_starting() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::with_data_dir(dir.path());
        // Simulate the brief window where the lock is held before the socket is bound.
        let lock = config.lock().unwrap();
        let socket = dir.path().join(SOCKET);
        let starting = thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            serve(&socket).unwrap()
        });
        assert!(matches!(
            claim(&config, &activate("second")).unwrap(),
            Claim::Handed
        ));
        let mut requests = starting.join().unwrap();
        assert_eq!(requests.try_recv().ok(), Some(activate("second")));
        drop(lock);
    }

    #[test]
    fn a_launch_waits_for_one_that_is_quitting_and_takes_over() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::with_data_dir(dir.path());
        let (lock, requests) = first(&config, None);
        // Simulate quitting by closing the request channel and releasing the lock after `STARTING` elapses.
        drop(requests);
        let quitting = thread::spawn(move || {
            thread::sleep(STARTING + Duration::from_millis(300));
            drop(lock);
        });
        let (_lock, requests) = first(&config, None);
        quitting.join().unwrap();
        hands_over(&config, None, requests);
    }

    #[test]
    fn launches_waiting_for_one_that_is_quitting_find_the_one_that_takes_over() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::with_data_dir(dir.path());
        let (lock, requests) = first(&config, None);
        drop(requests);
        let waiting: Vec<_> = (0..2)
            .map(|_| {
                let config = config.clone();
                thread::spawn(move || claim_in(&config, None, &activate("second")).unwrap())
            })
            .collect();
        // Wait until both waiting launches receive the quitting reply.
        thread::sleep(Duration::from_millis(300));
        drop(lock);
        let claims: Vec<_> = waiting.into_iter().map(|w| w.join().unwrap()).collect();
        let mut firsts = claims.into_iter().filter_map(|claim| match claim {
            Claim::First { lock, requests } => Some((lock, requests.unwrap())),
            Claim::Handed => None,
            Claim::Unavailable => panic!("the data directory was let go of"),
        });
        let (_lock, mut requests) = firsts.next().expect("one takes over");
        assert!(firsts.next().is_none());
        assert_eq!(requests.try_recv().ok(), Some(activate("second")));
    }

    #[test]
    fn a_launch_without_quitting_replies_still_reads_one_as_an_error() {
        #[derive(Deserialize)]
        struct Old {
            error: Option<String>,
        }
        let line = serde_json::to_string(&Reply::quitting()).unwrap();
        assert!(serde_json::from_str::<Old>(&line).unwrap().error.is_some());
        assert_eq!(
            serde_json::to_string(&Reply::default()).unwrap(),
            r#"{"error":null}"#
        );
    }

    #[test]
    fn a_data_directory_held_by_something_else_is_left_to_the_engine_to_report() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::with_data_dir(dir.path());
        // Simulate a CLI process holding the lock without listening on a socket.
        let _cli = config.lock().unwrap();
        assert!(matches!(
            claim(&config, &activate("second")).unwrap(),
            Claim::Unavailable
        ));
    }

    #[test]
    fn another_version_is_told_rather_than_misread() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::with_data_dir(dir.path());
        let (_lock, mut requests) = first(&config, None);
        let stream = UnixStream::connect(dir.path().join(SOCKET)).unwrap();
        (&stream)
            .write_all(b"{\"version\":3,\"request\":\"something_new\"}\n")
            .unwrap();
        let reply: Reply = serde_json::from_str(&read_line(&stream).unwrap()).unwrap();
        assert!(reply.error.unwrap().contains("not 3"));
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn a_request_arrives_as_sent() {
        let request = Request::Activate {
            activation_token: Some("token".into()),
        };
        let line = serde_json::to_string(&Envelope {
            version: VERSION,
            request: request.clone(),
        })
        .unwrap();
        assert!(line.starts_with("{\"version\":2,\"request\":\"activate\""));
        let back: Envelope = serde_json::from_str(&line).unwrap();
        assert_eq!(back.request, request);
    }
}
