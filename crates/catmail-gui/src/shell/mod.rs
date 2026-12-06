//! The application around the views: nsh's `run_app` runs it ([`run`]), its root
//! ([`app`]) declares the windows (the main window, the composers), runs on with none,
//! quits, opens and shuts down the engine, and hosts the MCP server for AI agents, which
//! runs while the engine does. Every window renders from that one nsh engine, on its
//! thread; what a window keeps for itself is its [`Window`]'s.
//!
//! The parts outside the windows that only the toolkit has run on its main thread, the
//! platform's UI thread, whose loop runs `run_app` (wakes, updates): what they start runs
//! there ([`spawn`]), and what they ask of the app goes to the engine's ([`show_at`]).
//! The tray and the notifications are nsh's (on Linux, GLib's notifications), and run in
//! the app's root ([`chose`], [`Parts::notification_pressed`]). What only the toolkit has and
//! nsh hasn't is the toolkit's (`gtk.rs`, `appkit.rs`, `win32.rs`); in tests the main
//! thread is a thread of the test's (`headless.rs`).
//!
//! The shell runs what the app's windows show without knowing it: the main window's view
//! and the parts outside the windows come from `main.rs` ([`Parts`]); a composer window's
//! view comes from the mailbox that opens it ([`opened`]).
//!
//! Beside it, what every window and view runs with: where the work a view starts runs
//! ([`tasks`]), the settings' themes as nsh draws them ([`theme`]), and what a window has
//! at its top ([`chrome`]).

mod app;
// In a test build the platform's toolkit is built all the same, for its own tests and so
// that `--all-targets` checks it, but the app runs headless, for the tests to drive.
#[cfg(target_os = "macos")]
#[cfg_attr(test, allow(dead_code))]
mod appkit;
pub(crate) mod chrome;
#[cfg(target_os = "linux")]
#[cfg_attr(test, allow(dead_code))]
mod gtk;
#[cfg(test)]
pub mod headless;
pub(crate) mod i18n;
pub(crate) mod locals;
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

#[cfg(test)]
pub use self::app::RESTARTED;
pub(crate) use self::app::in_root;
#[cfg(any(target_os = "linux", windows))]
pub use self::app::main_window_open;
pub use self::app::{
    begin_opening, composer_closed, opened, quit_then, restart_restored, run, stop_closing_all,
};
pub use self::locals::{Scope, Window};
/// Runs a future on the main thread's loop, from the main thread.
pub use self::toolkit::spawn;

use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError};

use catmail_core::MailClient;
use catmail_frontend::i18n::Text;
use catmail_frontend::mailbox::{Ask, Asks, Destination, Place};
use catmail_frontend::settings::mcp;
use catmail_frontend::settings::theme::{DEFAULT_DARK, DEFAULT_LIGHT, Themes};
use catmail_frontend::settings::watched::Watched;
use catmail_frontend::settings::{self, McpSettings, Settings, SettingsFile};
use catmail_frontend::system::resident::QuitReason;
use catmail_frontend::system::tray::Command;
use futures_channel::{mpsc, oneshot};
use futures_util::StreamExt as _;
use nsh_core::prelude::AnyElement;

use crate::engine;
use crate::nsh_platform::Appearance;

/// What the app runs besides the shell: `main.rs`'s to say.
#[derive(Clone, Copy)]
pub struct Parts {
    /// The main window's view.
    pub main_window: fn(Window) -> AnyElement,
    /// On the main thread, once the toolkit's application runs.
    pub started: fn(),
    /// On the main thread, once the engine is open: what follows it outside the windows.
    pub engine_opened: fn(),
    /// In the app's root, once the engine is open: what follows it there, until the app
    /// quits (the tray, which is nsh's, and the notifications).
    pub engine_opened_in_app: fn(),
    /// The user pressed the notification called `id`, one the toolkit doesn't take (on
    /// macOS the update's reminder): in the app's root, or on the main thread.
    pub notification_pressed: fn(&str),
}

pub use catmail_frontend::APP_ID;

/// The app's name: the main window's title, the tray's tool tip's.
pub const APP_NAME: &str = "catmail";

//
// Process-wide: the windows and the parts outside them read them, and the settings dialog
// changes them.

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
/// effect in every window (the app follows them, [`follow_settings`]).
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
}

/// Stops writing the settings for the rest of this run: a backup's are about to be put in
/// the config directory, for the app to take up when it starts again. Blocks while a
/// write is under way.
pub fn stop_saving_settings() {
    if let Some(file) = FILE.get().cloned().flatten() {
        file.stop_saving();
    }
}

/// The settings now, and each time they change, for a view to follow (its appearance,
/// the dialog that shows them).
pub fn follow_settings() -> (Settings, mpsc::UnboundedReceiver<Settings>) {
    SETTINGS.follow()
}

/// The folder the settings are in, where the app keeps what is its own: what a part of
/// the app must keep there is given this folder, as [`tokens`] and [`themes_dir`] are.
pub fn config_dir() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(dir) = lock(&TEST_CONFIG_DIR).clone() {
        return Some(dir);
    }
    FILE.get()?.as_ref().map(|file| file.dir().to_owned())
}

/// A test's config directory: its app has no settings file, and so none of its own.
#[cfg(test)]
pub static TEST_CONFIG_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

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
    in_app(app::restyle);
}

/// The settings' light and dark themes as a theme file of shadcn's, for nsh's tokens.
fn theme_file(settings: &Settings) -> Option<String> {
    let themes = lock(&THEMES);
    let light = themes.pick(&settings.light_theme, DEFAULT_LIGHT)?;
    let dark = themes.pick(&settings.dark_theme, DEFAULT_DARK)?;
    Some(crate::shell::theme::css_vars(&light.config, &dark.config))
}

/// The settings in `file` and the themes next to it, or without one the defaults.
fn load_settings(file: Option<&SettingsFile>) {
    SETTINGS.set(file.map(SettingsFile::load).unwrap_or_default());
    *lock(&THEMES) = Themes::load(file.map(SettingsFile::themes_dir).as_deref());
}

/// The settings' appearance; `CATMAIL_GUI_APPEARANCE` (`dark`, `light`) overrides it, for
/// screenshots that leave the settings alone.
pub(super) fn appearance(settings: &Settings) -> Appearance {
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

/// The engine is open: the server starts if the settings say so, and follows them, on
/// the main thread's loop.
fn serve_agents(client: MailClient) {
    let Some(tokens) = tokens() else {
        mcp_said(mcp::Status::Failed(Text::key(
            "settings.agents.no_config_dir",
        )));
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
            let why = Text::key("error.mcp_start_serving").arg("error", e.to_string());
            mcp_said(mcp::Status::Failed(why));
            return;
        }
    }
    spawn(async move {
        while changes.next().await.is_some() {
            // The settings in effect, not those of the change: two changes on two
            // threads may arrive in either order. The host ignores what it has.
            if let Some(host) = &*lock(&MCP) {
                host.want(&mcp_settings());
            }
        }
    });
}

/// The server stops, before the engine: the requests being answered end with an answer.
fn stop_serving_agents() {
    let host = lock(&MCP).take();
    if let Some(host) = host {
        host.shut_down();
    }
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

/// Shows the main window (opened if there is none), taken to `to`, from any thread.
pub fn show_at(to: Option<Destination>) {
    if let Some(to) = to {
        ask(Ask::GoTo(to));
    }
    in_app(|| app::show(None));
}

/// What the tray's menu or its icon chose, in the app's root. On Wayland the window takes
/// the focus with the token the tray gave nsh.
pub fn chose(command: Command) {
    match command {
        Command::Open => app::show(None),
        Command::Compose => {
            ask(Ask::Compose);
            app::show(None);
        }
        // The engine's background sync does it, window or not: progress and failures show
        // as the accounts' status.
        Command::Sync => {
            if let Some(client) = engine::open() {
                in_root(async move {
                    if let Err(e) = client.sync_now().await {
                        tracing::warn!(error = %e, "couldn't sync");
                    }
                });
            }
        }
        Command::Quit => app::quit(QuitReason::Tray),
    }
}

/// Ctrl+Q, where the toolkit hears it itself (Win32), from the main thread.
#[cfg(windows)]
fn quit_on_shortcut() {
    in_app(|| app::quit(QuitReason::Shortcut));
}

/// A signal (SIGHUP, SIGINT, SIGTERM; Ctrl+C in a console on Windows), from the main
/// thread or the signal's: quits as Ctrl+Q does, a second at once.
fn signalled(signal: &'static str) {
    in_app(move || app::signalled(signal));
}

/// Ctrl+C and the like (`ctrlc`'s handler thread: SIGINT, SIGTERM and SIGHUP on macOS,
/// Ctrl+C and Ctrl+Break in a console on Windows). On Linux GLib's loop hears the signals
/// itself.
#[cfg(any(target_os = "macos", windows))]
fn quit_on_ctrlc(signals: &'static str) {
    let handled = ctrlc::set_handler(move || signalled(signals));
    if let Err(e) = handled {
        tracing::warn!(error = %e, "{signals} end the app without saving");
    }
}

/// What runs on the engine's thread, for the app: asked from any thread.
type Job = Box<dyn FnOnce() + Send>;

/// The app's jobs: asked for here, and run by its root from the moment it starts
/// ([`app_jobs`]); those asked before then wait for it.
struct Jobs {
    ask: mpsc::UnboundedSender<Job>,
    /// Until the root takes them.
    asked: Option<mpsc::UnboundedReceiver<Job>>,
}

static JOBS: Mutex<Option<Jobs>> = Mutex::new(None);

fn with_jobs<R>(f: impl FnOnce(&mut Jobs) -> R) -> R {
    let mut jobs = lock(&JOBS);
    let jobs = jobs.get_or_insert_with(|| {
        let (ask, asked) = mpsc::unbounded();
        Jobs {
            ask,
            asked: Some(asked),
        }
    });
    f(jobs)
}

/// Runs `f` on the engine's thread, in the app, from any thread. Once the app has
/// stopped, never.
pub(crate) fn in_app(f: impl FnOnce() + Send + 'static) {
    with_jobs(|jobs| {
        let _ = jobs.ask.unbounded_send(Box::new(f));
    });
}

/// [`in_app`], for what `f` gives: `None` if it never ran (the app has stopped). For what
/// only the app has, such as its text in the language shown (`i18n::text_now`).
#[cfg(target_os = "linux")]
pub(crate) async fn from_app<R: Send + 'static>(
    f: impl FnOnce() -> R + Send + 'static,
) -> Option<R> {
    asked(in_app, f).await
}

/// Has `run` run `f` (on its thread), and waits for what it gives: `None` if it never ran.
async fn asked<R: Send + 'static>(
    run: impl FnOnce(Job),
    f: impl FnOnce() -> R + Send + 'static,
) -> Option<R> {
    let (sent, answer) = oneshot::channel();
    run(Box::new(move || {
        let _ = sent.send(f());
    }));
    answer.await.ok()
}

/// The app's jobs, for its root to run: once.
fn app_jobs() -> Option<mpsc::UnboundedReceiver<Job>> {
    with_jobs(|jobs| jobs.asked.take())
}

/// Runs `f` on the main thread and waits for it: `None` if it never ran (the app has
/// stopped).
///
/// Not nsh's `run_on_main_thread`, on purpose: that one is called only from nsh's engine
/// thread (a view or the root) and runs after the turn's batches, and where the host has no
/// main thread of its own it runs on the engine's thread, as nsh-testing's does. This is
/// the toolkit's queue ([`toolkit::invoke`]): from any thread, and in tests on the test's
/// main thread, where what `f` starts with [`spawn`] has to run.
async fn on_main<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    asked(toolkit::invoke, f).await
}

/// What a test's app starts with, as a launch with no settings file: what the previous
/// test left in the process's state is gone.
#[cfg(test)]
fn reset() {
    load_settings(None);
    *lock(&TEST_CONFIG_DIR) = None;
    *lock(&ASKS) = Asks::new();
    *lock(&JOBS) = None;
    MCP_STATUS.set(mcp::Status::Off);
}
