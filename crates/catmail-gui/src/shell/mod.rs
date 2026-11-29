//! The application around the nsh views: its windows, what later launches, the tray and
//! notifications ask for, running on with no window, quitting, the engine's opening
//! and shutting down, and the MCP server for AI agents, which runs while the engine does. nsh's `run_app` runs one view in one window and ends with it; the
//! app runs the toolkit's application itself instead (`gtk::Application` on Linux,
//! `NSApplication` on macOS, a Win32 message loop on Windows: [`toolkit`]), so that
//! windows can come and go while the engine stays (composer windows, running without a
//! window).
//!
//! All of this runs on the main thread, the toolkit's. Each window's view runs on a
//! thread of its own (nsh's engine thread), and reaches what is here with [`on_main`].
//!
//! The shell runs what the app's windows show without knowing it: the views and the
//! parts outside the windows (the tray, the notifications) run on it, and `main.rs` puts
//! them together ([`Parts`]); a composer window's view comes from the mailbox that opens
//! it ([`opened`]).
//!
//! Beside it, what every window and view runs with: where the work a view starts runs
//! ([`tasks`]), the settings' themes as nsh draws them ([`theme`]), and what a window has
//! at its top ([`chrome`]).

// In a test build the platform's toolkit is built all the same, for its own tests and so
// that `--all-targets` checks it, but the windows' views run headless, for the tests to
// drive.
#[cfg(target_os = "macos")]
#[cfg_attr(test, allow(dead_code))]
mod appkit;
pub(crate) mod chrome;
#[cfg(target_os = "linux")]
#[cfg_attr(test, allow(dead_code))]
mod gtk;
#[cfg(test)]
pub mod headless;
pub(crate) mod tasks;
pub(crate) mod theme;
#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
mod win32;
#[cfg(all(target_os = "macos", not(test)))]
use self::appkit as toolkit;
#[cfg(all(target_os = "linux", not(test)))]
use self::gtk as toolkit;
#[cfg(test)]
use self::headless as toolkit;
#[cfg(all(windows, not(test)))]
use self::win32 as toolkit;

/// The app's notifications on macOS: AppKit's side, whatever the windows' views run on.
#[cfg(target_os = "macos")]
pub(crate) use self::appkit::notifications;
/// Runs a future on the main thread's loop, from the main thread.
pub use self::toolkit::spawn;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError};
use std::task::Poll;
use std::time::Duration;

use catmail_core::{DraftId, EditMark, MailClient, MailClientBuilder};
use catmail_frontend::composer::{ComposeFrom, OpenComposers, Opening, window_title};
use catmail_frontend::mailbox::{Ask, Asks, Destination, Place};
use catmail_frontend::settings::mcp;
use catmail_frontend::settings::theme::{DEFAULT_DARK, DEFAULT_LIGHT, Themes};
use catmail_frontend::settings::watched::Watched;
use catmail_frontend::settings::{self, McpSettings, Settings, SettingsFile};
use catmail_frontend::system::instance::{Request, Requests};
use catmail_frontend::system::resident::{
    AfterLastWindow, AtLaunch, QuitReason, after_last_window, at_launch,
};
use catmail_frontend::system::tray::Command;
use futures_channel::{mpsc, oneshot};
use futures_util::StreamExt as _;

use self::toolkit::{View, Window};
use crate::engine;
use crate::nsh_platform::{App, AppOptions, Appearance, Root};

/// What the app runs besides the shell: `main.rs`'s to say.
#[derive(Clone, Copy)]
pub struct Parts {
    /// The main window's view.
    pub main_window: fn() -> Root,
    /// As the toolkit's application starts: before it has finished launching, and before
    /// its first window.
    pub launching: fn(),
    /// Once the engine is open: what follows it outside the windows.
    pub engine_opened: fn(),
    /// Once the app has stopped, before the engine closes: what mustn't outlive the
    /// process.
    pub stopped: fn(),
}

pub use catmail_frontend::APP_ID;

/// The app's name: the main window's title, the tray item's.
pub const APP_NAME: &str = "catmail";

//
// Process-wide: every window's view reads them, each on its own thread, and the settings
// dialog changes them from the main window's.

/// The settings in effect, and the views following them.
static SETTINGS: LazyLock<Watched<Settings>> = LazyLock::new(|| Watched::new(Settings::default()));

/// Where the settings are written, and the themes folder next to them; `None` without a
/// config directory, and they stay in memory.
static FILE: OnceLock<Option<Arc<SettingsFile>>> = OnceLock::new();

static THEMES: LazyLock<Mutex<Themes>> = LazyLock::new(Mutex::default);

/// `mutex`, locked; one a panic left behind is as good as any.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn settings() -> Settings {
    SETTINGS.get()
}

/// Changes the settings, from any view: they are written out in the background and take
/// effect in every window.
pub fn update_settings(change: impl FnOnce(&mut Settings)) {
    let file = FILE.get().cloned().flatten();
    // Queued in order with the changes, so that the newest queued is the newest.
    let queue = |settings: &Settings| {
        if let Some(file) = &file {
            file.queue(settings.clone());
        }
    };
    if SETTINGS.update(change, queue).is_none() {
        return;
    }
    if let Some(file) = file {
        // Writes take the newest settings queued, whichever thread finishes first.
        std::thread::spawn(move || file.write_pending());
    }
    toolkit::invoke(restyle_views);
}

/// The settings now, and each time they change, for a view to follow (its appearance,
/// the dialog that shows them).
pub fn follow_settings() -> (Settings, mpsc::UnboundedReceiver<Settings>) {
    SETTINGS.follow()
}

/// The folder the settings are in, where the app keeps what is its own.
#[cfg(windows)]
pub fn config_dir() -> Option<PathBuf> {
    FILE.get()?.as_ref().map(|file| file.dir().to_owned())
}

pub fn themes_dir() -> Option<PathBuf> {
    FILE.get()?.as_ref().map(|file| file.themes_dir())
}

/// The themes on offer, to read or to import into. A change to them takes effect in every
/// window with [`themes_changed`].
pub fn with_themes<R>(f: impl FnOnce(&mut Themes) -> R) -> R {
    f(&mut lock(&THEMES))
}

/// The themes changed: the settings' ones may be new.
pub fn themes_changed() {
    toolkit::invoke(restyle_views);
}

/// The settings' light and dark themes as nsh's theme overrides.
fn theme_overrides(settings: &Settings) -> Option<String> {
    let themes = lock(&THEMES);
    let light = themes.pick(&settings.light_theme, DEFAULT_LIGHT)?;
    let dark = themes.pick(&settings.dark_theme, DEFAULT_DARK)?;
    Some(crate::shell::theme::css_vars(&light.config, &dark.config))
}

thread_local! {
    /// Every window's view, for the settings to reach (the main thread).
    static VIEWS: RefCell<Vec<Weak<View>>> = RefCell::default();
}

/// Gives `view` the settings' theme and text size. Its appearance is the view's to set
/// (`set_color_scheme`), on its own thread.
fn restyle(view: &View, settings: &Settings) {
    view.set_font_scale(Some(settings.text_size / settings::DEFAULT_TEXT_SIZE));
    if let Err(e) = view.set_theme_overrides(theme_overrides(settings).as_deref()) {
        tracing::warn!(error = %e, "couldn't apply the theme");
    }
}

fn restyle_views() {
    let settings = settings();
    VIEWS.with_borrow_mut(|views| {
        views.retain(|view| view.upgrade().inspect(|v| restyle(v, &settings)).is_some());
    });
    toolkit::set_appearance(appearance(&settings));
}

//
// It runs on a thread of its own (`catmail_frontend::settings::mcp::Host`), from the engine's
// opening until the app quits, as the settings say.

/// The server's host, once the engine is open.
static MCP: Mutex<Option<mcp::Host>> = Mutex::new(None);

/// Where the server is, as it last said, and the views following it.
static MCP_STATUS: Watched<mcp::Status> = Watched::new(mcp::Status::Off);

/// The tokens agents present, in the config directory; `None` without one.
pub fn tokens() -> Option<mcp::Tokens> {
    FILE.get()?
        .as_ref()
        .map(|file| mcp::Tokens::new(file.dir()))
}

/// Where the server is now, and each time that changes, for a view to follow.
pub fn follow_mcp() -> (mcp::Status, mpsc::UnboundedReceiver<mcp::Status>) {
    MCP_STATUS.follow()
}

fn mcp_said(status: mcp::Status) {
    MCP_STATUS.set(status);
}

fn mcp_settings() -> McpSettings {
    SETTINGS.with(|s| s.mcp)
}

/// The engine is open: the server starts if the settings say so, and follows them.
fn serve_agents(client: MailClient) {
    let Some(tokens) = tokens() else {
        mcp_said(mcp::Status::Failed(mcp::NO_CONFIG_DIR.into()));
        return;
    };
    // Before reading them: a change while the host starts isn't missed.
    let (_, mut changes) = follow_settings();
    match mcp::Host::start(client, tokens, mcp_said) {
        Ok(host) => {
            host.want(&mcp_settings());
            *lock(&MCP) = Some(host);
        }
        Err(e) => {
            tracing::error!(error = %e, "couldn't start the MCP server's thread");
            mcp_said(mcp::Status::Failed(format!("Couldn't start serving: {e}.")));
            return;
        }
    }
    toolkit::spawn(async move {
        while changes.next().await.is_some() {
            // The settings in effect, not those of the change: two changes on two
            // threads may arrive in either order. The host ignores what it has.
            if let Some(host) = &*lock(&MCP) {
                host.want(&mcp_settings());
            }
        }
    });
}

/// What the tray and the notifications ask of the main window's mailbox, and where the
/// last one was.
static ASKS: Mutex<Asks> = Mutex::new(Asks::new());

fn ask(ask: Ask) {
    lock(&ASKS).ask(ask);
}

/// For the main window's mailbox, as it opens: what was asked of it while there was none,
/// and what is asked from now on ([`Asks::follow`]).
pub fn follow_asks() -> (Vec<Ask>, mpsc::UnboundedReceiver<Ask>) {
    lock(&ASKS).follow()
}

/// The main window's mailbox shows `place`: the next opens there.
pub fn left_at(place: Option<Place>) {
    lock(&ASKS).left_at(place);
}

/// Shows the main window (opened if there is none), taken to `to`. `activation_token` is
/// what the tray clicked gave, if anything, to take the focus on Wayland.
pub fn show_at(to: Option<Destination>, activation_token: Option<&str>) {
    if let Some(to) = to {
        ask(Ask::GoTo(to));
    }
    show(activation_token);
}

pub fn chose(command: Command, activation_token: Option<String>) {
    let token = activation_token.as_deref();
    match command {
        Command::Open => show_at(None, token),
        Command::Compose => {
            ask(Ask::Compose);
            show_at(None, token);
        }
        // The engine's background sync does it, window or not: progress and failures show
        // as the accounts' status.
        Command::Sync => {
            if let Some(client) = engine::open() {
                toolkit::spawn(async move {
                    if let Err(e) = client.sync_now().await {
                        tracing::warn!(error = %e, "couldn't sync");
                    }
                });
            }
        }
        Command::Quit => quit(QuitReason::Tray),
    }
}

/// A composer's window, how to ask its view to close it, and the mark that keeps others
/// (an agent) from changing its draft: dropped once the window is gone from
/// [`COMPOSERS`], however long the view holds on.
type ComposerWindow = (Window, mpsc::UnboundedSender<()>, Rc<EditMark>);

thread_local! {
    /// The main window, while it is open.
    static MAIN: RefCell<Option<Window>> = RefCell::default();
    static COMPOSERS: RefCell<OpenComposers<ComposerWindow>> = RefCell::default();
    /// Quit was asked for, and why: the composers are closing, or the app is quitting.
    static QUITTING: Cell<Option<QuitReason>> = const { Cell::new(None) };
    /// What runs once the engine has closed, if the quit that asked for it goes through
    /// ([`quit_then`]).
    static THEN: Cell<Option<fn()>> = const { Cell::new(None) };
    /// The launch asked for no window (`--background`).
    static HIDDEN: Cell<bool> = const { Cell::new(false) };
    /// What later launches ask for, until the app is sure to quit ([`stop_answering`]).
    static REQUESTS: RefCell<Option<Requests>> = RefCell::default();
    /// What the app runs besides the shell, from [`run`] on.
    static PARTS: Cell<Option<Parts>> = const { Cell::new(None) };
}

fn parts() -> Parts {
    PARTS.get().expect("the app runs (`run`)")
}

/// Waits `delay` on the main thread's loop.
pub async fn sleep(delay: Duration) {
    let (done, slept) = oneshot::channel();
    toolkit::after(delay, move || {
        let _ = done.send(());
    });
    let _ = slept.await;
}

/// Runs `f` on the main thread, from a view's: at once, whether the answer is awaited or
/// not. `None` once the app has stopped.
pub fn on_main<R: Send + 'static>(
    f: impl FnOnce() -> R + Send + 'static,
) -> impl Future<Output = Option<R>> {
    let (sent, answer) = oneshot::channel();
    toolkit::invoke(move || {
        let _ = sent.send(f());
    });
    async move { answer.await.ok() }
}

/// Runs the app made of `parts` until it quits, then shuts the engine down: the process's
/// exit code. `hidden`, it opens no window at launch, as once its last is closed. On macOS
/// it doesn't return: AppKit ends the process, after [`finish`].
pub fn run(
    builder: MailClientBuilder,
    requests: Option<Requests>,
    file: Option<SettingsFile>,
    hidden: bool,
    parts: Parts,
) -> u8 {
    toolkit::on_ui_thread(move || run_here(builder, requests, file, hidden, parts))
}

/// [`run`], on the main thread ([`toolkit::on_ui_thread`]).
fn run_here(
    builder: MailClientBuilder,
    requests: Option<Requests>,
    file: Option<SettingsFile>,
    hidden: bool,
    parts: Parts,
) -> u8 {
    PARTS.set(Some(parts));
    HIDDEN.set(hidden);
    let file = FILE.get_or_init(|| file.map(Arc::new));
    if let Some(file) = file {
        catmail_frontend::system::autostart::use_config_dir(file.dir().to_owned());
    }
    load_settings(file.as_deref());
    let code = toolkit::run(move || {
        (parts.launching)();
        toolkit::set_appearance(appearance(&settings()));
        started(builder, requests);
    });
    finish();
    code
}

/// The settings in `file` and the themes next to it, or without one the defaults.
fn load_settings(file: Option<&SettingsFile>) {
    SETTINGS.set(file.map(SettingsFile::load).unwrap_or_default());
    *lock(&THEMES) = Themes::load(file.map(SettingsFile::themes_dir).as_deref());
}

/// What a test's app starts with, as a launch with no settings file: what the previous
/// test left in the process's state is gone.
#[cfg(test)]
fn reset() {
    load_settings(None);
    *lock(&ASKS) = Asks::new();
    MCP_STATUS.set(mcp::Status::Off);
}

/// How long quitting waits for the engine to close: well over the millisecond it takes
/// (the logs), and short enough that a write stuck in it doesn't keep the process from
/// ending, nor the session ending from waiting for it.
const ENGINE_CLOSING: Duration = Duration::from_secs(2);

/// The app has stopped, however its loop ended: the engine shuts down, and the process
/// waits for it to close, up to [`ENGINE_CLOSING`].
fn finish() {
    stop_answering();
    let reason = QUITTING.get().unwrap_or(QuitReason::Platform);
    tracing::info!(%reason, "quitting");
    if let Some(parts) = PARTS.get() {
        (parts.stopped)();
    }
    // Before the engine, for the requests being answered to end with an answer.
    let host = lock(&MCP).take();
    if let Some(host) = host {
        host.shut_down();
    }
    if let Some(client) = engine::take() {
        client.shut_down();
        if !closes_within(client.closed(), ENGINE_CLOSING) {
            // The process ends anyway: the database is left as a crash would leave it,
            // which it recovers from on opening.
            tracing::warn!(waited = ?ENGINE_CLOSING, "the engine didn't close in time, quitting without it");
        }
    }
    // Nothing is left to save, and later launches are told the app is quitting.
    if let Some(then) = THEN.take() {
        then();
    }
}

/// Whether `closed` resolves within `limit`. It is waited for on a thread of its own, left
/// behind if it doesn't: the loop is over, and the process is about to end.
fn closes_within(closed: impl Future<Output = ()> + Send + 'static, limit: Duration) -> bool {
    let (done, waited) = std::sync::mpsc::channel();
    let waiting = std::thread::Builder::new()
        .name("catmail-quit".into())
        .spawn(move || {
            pollster::block_on(closed);
            let _ = done.send(());
        });
    if let Err(e) = waiting {
        tracing::warn!(error = %e, "couldn't wait for the engine to close");
        return false;
    }
    waited.recv_timeout(limit).is_ok()
}

/// The toolkit's application has started, before its first window: the engine opens,
/// and the app answers later launches and the signals.
fn started(builder: MailClientBuilder, requests: Option<Requests>) {
    // On the main thread's loop: the client does the work on the engine's own runtime.
    toolkit::spawn(async move {
        engine::opened_with(builder.open_async().await);
        if let Some(client) = engine::open() {
            (parts().engine_opened)();
            serve_agents(client);
        } else if toolkit::windows().is_empty() {
            // Launched without one, or it was closed while the engine opened: the window
            // says why, and the app quits once it is closed (`after_last_window`).
            show(None);
        }
    });
    REQUESTS.set(requests);
    toolkit::spawn(answer());
}

/// What later launches ask for, until the app is sure to quit.
async fn answer() {
    // From [`REQUESTS`], which quitting empties at once, without waiting for this to be
    // polled: the loop may be over.
    let next = || {
        std::future::poll_fn(|cx| {
            REQUESTS.with_borrow_mut(|requests| {
                requests
                    .as_mut()
                    .map_or(Poll::Ready(None), |requests| requests.poll_next_unpin(cx))
            })
        })
    };
    while let Some(request) = next().await {
        match request {
            Request::Activate { activation_token } => show(activation_token.as_deref()),
        }
    }
}

/// The app is sure to quit, for `reason`: unlike [`quit`], which the composers may call
/// off.
fn quitting(reason: QuitReason) {
    QUITTING.set(Some(reason));
    stop_answering();
}

/// Later launches are told the app is quitting, and wait to be the app themselves, rather
/// than handing their request to one that won't answer it, or opening a window that
/// keeps it from quitting.
fn stop_answering() {
    if REQUESTS.take().is_some() {
        tracing::info!("no longer answering later launches");
    }
}

/// The toolkit has launched the app (GTK's `activate`, AppKit's
/// `applicationDidFinishLaunching:`): the main window opens, unless the launch asked for
/// none (`--background`, or `at_login`) and the app may run without one. Once, at
/// launch.
pub fn launched(at_login: bool) {
    let hidden = HIDDEN.get() || at_login;
    match at_launch(hidden, settings().keep_running, engine::usable()) {
        AtLaunch::Window => show(None),
        AtLaunch::NoWindow => {
            tracing::info!(at_login, "launched without a window; running on");
            toolkit::resident();
        }
    }
}

/// The main window in front, opened if there is none. `activation_token` is the asking
/// launch's, which lets the window take the focus on Wayland.
fn show(activation_token: Option<&str>) {
    let window = match MAIN.with_borrow(Clone::clone) {
        Some(window) => window,
        None => {
            let window = main_window();
            MAIN.set(Some(window.clone()));
            window
        }
    };
    window.present(activation_token);
}

/// Whether the main window is open (shown or not), whose sidebar shows what the app
/// has to say.
#[cfg(target_os = "linux")]
pub fn main_window_open() -> bool {
    MAIN.with_borrow(Option::is_some)
}

fn main_window() -> Window {
    let spec = Spec {
        title: APP_NAME,
        size: (1280, 800),
        min_size: None,
    };
    // Its mailbox goes with it: what is asked from now on waits for the next.
    let hooks = Hooks {
        close_requested: None,
        gone: Box::new(|| {
            tracing::info!("main window closed");
            MAIN.take();
            lock(&ASKS).closed();
        }),
    };
    let window = open_window(&spec, (parts().main_window)(), hooks);
    tracing::info!("main window opened");
    window
}

pub struct Spec<'a> {
    pub title: &'a str,
    pub size: (i32, i32),
    pub min_size: Option<(i32, i32)>,
}

/// What the app does when a window is asked to close and when it is gone.
pub struct Hooks {
    /// The user asked to close it: true if the app sees to it, and the window stays for
    /// now.
    pub close_requested: Option<Box<dyn Fn() -> bool>>,
    pub gone: Box<dyn FnOnce()>,
}

/// Opens a window running `root` in its view, which the window keeps while it is open.
fn open_window(spec: &Spec, root: Root, hooks: Hooks) -> Window {
    let settings = settings();
    let view = toolkit::new_view(AppOptions {
        title: spec.title.to_owned(),
        app_id: APP_ID.to_owned(),
        appearance: appearance(&settings),
        size: spec.size,
        ..Default::default()
    });
    // Before it loads: the app starts with them.
    restyle(&view, &settings);
    VIEWS.with_borrow_mut(|views| views.push(Rc::downgrade(&view)));
    let window = Window::open(spec, &view, hooks);
    view.load(App::Rust(root));
    window
}

/// Brings the draft's window forward, if it has one.
fn activate(draft: DraftId) -> bool {
    let window = COMPOSERS.with_borrow(|open| open.window(draft));
    window
        .inspect(|(window, ..)| window.present(None))
        .is_some()
}

/// Whether to read `from`'s draft for a window: not when it has one (brought forward
/// instead) or is on its way.
pub fn begin_opening(from: ComposeFrom) -> bool {
    match from {
        ComposeFrom::Draft(id) => {
            !activate(id) && COMPOSERS.with_borrow_mut(|open| open.begin_opening(id))
        }
        _ => true,
    }
}

/// `from`'s draft was made or read (or couldn't be, `None`): opens a window on it, or
/// brings forward the one it has (a reply or forward made it, and it was opened from the
/// drafts before its window came up). `view` is the window's view, given the opening and
/// the window's asks to close (its close button, Ctrl+W, quitting).
pub fn opened(
    from: ComposeFrom,
    opening: Option<(Opening, EditMark)>,
    view: fn(Opening, mpsc::UnboundedReceiver<()>) -> Root,
) {
    if let ComposeFrom::Draft(id) = from {
        COMPOSERS.with_borrow_mut(|open| open.end_opening(id));
    }
    let Some((opening, mark)) = opening else {
        return;
    };
    let id = opening.draft.id;
    if activate(id) {
        return;
    }
    let title = window_title(&opening.draft.content.subject);
    let spec = Spec {
        title: &title,
        size: (760, 680),
        min_size: Some((480, 360)),
    };
    let (asks, close_requests) = mpsc::unbounded();
    // The view decides: it saves first, and closes the window itself (`composer_closed`).
    // One that is gone can't, and the window just goes.
    let ask = asks.clone();
    let hooks = Hooks {
        close_requested: Some(Box::new(move || ask.unbounded_send(()).is_ok())),
        gone: Box::new(move || COMPOSERS.with_borrow_mut(|open| open.remove(id))),
    };
    let window = open_window(&spec, view(opening, close_requests), hooks);
    COMPOSERS.with_borrow_mut(|open| open.insert(id, (window.clone(), asks, Rc::new(mark))));
    window.present(None);
}

/// The draft's composer is done: its window goes.
pub fn composer_closed(draft: DraftId) {
    let window = COMPOSERS.with_borrow_mut(|open| {
        let window = open.window(draft);
        open.remove(draft);
        window
    });
    if let Some((window, ..)) = window {
        window.destroy();
    }
}

/// A composer stays open, to be dealt with: closing them all failed.
pub fn stop_closing_all() {
    COMPOSERS.with_borrow_mut(|open| open.stop_closing_all());
}

/// Asks every composer to close, once it has saved what it holds: true once the last
/// has, false as soon as one can't (an address to correct, a save that failed).
fn close_all() -> oneshot::Receiver<bool> {
    let (windows, answer) = COMPOSERS.with_borrow_mut(|open| open.close_all());
    for (_, asks, _) in windows {
        let _ = asks.unbounded_send(());
    }
    answer
}

/// The settings' appearance; `CATMAIL_GUI_APPEARANCE` (`dark`, `light`) overrides it, for
/// screenshots that leave the settings alone.
pub fn appearance(settings: &Settings) -> Appearance {
    match std::env::var("CATMAIL_GUI_APPEARANCE").as_deref() {
        Ok("dark") => return Appearance::Dark,
        Ok("light") => return Appearance::Light,
        _ => {}
    }
    match settings.appearance {
        settings::Appearance::System => Appearance::System,
        settings::Appearance::Light => Appearance::Light,
        settings::Appearance::Dark => Appearance::Dark,
    }
}

/// A window is gone. The last: the app quits, or with "Keep running after the window is
/// closed" on, runs on until the tray, a notification or another launch shows the window
/// again (on macOS, with no Dock icon meanwhile: opening it from Finder or Launchpad).
/// ⚠️ On Linux, GTK stays connected to the display meanwhile.
fn window_removed() {
    if !toolkit::windows().is_empty() {
        return;
    }
    let quitting = QUITTING.get();
    match after_last_window(
        settings().keep_running,
        engine::usable(),
        quitting.is_some(),
    ) {
        AfterLastWindow::Quit => {
            let reason = if engine::usable() {
                QuitReason::LastWindowClosed
            } else {
                QuitReason::EngineFailed
            };
            self::quitting(quitting.unwrap_or(reason));
            toolkit::end();
        }
        AfterLastWindow::KeepRunning => {
            tracing::info!("no window open; running on");
            toolkit::resident();
            // Once the views' threads have let go of what they held.
            toolkit::after(Duration::from_secs(2), || {
                if toolkit::windows().is_empty() && QUITTING.get().is_none() {
                    std::thread::spawn(catmail_frontend::system::memory::release_freed);
                }
            });
        }
    }
}

/// Quits once every composer has saved what it holds and closed. One that can't close
/// (an address to correct, a save that failed) stays open, and so does the app.
pub fn quit(reason: QuitReason) {
    if QUITTING.get().is_some() {
        return;
    }
    QUITTING.set(Some(reason));
    let closed = close_all();
    toolkit::spawn(async move {
        if closed.await == Ok(true) {
            exit(reason);
        } else {
            tracing::info!(%reason, "quit called off: a composer stayed open");
            QUITTING.set(None);
            THEN.set(None);
            toolkit::quit_called_off();
        }
    });
}

/// [`quit`]s, and once the engine has closed, `then` (on the main thread, the loop
/// over): unless the quit is called off, or another signal cuts it short. Nothing if the
/// app is quitting already.
pub fn quit_then(reason: QuitReason, then: fn()) {
    if QUITTING.get().is_none() {
        THEN.set(Some(then));
        quit(reason);
    }
}

/// Quits now, for `reason`: every window closes, and the app ends with the last (at once
/// if it has none). The engine shuts down after the loop.
fn exit(reason: QuitReason) {
    quitting(reason);
    let windows = toolkit::windows();
    if windows.is_empty() {
        toolkit::end();
    }
    for window in windows {
        window.close();
    }
}

/// SIGHUP, SIGINT or SIGTERM: quits as Ctrl+Q does, so that the composers save first (a
/// session ending sends SIGTERM) and the engine shuts down rather than being cut off. A
/// second signal doesn't wait for the composers.
fn signalled(signal: &str) {
    if QUITTING.get().is_none() {
        tracing::info!(signal, "quitting on a signal");
        quit(QuitReason::Signal);
    } else {
        tracing::info!(signal, "quitting at once, on another signal");
        quit_at_once(QuitReason::Signal);
    }
}

/// Quits now, for `reason`, without waiting for the composers: whatever they hold that
/// isn't saved is lost.
fn quit_at_once(reason: QuitReason) {
    quitting(reason);
    THEN.set(None);
    // The views stop with their windows, while the thread's locals they use are there.
    for window in toolkit::windows() {
        window.destroy();
    }
    toolkit::end();
}

/// Whether the app is quitting, and the composers haven't called it off.
#[cfg(windows)]
fn is_quitting() -> bool {
    QUITTING.get().is_some()
}

/// Ctrl+C and the like (`ctrlc`'s handler thread: SIGINT, SIGTERM and SIGHUP on macOS,
/// Ctrl+C and Ctrl+Break in a console on Windows), on the main thread. On Linux GLib's
/// loop hears the signals itself.
#[cfg(any(target_os = "macos", windows))]
fn quit_on_ctrlc(signals: &'static str) {
    let handled = ctrlc::set_handler(move || toolkit::invoke(move || signalled(signals)));
    if let Err(e) = handled {
        tracing::warn!(error = %e, "{signals} end the app without saving");
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::closes_within;

    #[test]
    fn an_engine_that_closes_is_waited_for() {
        assert!(closes_within(async {}, Duration::from_secs(5)));
    }

    #[test]
    fn an_engine_stuck_closing_is_left_behind() {
        assert!(!closes_within(
            std::future::pending(),
            Duration::from_millis(20)
        ));
    }
}
