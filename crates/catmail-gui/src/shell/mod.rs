//! Application shell and window host built around nsh's `run_app` ([`run`]).
//!
//! - Root lifecycle ([`app`]): owns window creation, background residency, quitting, engine
//!   startup/shutdown, and the local MCP server host. Each window has its own [`Window`]
//!   local state.
//! - Platform UI thread ([`spawn`], [`show_at`]): runs toolkit-specific integrations (`gtk.rs`,
//!   `appkit.rs`, `win32.rs`, or `headless.rs` in tests), tray, and notifications
//!   ([`chose`], [`Parts::notification_pressed`]).
//! - View decoupling: receives main-window and lifecycle hooks from `main.rs` ([`Parts`]);
//!   receives composer views when opened ([`opened`]).
//! - Shared utilities: background worker helpers ([`tasks`]), theme mapping ([`theme`]),
//!   and window title-bar chrome ([`chrome`]).

mod app;
// Compile every platform toolkit module so `--all-targets` checks them; tests run headless.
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

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError};

use catmail_core::{DraftId, MailClient, OutboxId};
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

/// Application hooks provided by `main.rs` outside the shell crate.
#[derive(Clone, Copy)]
pub struct Parts {
    /// Builds the main window's root view.
    pub main_window: fn(Window) -> AnyElement,
    /// Runs once on the main thread after the toolkit event loop starts.
    pub started: fn(),
    /// Runs once on the main thread after the engine finishes opening.
    pub engine_opened: fn(),
    /// Runs once in the app root after the engine opens (tray and notifications).
    pub engine_opened_in_app: fn(),
    /// Handles a notification activation (`id`) not claimed by the platform toolkit (such
    /// as macOS update reminders), invoked from the app root or main thread.
    pub notification_pressed: fn(&str),
}

pub use catmail_frontend::APP_ID;

/// Application display name used for the main window title and tray tooltip.
pub const APP_NAME: &str = "catmail";

/// Process-wide active settings watched by windows and background components.
static SETTINGS: LazyLock<Watched<Settings>> = LazyLock::new(|| Watched::new(Settings::default()));

/// Backing settings file and adjacent themes folder; `None` runs with in-memory settings.
static FILE: OnceLock<Option<Arc<SettingsFile>>> = OnceLock::new();

static THEMES: LazyLock<Mutex<Themes>> = LazyLock::new(Mutex::default);

/// Acquires `mutex`, recovering the inner value if a previous holder panicked.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn settings() -> Settings {
    SETTINGS.get()
}

/// Updates settings from any view, queues a background disk write, and notifies watchers
/// (such as [`follow_settings`]).
pub fn update_settings(change: impl FnOnce(&mut Settings)) {
    let file = FILE.get().cloned().flatten();
    // Queue serialized snapshots in mutation order so the latest snapshot always wins.
    let queue = |settings: &Settings| {
        if let Some(file) = &file {
            file.queue(settings.clone());
        }
    };
    if SETTINGS.update(change, queue).is_none() {
        return;
    }
    if let Some(file) = file {
        // Each write flushes the latest queued snapshot regardless of thread scheduling.
        std::thread::spawn(move || file.write_pending());
    }
}

/// Halts further settings writes for this run before restoring a backup into the config
/// directory. Blocks until any in-flight write completes.
pub fn stop_saving_settings() {
    if let Some(file) = FILE.get().cloned().flatten() {
        file.stop_saving();
    }
}

/// Returns the current settings and a stream of subsequent updates.
pub fn follow_settings() -> (Settings, mpsc::UnboundedReceiver<Settings>) {
    SETTINGS.follow()
}

/// Returns the app configuration directory used to store state such as [`tokens`] and
/// [`themes_dir`].
pub fn config_dir() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(dir) = lock(&TEST_CONFIG_DIR).clone() {
        return Some(dir);
    }
    FILE.get()?.as_ref().map(|file| file.dir().to_owned())
}

/// Overrides [`config_dir`] in tests because test runs have no settings file.
#[cfg(test)]
pub static TEST_CONFIG_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn themes_dir() -> Option<PathBuf> {
    FILE.get()?.as_ref().map(|file| file.themes_dir())
}

/// Calls `f` with mutable access to loaded themes; call [`themes_changed`] afterward to
/// refresh windows.
pub fn with_themes<R>(f: impl FnOnce(&mut Themes) -> R) -> R {
    f(&mut lock(&THEMES))
}

/// Reapplies themes across all open windows after the theme list changes.
pub fn themes_changed() {
    in_app(app::restyle);
}

/// Builds the shadcn-format theme CSS variables JSON for the configured light and dark themes.
fn theme_file(settings: &Settings) -> Option<String> {
    let themes = lock(&THEMES);
    let light = themes.pick(&settings.light_theme, DEFAULT_LIGHT)?;
    let dark = themes.pick(&settings.dark_theme, DEFAULT_DARK)?;
    Some(crate::shell::theme::css_vars(&light.config, &dark.config))
}

/// Loads settings and themes from `file`, falling back to defaults when `file` is `None`.
fn load_settings(file: Option<&SettingsFile>) {
    SETTINGS.set(file.map(SettingsFile::load).unwrap_or_default());
    *lock(&THEMES) = Themes::load(file.map(SettingsFile::themes_dir).as_deref());
}

/// Resolves the active appearance from `settings`, honoring `CATMAIL_GUI_APPEARANCE`
/// (`dark` or `light`) for automated screenshots.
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

/// Dedicated MCP server host (`catmail_frontend::settings::mcp::Host`) running on its own
/// thread from engine startup until application shutdown when enabled by settings.
static MCP: Mutex<Option<mcp::Host>> = Mutex::new(None);

/// Latest status reported by the MCP server host, watched by views.
static MCP_STATUS: Watched<mcp::Status> = Watched::new(mcp::Status::Off);

/// Returns the MCP bearer-token store in the config directory, or `None` if unavailable.
pub fn tokens() -> Option<mcp::Tokens> {
    FILE.get()?
        .as_ref()
        .map(|file| mcp::Tokens::new(file.dir()))
}

/// Returns the current MCP status and a stream of status updates.
pub fn follow_mcp() -> (mcp::Status, mpsc::UnboundedReceiver<mcp::Status>) {
    MCP_STATUS.follow()
}

fn mcp_said(status: mcp::Status) {
    MCP_STATUS.set(status);
}

fn mcp_settings() -> McpSettings {
    SETTINGS.with(|s| s.mcp)
}

/// Starts the MCP server host once the engine opens and keeps it synced with settings on
/// the main thread's event loop.
fn serve_agents(client: MailClient) {
    let Some(tokens) = tokens() else {
        mcp_said(mcp::Status::Failed(Text::key(
            "settings.agents.no_config_dir",
        )));
        return;
    };
    // Subscribe before reading settings so changes during startup are not missed.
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
            // Read current settings rather than the event payload so out-of-order updates
            // converge to the latest state; the host ignores duplicate configs.
            if let Some(host) = &*lock(&MCP) {
                host.want(&mcp_settings());
            }
        }
    });
}

/// Stops the MCP server before shutting down the engine so in-flight requests finish cleanly.
fn stop_serving_agents() {
    let host = lock(&MCP).take();
    if let Some(host) = host {
        host.shut_down();
    }
}

/// Pending UI requests from the tray, notifications or the macOS application menu, plus the last
/// viewed mailbox location.
static ASKS: Mutex<Asks> = Mutex::new(Asks::new());

fn ask(ask: Ask) {
    lock(&ASKS).ask(ask);
}

/// Drains requests queued while the main window was closed and streams new ones ([`Asks::follow`]).
pub fn follow_asks() -> (Vec<Ask>, mpsc::UnboundedReceiver<Ask>) {
    lock(&ASKS).follow()
}

/// Records the main window's current `place` so the next open restores it.
pub fn left_at(place: Option<Place>) {
    lock(&ASKS).left_at(place);
}

/// Opens or focuses the main window and optionally navigates to `to`. Callable from any thread.
pub fn show_at(to: Option<Destination>) {
    if let Some(to) = to {
        ask(Ask::GoTo(to));
    }
    in_app(|| app::show(None));
}

/// Opens or focuses the main window and shows the Settings dialog. Used by the macOS
/// application menu in addition to the shared Ctrl+, / Cmd+, shortcut (and by tests on every
/// platform).
#[cfg(any(target_os = "macos", test))]
pub fn show_settings() {
    ask(Ask::Settings);
    in_app(|| app::show(None));
}

/// Dispatches a tray icon or tray menu command on the app root. On Wayland, window activation
/// uses the token provided by the tray to nsh.
pub fn chose(command: Command) {
    match command {
        Command::Open => app::show(None),
        Command::Compose => {
            ask(Ask::Compose);
            app::show(None);
        }
        // Background sync reports progress and failures via account status, even without a window.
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

/// Triggers Ctrl+Q shutdown from the main thread when intercepted by the toolkit (Win32).
#[cfg(windows)]
fn quit_on_shortcut() {
    in_app(|| app::quit(QuitReason::Shortcut));
}

/// Handles a termination signal (`SIGHUP`, `SIGINT`, `SIGTERM`, or console Ctrl+C on Windows).
/// A second signal forces immediate exit.
fn signalled(signal: &'static str) {
    in_app(move || app::signalled(signal));
}

/// Registers a `ctrlc` handler for `signals` on macOS and Windows. On Linux, GLib handles
/// Unix signals directly on its loop.
#[cfg(any(target_os = "macos", windows))]
fn quit_on_ctrlc(signals: &'static str) {
    let handled = ctrlc::set_handler(move || signalled(signals));
    if let Err(e) = handled {
        tracing::warn!(error = %e, "{signals} end the app without saving");
    }
}

/// Closure queued from any thread to execute on the nsh engine thread.
type Job = Box<dyn FnOnce() + Send>;

/// Cross-thread job queue drained by the app root once started (`app_jobs`).
struct Jobs {
    ask: mpsc::UnboundedSender<Job>,
    /// Receiver taken once by the app root when it starts.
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

/// Queues `f` to run on the nsh engine thread from any thread; no-ops after the app stops.
pub(crate) fn in_app(f: impl FnOnce() + Send + 'static) {
    with_jobs(|jobs| {
        let _ = jobs.ask.unbounded_send(Box::new(f));
    });
}

/// Runs `f` on the nsh engine thread and awaits its result, returning `None` if the app
/// stopped first. Used for app-thread-only state such as localized text (`i18n::text_now`).
#[cfg(target_os = "linux")]
pub(crate) async fn from_app<R: Send + 'static>(
    f: impl FnOnce() -> R + Send + 'static,
) -> Option<R> {
    asked(in_app, f).await
}

/// Dispatches `f` via `run` and awaits its result, returning `None` if the sender drops.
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

/// Takes the job receiver for the app root's worker task; returns `None` after the first call.
fn app_jobs() -> Option<mpsc::UnboundedReceiver<Job>> {
    with_jobs(|jobs| jobs.asked.take())
}

/// Runs `f` on the platform toolkit's main thread and awaits its result (`None` if stopped).
///
/// Uses [`toolkit::invoke`] rather than nsh's `run_on_main_thread` because `run_on_main_thread`
/// only accepts calls from nsh's engine thread, runs after the turn's batches, and in
/// `nsh-testing` runs on the engine thread itself instead of the test's main thread.
async fn on_main<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    asked(toolkit::invoke, f).await
}

/// Resets process-wide shell state between tests so each test starts cleanly without a
/// settings file.
#[cfg(test)]
fn reset() {
    load_settings(None);
    *lock(&TEST_CONFIG_DIR) = None;
    *lock(&ASKS) = Asks::new();
    *lock(&JOBS) = None;
    MCP_STATUS.set(mcp::Status::Off);
}

/// Presents a sent / scheduled undo notice in the main window.
type SentNoticeHandler = fn(Window, DraftId, OutboxId, bool);

thread_local! {
    /// The main mailbox window while open, for toasts triggered from composer windows.
    static MAIN_VIEW: RefCell<Option<Window>> = const { RefCell::new(None) };
    /// Sent notices waiting for the main window to open.
    static PENDING_SENT: RefCell<Vec<(DraftId, OutboxId, bool)>> = const { RefCell::new(Vec::new()) };
    /// Presents a sent / scheduled notice in the main window, provided by the mailbox.
    static SENT_NOTICE: Cell<Option<SentNoticeHandler>> = const { Cell::new(None) };
}

/// Records the main window view for notices shown after a composer closes.
pub(crate) fn set_main_view(view: Option<Window>) {
    MAIN_VIEW.with(|v| *v.borrow_mut() = view);
}

/// Registers the mailbox's sent / scheduled toast handler when the main window opens.
pub(crate) fn set_sent_notice_handler(handler: SentNoticeHandler) {
    SENT_NOTICE.with(|h| h.set(Some(handler)));
}

/// Shows a "sent / scheduled" toast with Undo in the main window, restoring the draft if
/// clicked before the SMTP attempt begins.
pub fn notify_sent(draft: DraftId, outbox: OutboxId, scheduled: bool) {
    let shown = MAIN_VIEW.with(|view| *view.borrow());
    let handler = SENT_NOTICE.with(Cell::get);
    match (shown, handler) {
        (Some(w), Some(show)) => show(w, draft, outbox, scheduled),
        _ => PENDING_SENT.with(|p| p.borrow_mut().push((draft, outbox, scheduled))),
    }
}

/// Shows any sent notices queued while no main window was open.
pub(crate) fn flush_sent_notices(w: Window) {
    let Some(show) = SENT_NOTICE.with(Cell::get) else {
        return;
    };
    let pending: Vec<_> = PENDING_SENT.with(|p| std::mem::take(&mut *p.borrow_mut()));
    for (draft, outbox, scheduled) in pending {
        show(w, draft, outbox, scheduled);
    }
}
