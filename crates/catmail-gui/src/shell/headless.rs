//! The shell in tests: the app's root runs on a headless nsh engine (nsh-testing's
//! [`Headless`]), with every window it opens, which the test drives as a user would; the
//! main thread is a thread the test starts, with a loop of its own.
//!
//! The rest of the shell runs as it does with GTK, AppKit or Win32: the windows it opens,
//! closing them and quitting. What only a platform has (signals, the tray, the session
//! bus) isn't here.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use catmail_core::MailClient;
use nsh_core::platform::{Idiom, Os};
use nsh_engine::{EngineConfig, Environment, Points, Size};
use nsh_testing::Headless;

use super::{Parts, lock};

/// How long the test waits for what a step started (a window, a sync, a send) to show.
pub const WAIT: Duration = Duration::from_secs(10);

/// What the main thread is asked to do, from any thread.
type Job = Box<dyn FnOnce() + Send>;

/// The queue of the main thread running, or of the last one.
static QUEUE: Mutex<Option<mpsc::Sender<Job>>> = Mutex::new(None);

/// What [`after`] put off, by when and in order.
type Timers = BTreeMap<(Instant, u64), Box<dyn FnOnce()>>;

thread_local! {
    static TIMERS: RefCell<Timers> = RefCell::default();
    static NEXT_TIMER: Cell<u64> = const { Cell::new(0) };
}

pub fn launching() {}

pub fn started() {}

pub fn launched_at_login() -> bool {
    false
}

pub fn resident() {}

pub fn presented(_activation_token: Option<&str>) {}

/// Runs the main thread's loop on this thread until the queue is dropped.
fn run_main_loop(jobs: mpsc::Receiver<Job>) {
    loop {
        let next = run_due_timers();
        let job = match next {
            Some(at) => jobs.recv_timeout(at.saturating_duration_since(Instant::now())),
            None => jobs.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match job {
            Ok(f) => f(),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

/// Runs the timers that are due: when the next is, if any is left.
fn run_due_timers() -> Option<Instant> {
    loop {
        let now = Instant::now();
        let due = TIMERS.with_borrow_mut(|timers| {
            let timer = timers.first_entry()?;
            let (at, _) = *timer.key();
            Some(if at <= now {
                Ok(timer.remove())
            } else {
                Err(at)
            })
        });
        match due? {
            Ok(f) => f(),
            Err(at) => return Some(at),
        }
    }
}

/// Runs `future` on the main thread's loop, from the main thread.
pub fn spawn(future: impl Future<Output = ()> + 'static) {
    let (runnable, task) = async_task::spawn_local(future, |runnable: async_task::Runnable| {
        invoke(move || {
            runnable.run();
        });
    });
    runnable.schedule();
    task.detach();
}

/// Runs `f` on the main thread, from any.
pub fn invoke(f: impl FnOnce() + Send + 'static) {
    // Out of the lock: a job dropped unsent may drop a waker that sends.
    let queue = lock(&QUEUE).clone();
    if let Some(queue) = queue {
        // Gone once the loop is over: as on a platform, what comes later never runs.
        let _ = queue.send(Box::new(f));
    }
}

/// Runs `f` on the main thread once `delay` is over.
pub fn after(delay: Duration, f: impl FnOnce() + 'static) {
    let n = NEXT_TIMER.replace(NEXT_TIMER.get() + 1);
    TIMERS.with_borrow_mut(|timers| timers.insert((Instant::now() + delay, n), Box::new(f)));
}

/// Whether `done` holds within `timeout`, checked every few milliseconds: for what has no
/// signal to wait on.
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

/// Tests take turns: the engine, the settings and what is asked of the mailbox are the
/// process's, as in the app.
static TURN: Mutex<()> = Mutex::new(());

/// A test's turn, from before it sets up what its app runs on (servers, a client) until
/// it lets go.
pub struct Turn {
    _held: std::sync::MutexGuard<'static, ()>,
}

impl Turn {
    pub fn take() -> Self {
        Self { _held: lock(&TURN) }
    }
}

/// A window the app opened: what the test names it by.
#[derive(Clone, Debug)]
pub struct TestWindow {
    pub id: String,
}

impl TestWindow {
    /// `selector`, within this window.
    pub fn at(&self, selector: &str) -> String {
        format!("id:{} >> {selector}", self.id)
    }
}

/// The app with `client` for its engine, its main thread running: as launched, its main
/// window opens ([`Desktop::window`]). Dropping it stops the app.
pub struct Desktop {
    pub app: Headless,
    /// How many of the windows opened were handed to the test already, in order.
    taken: usize,
    main: Option<JoinHandle<()>>,
}

impl Desktop {
    /// Starts the app, with `main_window` the main window's view, on the test's turn.
    pub fn start(
        client: MailClient,
        main_window: fn() -> nsh_core::prelude::AnyElement,
        _turn: &Turn,
    ) -> Self {
        super::reset();
        lock(&super::app::OPENED).clear();
        let (queue, jobs) = mpsc::channel();
        *lock(&QUEUE) = Some(queue);
        let main = std::thread::Builder::new()
            .name("catmail-main".into())
            .spawn(move || run_main_loop(jobs))
            .expect("the main thread starts");
        super::app::launch_for_test(Parts {
            main_window,
            launching: || {},
            started: || {},
            engine_opened: || {},
            engine_opened_in_app: || {},
        });
        crate::engine::opened_with(Ok(client));
        let environment = Environment {
            // Dialogs show at once, not sliding in.
            reduce_motion: true,
            idiom: Idiom::Desktop,
            // Not the default, a phone's.
            os: if cfg!(target_os = "macos") {
                Os::MacOs
            } else if cfg!(windows) {
                Os::Windows
            } else {
                Os::Linux
            },
            ..Environment::default()
        };
        let config = EngineConfig {
            // The main window's: what its dialogs are laid out in.
            viewport: Size::new(Points(1280.0), Points(800.0)),
            environment,
            ..EngineConfig::new(super::app::root())
        };
        let app = Headless::start(config).expect("a headless engine starts");
        Self {
            app,
            taken: 0,
            main: Some(main),
        }
    }

    /// The next window titled `title` the app opens, once it has.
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
        // Its content is there.
        self.app
            .wait_for_within(&format!("id:{}", window.id), WAIT)
            .unwrap_or_else(|e| panic!("{e}"));
        window
    }

    /// Whether `window` is open.
    pub fn is_open(&mut self, window: &TestWindow) -> bool {
        self.app
            .window_ids()
            .unwrap_or_default()
            .contains(&window.id)
    }

    /// Waits for the app to close `window`: its content goes with it.
    pub fn wait_closed(&mut self, window: &TestWindow) {
        self.app
            .wait_for_gone(&format!("id:{}", window.id), WAIT)
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(!self.is_open(window), "{:?} is still open", window.id);
    }

    /// Closes `window` as the user would, with its close button.
    pub fn close(&mut self, window: &TestWindow) {
        self.app
            .press_window_close(&window.id)
            .unwrap_or_else(|e| panic!("{e}"));
    }

    /// Quits as Ctrl+Q does.
    pub fn quit(&mut self) {
        self.app.quit_request().unwrap_or_else(|e| panic!("{e}"));
    }

    /// Waits for the app to have quit, its engine shut down first.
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
        // The main thread's loop ends with its queue.
        lock(&QUEUE).take();
        if let Some(client) = crate::engine::take() {
            client.shut_down();
        }
        if let Some(main) = self.main.take() {
            poll_until(Duration::from_secs(5), || main.is_finished());
            if main.is_finished() && main.join().is_err() && !std::thread::panicking() {
                panic!("the main thread panicked");
            }
        }
    }
}
