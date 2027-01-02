//! Headless shell backend for automated UI tests.
//!
//! Runs the app root and its windows on `nsh_testing::Headless` alongside a dedicated test
//! main-thread loop. Supports opening/closing windows and quitting, omitting platform-only
//! services such as OS signals, tray icons, and D-Bus.

use std::sync::Mutex;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use catmail_core::{MailClient, MailClientBuilder};
use nsh_core::platform::{Idiom, Locale, Os};
use nsh_engine::{Clock, EngineConfig, Environment, HostEnvironment, Points, Size};
use nsh_testing::Headless;

use super::{Parts, lock};

/// Maximum wait timeout for UI updates, syncs, and sends in tests.
pub const WAIT: Duration = Duration::from_secs(10);

/// Closure dispatched to the simulated main thread from any thread.
type Job = Box<dyn FnOnce() + Send>;

/// Sender for the active test's simulated main-thread loop.
static QUEUE: Mutex<Option<mpsc::Sender<Job>>> = Mutex::new(None);

/// Captures panics on `nsh-engine` because nsh catches panics in tasks/handlers and keeps
/// running, which would otherwise hide failures from tests.
static ENGINE_PANICS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// What nsh warned about the reactive graph in this test, such as a signal written in an
/// effect. nsh only logs these, and only in debug builds, so nothing else would show them.
static GRAPH_WARNINGS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Records nsh's warnings about the reactive graph into [`GRAPH_WARNINGS`].
struct GraphWarnings;

impl log::Log for GraphWarnings {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Warn && metadata.target().starts_with("nsh_core::reactive")
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            lock(&GRAPH_WARNINGS).push(record.args().to_string());
        }
    }

    fn flush(&self) {}
}

/// Installs a process-wide panic hook recording `nsh-engine` thread panics into
/// [`ENGINE_PANICS`]. Safe to install once because tests serialize via [`Turn`].
fn watch_engine_panics() {
    static HOOK: std::sync::Once = std::sync::Once::new();
    HOOK.call_once(|| {
        let printed = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if std::thread::current().name() == Some("nsh-engine") {
                lock(&ENGINE_PANICS).push(info.to_string());
            }
            printed(info);
        }));
        // The tests install no other logger.
        if log::set_logger(&GraphWarnings).is_ok() {
            log::set_max_level(log::LevelFilter::Warn);
        }
    });
}

pub fn launching() {}

pub fn started() {}

pub fn launched_at_login() -> bool {
    false
}

pub fn notification_pressed(_id: &str) -> bool {
    false
}

#[cfg(windows)]
pub fn icon() -> Option<std::path::PathBuf> {
    None
}

pub fn resident() {}

pub fn presented(_activation_token: Option<&str>) {}

/// Drains queued jobs on the simulated main thread until the sender drops.
fn run_main_loop(jobs: mpsc::Receiver<Job>) {
    while let Ok(job) = jobs.recv() {
        job();
    }
}

/// A main-thread task on its way to the main loop to be run. Only the thread that spawned
/// it may run or drop it, and one that waits on what outlives its test (the settings) is
/// woken after that thread is gone: any other thread leaves it where it is.
struct Homebound {
    task: Option<async_task::Runnable>,
    home: std::thread::ThreadId,
}

impl Homebound {
    fn run(mut self) {
        if std::thread::current().id() == self.home
            && let Some(task) = self.task.take()
        {
            task.run();
        }
    }
}

impl Drop for Homebound {
    fn drop(&mut self) {
        if std::thread::current().id() != self.home {
            std::mem::forget(self.task.take());
        }
    }
}

/// Spawns `future` on the simulated main-thread loop from the main thread.
pub fn spawn(future: impl Future<Output = ()> + 'static) {
    let home = std::thread::current().id();
    let (runnable, task) = async_task::spawn_local(future, move |task: async_task::Runnable| {
        let task = Homebound {
            task: Some(task),
            home,
        };
        invoke(move || task.run());
    });
    runnable.schedule();
    task.detach();
}

/// Dispatches `f` to the simulated main thread from any thread.
pub fn invoke(f: impl FnOnce() + Send + 'static) {
    // Release the lock before dropping an unsent job, whose waker might re-enter `invoke`.
    let queue = lock(&QUEUE).clone();
    if let Some(queue) = queue {
        // Ignore send errors after the loop exits, matching platform backends.
        let _ = queue.send(Box::new(f));
    }
}

/// Polls `done` every 5 ms until it returns `true` or `timeout` elapses.
pub fn poll_until(timeout: Duration, mut done: impl FnMut() -> bool) -> bool {
    let until = Instant::now() + timeout;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Serializes UI tests because engine, settings, and mailbox asks are process-wide.
static TURN: Mutex<()> = Mutex::new(());

/// Exclusive test lock held from environment setup through [`Desktop`] teardown.
pub struct Turn {
    _held: std::sync::MutexGuard<'static, ()>,
}

impl Turn {
    pub fn take() -> Self {
        Self { _held: lock(&TURN) }
    }
}

/// Handle to an opened window in a headless test.
#[derive(Clone, Debug)]
pub struct TestWindow {
    pub id: String,
}

impl TestWindow {
    /// Scopes `selector` to elements inside this window.
    pub fn at(&self, selector: &str) -> String {
        format!("id:{} >> {selector}", self.id)
    }
}

/// Running headless application instance and main-thread loop; dropping it shuts down the
/// engine and joins the main thread.
pub struct Desktop {
    pub app: Headless,
    /// Index of the next unconsumed window in `app::OPENED`.
    taken: usize,
    main: Option<JoinHandle<()>>,
}

impl Desktop {
    /// Starts the app with an already-open `client` and optional OS `locale`.
    pub fn start(client: MailClient, parts: Parts, locale: Option<&str>, turn: &Turn) -> Self {
        Self::start_on(Ok(client), None, parts, locale, Clock::system(), turn)
    }

    /// Starts the app like [`start`](Self::start), on a clock that stands still until the test
    /// moves it (`Headless::run_for`): for what the app does after seconds of nothing, without
    /// the test waiting them out. The engine's own work (sync, sending) runs in real time.
    pub fn start_on_held_clock(client: MailClient, parts: Parts, turn: &Turn) -> Self {
        let clock = Clock::manual(std::time::SystemTime::now());
        let mut desktop = Self::start_on(Ok(client), None, parts, None, clock, turn);
        // Waits would move a manual clock by themselves otherwise.
        desktop.app.pause_clock().expect("a manual clock pauses");
        desktop
    }

    /// Starts the app by opening `builder` directly, allowing startup failure tests.
    pub fn start_opening(builder: MailClientBuilder, parts: Parts, turn: &Turn) -> Self {
        let restorer = builder.restorer();
        Self::start_on(
            builder.open(),
            Some(restorer),
            parts,
            None,
            Clock::system(),
            turn,
        )
    }

    fn start_on(
        engine: catmail_core::Result<MailClient>,
        restorer: Option<MailClientBuilder>,
        parts: Parts,
        locale: Option<&str>,
        clock: Clock,
        _turn: &Turn,
    ) -> Self {
        watch_engine_panics();
        lock(&ENGINE_PANICS).clear();
        lock(&GRAPH_WARNINGS).clear();
        super::reset();
        lock(&super::app::OPENED).clear();
        let (queue, jobs) = mpsc::channel();
        *lock(&QUEUE) = Some(queue);
        let main = std::thread::Builder::new()
            .name("catmail-main".into())
            .spawn(move || run_main_loop(jobs))
            .expect("the main thread starts");
        super::app::launch_for_test(parts);
        crate::engine::opened_with(engine, restorer);
        let mut environment = Environment {
            // Skip dialog entrance/exit animations so tests observe transitions immediately.
            reduce_motion: true,
            idiom: Idiom::Desktop,
            // Override default phone OS detection for desktop layouts.
            os: if cfg!(target_os = "macos") {
                Os::MacOs
            } else if cfg!(windows) {
                Os::Windows
            } else {
                Os::Linux
            },
            ..Environment::default()
        };
        if let Some(tag) = locale {
            HostEnvironment {
                locale: Some(Locale::parse(tag).expect("test locale tag is valid BCP 47")),
                ..HostEnvironment::default()
            }
            .apply(&mut environment);
        }
        let config = EngineConfig {
            // Match the main window's default dimensions for modal layout.
            viewport: Size::new(Points(1280.0), Points(800.0)),
            environment,
            clock,
            ..EngineConfig::new(super::app::root())
        };
        let app = Headless::start(config).expect("a headless engine starts");
        Self {
            app,
            taken: 0,
            main: Some(main),
        }
    }

    /// Gives the app `dir` as its config directory and starts what serves agents from it
    /// (`shell::serve_agents`), which the app does as its engine opens.
    pub fn serve_agents_from(&mut self, dir: &std::path::Path) {
        *lock(&super::TEST_CONFIG_DIR) = Some(dir.to_owned());
        let client = crate::engine::open().expect("an open engine");
        // On the main thread, which runs the task that follows the settings.
        invoke(move || super::serve_agents(client));
    }

    /// Waits for and returns the next opened window matching `title`.
    pub fn window(&mut self, title: &str) -> TestWindow {
        let taken = self.taken;
        let next = || {
            lock(&super::app::OPENED)
                .iter()
                .enumerate()
                .skip(taken)
                .find(|(_, (_, t))| t == title)
                .map(|(n, (id, _))| (n, id.clone()))
        };
        if let Err(e) = self
            .app
            .wait_until(&format!("a window {title:?} opening"), WAIT, |_| {
                next().is_some()
            })
        {
            let opened: Vec<_> = lock(&super::app::OPENED).clone();
            panic!("{e}; opened: {opened:?}");
        }
        let (n, id) = next().expect("the window it waited for");
        self.taken = n + 1;
        let window = TestWindow { id };
        // Wait for the window root element to mount.
        self.app
            .wait_for_within(&format!("id:{}", window.id), WAIT)
            .unwrap_or_else(|e| panic!("{e}"));
        window
    }

    /// Reports whether `window` is currently open.
    pub fn is_open(&mut self, window: &TestWindow) -> bool {
        self.app
            .window_ids()
            .unwrap_or_default()
            .contains(&window.id)
    }

    /// Waits for `window` and its content to close.
    pub fn wait_closed(&mut self, window: &TestWindow) {
        self.app
            .wait_for_gone(&format!("id:{}", window.id), WAIT)
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(!self.is_open(window), "{:?} is still open", window.id);
    }

    /// Clicks the close button of `window`.
    pub fn close(&mut self, window: &TestWindow) {
        self.app
            .press_window_close(&window.id)
            .unwrap_or_else(|e| panic!("{e}"));
    }

    /// Requests application quit (equivalent to Ctrl+Q / Cmd+Q).
    pub fn quit(&mut self) {
        self.app.quit_request().unwrap_or_else(|e| panic!("{e}"));
    }

    /// Waits until the app quits and verifies that the engine shut down first.
    pub fn wait_quit(&mut self) {
        let until = Instant::now() + WAIT;
        while !self.app.quit() {
            assert!(Instant::now() < until, "the app didn't quit");
            self.app
                .next_change(Duration::from_millis(50))
                .unwrap_or_else(|e| panic!("{e}"));
        }
        assert!(crate::engine::open().is_none(), "the engine is still open");
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        // Snapshot panics before engine shutdown so teardown renders do not pollute results.
        let panics = std::mem::take(&mut *lock(&ENGINE_PANICS));
        let warnings = std::mem::take(&mut *lock(&GRAPH_WARNINGS));
        // Drop the queue so the simulated main-thread loop exits.
        lock(&QUEUE).take();
        // Before the engine, as quitting does.
        super::stop_serving_agents();
        if let Some(client) = crate::engine::take() {
            client.shut_down();
        }
        if let Some(main) = self.main.take() {
            poll_until(Duration::from_secs(5), || main.is_finished());
            if main.is_finished() && main.join().is_err() && !std::thread::panicking() {
                panic!("the main thread panicked");
            }
        }
        if !panics.is_empty() && !std::thread::panicking() {
            panic!("the engine's thread panicked: {panics:#?}");
        }
        if !warnings.is_empty() && !std::thread::panicking() {
            panic!("nsh warned about the reactive graph: {warnings:#?}");
        }
    }
}
