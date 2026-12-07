//! Flatpak update monitoring and installation via `org.freedesktop.portal.Flatpak`.
//!
//! - `CreateUpdateMonitor` polls the remote every 30 minutes (or on portal schedule, skipped on
//!   metered networks) and emits `UpdateAvailable` with running, installed, and remote commits.
//!   Creating a new monitor does not force an earlier check.
//! - One monitor runs on a dedicated thread for the app's lifetime and recreates itself if the
//!   portal exits the bus.
//! - `Update` installs the remote commit after the first user confirmation dialog and reports
//!   `Progress` signals; updates requesting additional permissions are rejected. System updates
//!   require no password via polkit (`org.freedesktop.Flatpak.app-update`).
//! - `Spawn` with `LATEST_VERSION` launches the newly installed version after quitting ([`restart`]).

use std::collections::HashMap;
use std::ffi::OsString;
use std::time::Duration;

use futures_channel::mpsc;
use futures_util::{FutureExt as _, StreamExt as _, stream};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use super::tracker::{Commits, Progress, Tracker};
use super::{Error, Update};
use crate::system::portal_bus;

const PORTAL: &str = "org.freedesktop.portal.Flatpak";
const PORTAL_PATH: &str = "/org/freedesktop/portal/Flatpak";
const MONITOR: &str = "org.freedesktop.portal.Flatpak.UpdateMonitor";
/// Request handle token naming the update monitor D-Bus object.
const TOKEN: &str = "catmail_updates";
/// Delay before recreating the update monitor after the portal exits the bus.
const AGAIN: Duration = Duration::from_secs(60);
/// `FLATPAK_SPAWN_FLAGS_LATEST_VERSION` flag instructing the portal to launch the installed version.
const LATEST_VERSION: u32 = 2;
/// Executable name defined in the Flatpak manifest.
const COMMAND: &str = "catmail-gui";

/// Handle to the running Flatpak update monitor thread.
pub struct Updates {
    installs: mpsc::UnboundedSender<()>,
}

impl Updates {
    /// Requests installation of the available update; status updates arrive via the watch callback.
    pub fn install(&self) {
        let _ = self.installs.unbounded_send(());
    }
}

/// Starts a background thread that monitors Flatpak updates and invokes `said` when status changes.
/// Returns `None` outside Flatpak or if the thread fails to spawn.
pub fn watch(said: impl Fn(Option<Update>) + Send + 'static) -> Option<Updates> {
    if !crate::in_flatpak() {
        return None;
    }
    let (installs, asked) = mpsc::unbounded();
    let started = std::thread::Builder::new()
        .name("catmail-updates".into())
        .spawn(move || {
            pollster::block_on(async {
                match zbus::Connection::session().await {
                    Ok(bus) => follow(&bus, &said, asked, AGAIN).await,
                    Err(e) => tracing::warn!(error = %e, "no session bus; no updates"),
                }
            });
        });
    if let Err(e) = started {
        tracing::warn!(error = %e, "couldn't start watching for updates");
        return None;
    }
    Some(Updates { installs })
}

/// Launches the newly installed Flatpak version (`catmail-gui`) while forwarding `CATMAIL_*` and
/// `RUST_LOG` environment variables. Blocks until the portal spawns the process, which waits for
/// this instance to release the data directory lock.
pub fn restart() -> Result<(), Error> {
    if !crate::in_flatpak() {
        return Err(Error::NotInFlatpak);
    }
    let started = zbus::blocking::Connection::session().and_then(|bus| {
        pollster::block_on(spawn_latest(bus.inner(), carried(std::env::vars_os())))
    });
    match started {
        Ok(pid) => {
            tracing::info!(pid, "started the installed version");
            Ok(())
        }
        Err(e) => Err(Error::Other(e.to_string())),
    }
}

/// Maintains an update monitor, recreating it after `again` when the portal leaves the bus.
/// Exits if creating the monitor fails.
async fn follow(
    bus: &zbus::Connection,
    said: &impl Fn(Option<Update>),
    mut asked: mpsc::UnboundedReceiver<()>,
    again: Duration,
) {
    let mut tracker = Tracker::default();
    loop {
        if let Err(e) = monitor(bus, said, &mut asked, &mut tracker).await {
            tracing::warn!(error = %e, "couldn't watch for updates; no updates");
            return;
        }
        tracing::info!(
            ?again,
            "the Flatpak portal left; watching for updates again after a while"
        );
        if let Some(failed) = tracker.portal_left() {
            said(Some(failed));
        }
        // Blocking sleep is safe because this thread runs no other tasks.
        std::thread::sleep(again);
    }
}

/// Events processed by the update monitor loop.
enum News {
    Available(zbus::Message),
    Progress(zbus::Message),
    Install,
    PortalLeft,
}

/// Creates one update monitor and processes signals until the portal leaves the bus (`Ok`).
async fn monitor(
    bus: &zbus::Connection,
    said: &impl Fn(Option<Update>),
    asked: &mut mpsc::UnboundedReceiver<()>,
    tracker: &mut Tracker,
) -> zbus::Result<()> {
    let path = monitor_path(&portal_bus::unique_name(bus)?, TOKEN);
    let monitor = portal_bus::proxy(bus, PORTAL, &path, MONITOR).await?;
    // Subscribe before calling `CreateUpdateMonitor` so early signals are not missed.
    let available = monitor.receive_signal("UpdateAvailable").await?;
    let progress = monitor.receive_signal("Progress").await?;
    let portal = portal_bus::proxy(bus, PORTAL, PORTAL_PATH, PORTAL).await?;
    let options = HashMap::from([("handle_token", Value::from(TOKEN))]);
    let reply = portal
        .call_method("CreateUpdateMonitor", &(options,))
        .await?;
    let handle: OwnedObjectPath = reply.body().deserialize()?;
    if handle.as_str() != path {
        return Err(zbus::Error::Failure(format!(
            "the portal's monitor is at {}, not {path}",
            handle.as_str()
        )));
    }
    let left = portal_bus::left(bus, &reply).await?;
    tracing::info!("watching for updates");
    let mut news = stream::select(
        stream::select(available.map(News::Available), progress.map(News::Progress)),
        stream::select(
            asked.by_ref().map(|()| News::Install),
            left.into_stream().map(|()| News::PortalLeft),
        ),
    );
    while let Some(news) = news.next().await {
        let update = match news {
            News::Available(signal) => match commits(&signal) {
                Ok(commits) => {
                    tracing::info!(?commits, "the Flatpak portal found an update");
                    tracker.available(commits)
                }
                Err(e) => {
                    tracing::warn!(error = %e, "an update the portal found, unread");
                    continue;
                }
            },
            News::Progress(signal) => match progress_of(&signal) {
                Ok(progress) => {
                    if !matches!(progress, Progress::Running { .. }) {
                        tracing::info!(?progress, "installing the update ended");
                    }
                    tracker.progress(progress)
                }
                Err(e) => {
                    tracing::warn!(error = %e, "the update's progress, unread");
                    continue;
                }
            },
            News::Install => {
                said(Some(tracker.install()));
                tracing::info!("installing the update");
                // `Update` returns immediately while installation continues asynchronously.
                let none = HashMap::<&str, Value>::new();
                match monitor.call_method("Update", &("", none)).await {
                    Ok(_) => continue,
                    Err(e) => {
                        tracing::warn!(error = %e, "couldn't install the update");
                        Some(tracker.not_installing(e.to_string()))
                    }
                }
            }
            News::PortalLeft => return Ok(()),
        };
        said(update);
    }
    Ok(())
}

/// Builds the D-Bus object path for the portal's update monitor.
fn monitor_path(sender: &str, token: &str) -> String {
    portal_bus::handle_path(&format!("{PORTAL_PATH}/update_monitor"), sender, token)
}

/// Parses commit hashes from an `UpdateAvailable` signal.
fn commits(signal: &zbus::Message) -> zbus::Result<Commits> {
    let info: HashMap<String, OwnedValue> = signal.body().deserialize()?;
    let commit = |key| text(&info, key);
    Ok(Commits {
        running: commit("running-commit"),
        local: commit("local-commit"),
        remote: commit("remote-commit"),
    })
}

/// Parses installation progress from a `Progress` signal.
fn progress_of(signal: &zbus::Message) -> zbus::Result<Progress> {
    let info: HashMap<String, OwnedValue> = signal.body().deserialize()?;
    let number = |key| {
        info.get(key)
            .and_then(|value| value.downcast_ref::<u32>().ok())
            .unwrap_or(0)
    };
    Ok(match number("status") {
        0 => Progress::Running {
            op: number("op"),
            n_ops: number("n_ops"),
            percent: number("progress"),
        },
        1 => Progress::Empty,
        2 => Progress::Done,
        _ => Progress::Failed {
            error: text(&info, "error"),
            message: text(&info, "error_message"),
        },
    })
}

fn text(info: &HashMap<String, OwnedValue>, key: &str) -> String {
    info.get(key)
        .and_then(|value| value.downcast_ref::<&str>().ok())
        .unwrap_or_default()
        .to_owned()
}

/// Filters `vars` to `CATMAIL_*` and `RUST_LOG` for forwarding to the restarted instance.
fn carried(vars: impl Iterator<Item = (OsString, OsString)>) -> HashMap<String, String> {
    vars.filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .filter(|(name, _)| name.starts_with("CATMAIL_") || name == "RUST_LOG")
        .collect()
}

/// Asks the Flatpak portal to spawn the latest installed version and returns its PID.
async fn spawn_latest(bus: &zbus::Connection, envs: HashMap<String, String>) -> zbus::Result<u32> {
    // GLib expects NUL-terminated byte strings for `cwd` and `argv`.
    let nul_ended = |bytes: &[u8]| [bytes, b"\0"].concat();
    let cwd = std::env::current_dir().unwrap_or_else(|_| "/".into());
    let cwd = nul_ended(cwd.as_os_str().as_encoded_bytes());
    let argv = vec![nul_ended(COMMAND.as_bytes())];
    let fds = HashMap::<u32, zbus::zvariant::Fd<'_>>::new();
    let options = HashMap::<&str, Value>::new();
    let portal = portal_bus::proxy(bus, PORTAL, PORTAL_PATH, PORTAL).await?;
    let reply = portal
        .call_method("Spawn", &(cwd, argv, fds, envs, LATEST_VERSION, options))
        .await?;
    reply.body().deserialize()
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc as std_mpsc;

    use super::*;
    use crate::system::test_bus::Bus;
    use crate::system::update::Failure;
    use crate::system::update::tracker::ACCESS_DENIED;

    /// Maximum wait time for async portal responses in tests.
    const PATIENCE: Duration = Duration::from_secs(10);

    /// Calls received by the mock Flatpak portal.
    #[derive(Debug, PartialEq)]
    enum Asked {
        /// Update monitor created for `(caller, object_path)`.
        Monitor(String, String),
        Update,
        Spawn {
            argv: Vec<Vec<u8>>,
            envs: HashMap<String, String>,
            flags: u32,
        },
    }

    struct Portal(std_mpsc::Sender<Asked>);

    #[zbus::interface(name = "org.freedesktop.portal.Flatpak")]
    impl Portal {
        async fn create_update_monitor(
            &self,
            #[zbus(header)] header: zbus::message::Header<'_>,
            #[zbus(object_server)] server: &zbus::ObjectServer,
            options: HashMap<String, OwnedValue>,
        ) -> zbus::fdo::Result<OwnedObjectPath> {
            let failed = |e: &dyn std::fmt::Display| zbus::fdo::Error::Failed(e.to_string());
            let caller = header.sender().ok_or_else(|| failed(&"no sender"))?;
            let token: String = options["handle_token"]
                .downcast_ref()
                .map_err(|e| failed(&e))?;
            let path = monitor_path(caller, &token);
            server
                .at(path.as_str(), Monitor(self.0.clone()))
                .await
                .map_err(|e| failed(&e))?;
            let _ = self
                .0
                .send(Asked::Monitor(caller.to_string(), path.clone()));
            OwnedObjectPath::try_from(path).map_err(|e| failed(&e))
        }

        async fn spawn(
            &self,
            _cwd: Vec<u8>,
            argv: Vec<Vec<u8>>,
            _fds: HashMap<u32, zbus::zvariant::OwnedFd>,
            envs: HashMap<String, String>,
            flags: u32,
            _options: HashMap<String, OwnedValue>,
        ) -> u32 {
            let _ = self.0.send(Asked::Spawn { argv, envs, flags });
            42
        }
    }

    struct Monitor(std_mpsc::Sender<Asked>);

    #[zbus::interface(name = "org.freedesktop.portal.Flatpak.UpdateMonitor")]
    impl Monitor {
        async fn update(&self, _parent_window: &str, _options: HashMap<String, OwnedValue>) {
            let _ = self.0.send(Asked::Update);
        }
    }

    /// Registers the mock Flatpak portal on `bus` and returns its connection and recorded calls.
    fn portal(bus: &Bus) -> (zbus::blocking::Connection, std_mpsc::Receiver<Asked>) {
        let (asked, asks) = std_mpsc::channel();
        let portal = bus
            .connection()
            .name(PORTAL)
            .unwrap()
            .serve_at(PORTAL_PATH, Portal(asked))
            .unwrap()
            .build()
            .unwrap();
        (portal, asks)
    }

    /// Spawns `follow` against `bus` and returns the install trigger sender and observed updates.
    fn watching(
        bus: &Bus,
        again: Duration,
    ) -> (
        mpsc::UnboundedSender<()>,
        std_mpsc::Receiver<Option<Update>>,
    ) {
        let app: zbus::Connection = bus.connection().build().unwrap().into();
        let (installs, asked) = mpsc::unbounded();
        let (says, said) = std_mpsc::channel();
        std::thread::spawn(move || {
            let said = move |update| {
                let _ = says.send(update);
            };
            pollster::block_on(follow(&app, &said, asked, again));
        });
        (installs, said)
    }

    /// Emits signal `name` with `info` on the mock monitor `(caller, path)`.
    fn signal(
        portal: &zbus::blocking::Connection,
        (caller, path): &(String, String),
        name: &str,
        info: &[(&str, Value<'_>)],
    ) {
        let info: HashMap<&str, &Value<'_>> = info.iter().map(|(k, v)| (*k, v)).collect();
        portal
            .emit_signal(
                Some(caller.as_str()),
                path.as_str(),
                MONITOR,
                name,
                &(info,),
            )
            .unwrap();
    }

    fn monitor_made(asks: &std_mpsc::Receiver<Asked>) -> (String, String) {
        match asks.recv_timeout(PATIENCE).unwrap() {
            Asked::Monitor(caller, path) => (caller, path),
            other => panic!("asked {other:?}, not for a monitor"),
        }
    }

    fn available(running: &str, local: &str, remote: &str) -> [(&'static str, Value<'static>); 3] {
        [
            ("running-commit", Value::from(running.to_owned())),
            ("local-commit", Value::from(local.to_owned())),
            ("remote-commit", Value::from(remote.to_owned())),
        ]
    }

    #[test]
    fn an_update_found_is_installed_when_asked() {
        let bus = Bus::start();
        let (portal, asks) = portal(&bus);
        let (installs, said) = watching(&bus, AGAIN);
        let monitor = monitor_made(&asks);
        let next = || said.recv_timeout(PATIENCE).unwrap();

        signal(
            &portal,
            &monitor,
            "UpdateAvailable",
            &available("a", "a", "b"),
        );
        assert_eq!(next(), Some(Update::Available));

        installs.unbounded_send(()).unwrap();
        assert_eq!(next(), Some(Update::Installing(None)));
        assert_eq!(asks.recv_timeout(PATIENCE).unwrap(), Asked::Update);
        let running = [
            ("status", Value::from(0_u32)),
            ("op", Value::from(0_u32)),
            ("n_ops", Value::from(1_u32)),
            ("progress", Value::from(40_u32)),
        ];
        signal(&portal, &monitor, "Progress", &running);
        assert_eq!(next(), Some(Update::Installing(Some(40))));
        signal(
            &portal,
            &monitor,
            "Progress",
            &[("status", Value::from(2_u32))],
        );
        assert_eq!(next(), Some(Update::Ready));
    }

    #[test]
    fn a_refused_installation_says_why() {
        let bus = Bus::start();
        let (portal, asks) = portal(&bus);
        let (installs, said) = watching(&bus, AGAIN);
        let monitor = monitor_made(&asks);
        let next = || said.recv_timeout(PATIENCE).unwrap();

        signal(
            &portal,
            &monitor,
            "UpdateAvailable",
            &available("a", "a", "b"),
        );
        assert_eq!(next(), Some(Update::Available));
        installs.unbounded_send(()).unwrap();
        assert_eq!(next(), Some(Update::Installing(None)));
        let failed = [
            ("status", Value::from(3_u32)),
            ("error", Value::from(ACCESS_DENIED)),
            (
                "error_message",
                Value::from("Application update not allowed"),
            ),
        ];
        signal(&portal, &monitor, "Progress", &failed);
        assert_eq!(next(), Some(Update::Failed(Failure::NotAllowed)));
    }

    #[test]
    fn a_portal_that_comes_back_is_watched_again() {
        let bus = Bus::start();
        let (first, asks) = portal(&bus);
        let (_installs, said) = watching(&bus, Duration::from_millis(500));
        monitor_made(&asks);
        // Simulate the portal crashing and restarting on the bus before the retry timer elapses.
        drop(first);
        let (portal, asks) = portal(&bus);
        let monitor = monitor_made(&asks);
        signal(
            &portal,
            &monitor,
            "UpdateAvailable",
            &available("a", "b", "b"),
        );
        assert_eq!(said.recv_timeout(PATIENCE).unwrap(), Some(Update::Ready));
    }

    #[test]
    fn restarting_starts_the_latest_version_with_the_apps_variables() {
        let bus = Bus::start();
        let (_portal, asks) = portal(&bus);
        let app: zbus::Connection = bus.connection().build().unwrap().into();
        let envs = carried(
            [
                ("CATMAIL_DATA_DIR", "/data"),
                ("RUST_LOG", "debug"),
                ("HOME", "/home/u"),
            ]
            .into_iter()
            .map(|(k, v)| (k.into(), v.into())),
        );
        assert_eq!(pollster::block_on(spawn_latest(&app, envs)).unwrap(), 42);
        let Asked::Spawn { argv, envs, flags } = asks.recv_timeout(PATIENCE).unwrap() else {
            panic!("not spawned");
        };
        assert_eq!(argv, [b"catmail-gui\0".to_vec()]);
        assert_eq!(flags, LATEST_VERSION);
        assert_eq!(
            envs,
            HashMap::from([
                ("CATMAIL_DATA_DIR".into(), "/data".into()),
                ("RUST_LOG".into(), "debug".into()),
            ])
        );
    }
}
