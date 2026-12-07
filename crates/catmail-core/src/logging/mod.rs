//! Frontend and engine logging (`docs/architecture/logging.md`).
//!
//! Writes `RUST_LOG` output to `stderr` (defaulting to `warn`) and logs key engine and
//! frontend events to `catmail.log` in the data directory under an exclusive process lock.
//! Startup headers record system metadata (`system`) and build version (`version`).

pub(crate) mod system;
pub(crate) mod version;

use std::fs::{self, File, TryLockError};
use std::io::{self, Write as _};
use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

use catmail_store::private_file_options;
use tracing_subscriber::fmt::writer::OptionalWriter;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;
use tracing_subscriber::{EnvFilter, Layer as _};

use crate::Config;

/// Default file filter for core crates unless `CATMAIL_LOG` overrides it; frontends append
/// their own directives.
const ENGINE_FILTER: &str = "warn,catmail_core=info,catmail_proto=info,catmail_store=info";
const FILE_NAME: &str = "catmail.log";
/// Rotated previous log file once the active file exceeds [`MAX_FILE_LEN`].
const OLD_FILE_NAME: &str = "catmail.1.log";
/// Lock file held exclusively by the process currently writing `catmail.log`.
const LOCK_NAME: &str = "lock";
/// Rotation threshold per log file; active plus rotated files use at most ~2x this size.
const MAX_FILE_LEN: u64 = 8 * 1024 * 1024;

/// Initialized once [`write_file`] opens the log file.
static FILE: OnceLock<LogFile> = OnceLock::new();

/// Initializes global `tracing` subscribers for `stderr` and optional file logging (opened
/// later by [`write_file`]), plus panic logging.
///
/// `frontend_filter` appends `EnvFilter` directives for the calling frontend. Call once
/// at the start of `main`.
pub fn init(frontend_filter: &str) {
    let stderr = tracing_subscriber::fmt::layer()
        .with_writer(io::stderr)
        .with_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")));
    let file = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        // Drop events emitted before the log file opens (or if opening fails).
        .with_writer(|| OptionalWriter::from(FILE.get()))
        .with_filter(
            EnvFilter::try_from_env("CATMAIL_LOG")
                .unwrap_or_else(|_| EnvFilter::new(format!("{ENGINE_FILTER},{frontend_filter}"))),
        );
    tracing_subscriber::registry()
        .with(stderr)
        .with(file)
        .init();
    log_panics();
}

/// Opens `catmail.log` in `config`'s data directory for `frontend` and logs build and
/// host diagnostics; does nothing if another process holds the log lock.
pub fn write_file(config: &Config, frontend: &str) {
    let Some(file) = open_in(config, MAX_FILE_LEN) else {
        return;
    };
    if FILE.set(file).is_err() {
        return;
    }
    tracing::info!(
        frontend,
        version = env!("CARGO_PKG_VERSION"),
        commit = version::COMMIT,
        profile = env!("CATMAIL_BUILD_PROFILE"),
        target = env!("CATMAIL_BUILD_TARGET"),
        rustc = env!("CATMAIL_BUILD_RUSTC"),
        pid = std::process::id(),
        "started"
    );
    tracing::info!(
        os = system::os(),
        kernel = system::kernel(),
        session = system::session(),
        locale = system::locale(),
        cpus = std::thread::available_parallelism().map_or(0, |n| n.get()),
        // Log timestamps are UTC; include local offset for correlating user reports.
        utc_offset = %jiff::ZonedDateTime::now().offset(),
        data_dir = %config.data_dir().display(),
        "running on"
    );
}

/// Opens the log file in `config`'s data directory after validating ownership (the CLI
/// starts logging before opening the engine, so it must reject untrusted symlinks).
/// Returns `None` if another process holds the lock or directory setup fails.
fn open_in(config: &Config, max_len: u64) -> Option<LogFile> {
    crate::engine::config::create_data_dir(config.data_dir()).ok()?;
    let dir = config.log_dir();
    LogFile::open(&dir, max_len, home())
        .inspect_err(|e| tracing::warn!(error = %e, dir = %dir.display(), "can't keep a log file"))
        .ok()?
}

/// Returns the home directory prefix with a trailing separator to redact as `~`, or `None`
/// if home is the filesystem root.
fn home() -> Option<String> {
    let dirs = directories::BaseDirs::new()?;
    let home = dirs.home_dir();
    home.parent()?;
    Some(format!("{}{MAIN_SEPARATOR}", home.display()))
}

/// Installs a panic hook that writes panics directly to `FILE` (bypassing `tracing` to
/// avoid re-entrant panics) before calling the previous hook.
fn log_panics() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(file) = FILE.get() {
            let backtrace = std::backtrace::Backtrace::force_capture();
            let thread = std::thread::current();
            let name = thread.name().unwrap_or("unnamed");
            let _ = file.write(format!("thread '{name}' {info}\n{backtrace}\n").as_bytes());
        }
        default(info);
    }));
}

/// Unbuffered rotating log writer for [`FILE_NAME`] -> [`OLD_FILE_NAME`].
///
/// Writes each event unbuffered so crash diagnostics survive, and replaces the user's home
/// directory prefix with `~` before writing so shared logs omit the OS username.
struct LogFile {
    path: PathBuf,
    old: PathBuf,
    max_len: u64,
    home: Option<String>,
    current: Mutex<Current>,
    _lock: File,
}

struct Current {
    /// `None` if reopening failed after rotating the previous file.
    file: Option<File>,
    len: u64,
}

impl LogFile {
    /// Opens or creates the log file in `dir` (whose parent must exist), returning `None` if
    /// another process holds the lock.
    fn open(dir: &Path, max_len: u64, home: Option<String>) -> io::Result<Option<Self>> {
        catmail_store::create_private_dir(dir)?;
        let lock = private_file_options()
            .write(true)
            .truncate(false)
            .open(dir.join(LOCK_NAME))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(e)) => return Err(e),
        }
        let path = dir.join(FILE_NAME);
        let file = private_file_options().append(true).open(&path)?;
        let len = file.metadata()?.len();
        Ok(Some(Self {
            path,
            old: dir.join(OLD_FILE_NAME),
            max_len,
            home,
            current: Mutex::new(Current {
                file: Some(file),
                len,
            }),
            _lock: lock,
        }))
    }

    /// Writes `buf` to the log file, rotating to [`OLD_FILE_NAME`] first if appending
    /// would exceed `self.max_len`.
    fn write(&self, buf: &[u8]) -> io::Result<usize> {
        let shown = self.show_home(buf);
        let bytes = shown.as_deref().unwrap_or(buf);
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        if current.len > 0 && current.len + bytes.len() as u64 > self.max_len {
            // Close the handle before renaming because Windows rejects renaming open files.
            current.file = None;
            current.len = 0;
            // Truncate in place if another process holds the file open and blocks rename.
            let _ = fs::rename(&self.path, &self.old);
            let file = private_file_options()
                .write(true)
                .truncate(true)
                .open(&self.path);
            current.file = file.ok();
        }
        if let Some(file) = current.file.as_mut() {
            file.write_all(bytes)?;
            current.len += bytes.len() as u64;
        }
        Ok(buf.len())
    }

    /// Replaces the home directory prefix in `buf` with `~`, if present.
    fn show_home(&self, buf: &[u8]) -> Option<Vec<u8>> {
        let home = self.home.as_deref()?;
        let text = std::str::from_utf8(buf).ok()?;
        text.contains(home).then(|| {
            text.replace(home, &format!("~{MAIN_SEPARATOR}"))
                .into_bytes()
        })
    }
}

impl io::Write for &LogFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        LogFile::write(self, buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(path: PathBuf) -> String {
        fs::read_to_string(path).unwrap()
    }

    fn open(dir: &Path, max_len: u64) -> LogFile {
        LogFile::open(dir, max_len, None).unwrap().unwrap()
    }

    #[test]
    fn a_long_file_makes_way_for_a_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        let file = open(&logs, 10);
        file.write(b"first\n").unwrap();
        file.write(b"second\n").unwrap();
        file.write(b"third\n").unwrap();
        assert_eq!(read(logs.join(OLD_FILE_NAME)), "second\n");
        assert_eq!(read(logs.join(FILE_NAME)), "third\n");
    }

    #[test]
    fn a_launch_continues_the_file_and_counts_what_is_there() {
        let dir = tempfile::tempdir().unwrap();
        open(dir.path(), 10).write(b"before\n").unwrap();
        open(dir.path(), 10).write(b"after\n").unwrap();
        assert_eq!(read(dir.path().join(OLD_FILE_NAME)), "before\n");
        assert_eq!(read(dir.path().join(FILE_NAME)), "after\n");
    }

    #[test]
    fn an_event_longer_than_the_limit_is_kept_whole() {
        let dir = tempfile::tempdir().unwrap();
        open(dir.path(), 4).write(b"longer than four\n").unwrap();
        assert_eq!(read(dir.path().join(FILE_NAME)), "longer than four\n");
    }

    #[test]
    fn a_new_data_directory_gets_its_log() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::with_data_dir(dir.path().join("new").join("data"));
        let file = open_in(&config, 10).unwrap();
        file.write(b"first\n").unwrap();
        assert_eq!(read(config.log_dir().join(FILE_NAME)), "first\n");
    }

    #[cfg(unix)]
    #[test]
    fn nothing_is_written_in_a_data_directory_of_another_user() {
        use std::os::unix::fs::MetadataExt as _;
        // Verify ownership checks reject symlinks into shared world-writable directories.
        let shared = Path::new("/tmp");
        let root_owned = fs::metadata(shared).is_ok_and(|m| m.uid() == 0);
        if rustix::process::geteuid().is_root() || !root_owned {
            return;
        }
        // Simulate a symlink inside a shared directory pointing to another user's dir.
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("catmail");
        std::os::unix::fs::symlink(shared, &data).unwrap();
        assert!(open_in(&Config::with_data_dir(&data), 10).is_none());
    }

    #[test]
    fn one_process_at_a_time_writes_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let writing = open(dir.path(), 10);
        assert!(LogFile::open(dir.path(), 10, None).unwrap().is_none());
        drop(writing);
        assert!(LogFile::open(dir.path(), 10, None).unwrap().is_some());
    }

    #[test]
    fn the_home_directory_shows_as_a_tilde() {
        let dir = tempfile::tempdir().unwrap();
        let home = format!("{MAIN_SEPARATOR}home{MAIN_SEPARATOR}someone{MAIN_SEPARATOR}");
        let file = LogFile::open(dir.path(), 100, Some(home.clone()))
            .unwrap()
            .unwrap();
        let line = format!("data_dir={home}.local and {home}x\n");
        assert_eq!(file.write(line.as_bytes()).unwrap(), line.len());
        let tilde = format!("~{MAIN_SEPARATOR}");
        assert_eq!(
            read(dir.path().join(FILE_NAME)),
            format!("data_dir={tilde}.local and {tilde}x\n")
        );
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_can_read_the_log() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        open(&logs, 10);
        let mode = |path: PathBuf| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(logs.clone()), 0o700);
        assert_eq!(mode(logs.join(FILE_NAME)), 0o600);
    }
}
