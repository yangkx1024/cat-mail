//! Invisible root component hosted by nsh's `run_app` on the engine thread.
//!
//! - Opens the main window and per-draft composer windows (`open_window`).
//! - Manages background residency (`QuitMode::Explicit`) and graceful shutdown: saves open
//!   composers, shuts down the engine, and ends nsh's event loop.
//! - Runs all operations on nsh's engine thread; other threads dispatch here via [`super::in_app`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::Poll;
use std::time::Duration;

use catmail_core::{DraftId, EditMark, MailClientBuilder};
use catmail_frontend::composer::{ComposeFrom, OpenComposers, Opening, window_title};
use catmail_frontend::settings::SettingsFile;
use catmail_frontend::system::instance::{Request, Requests};
use catmail_frontend::system::resident::{AtLaunch, Quit, QuitReason, Step, at_launch};
use futures_channel::{mpsc, oneshot};
use futures_util::StreamExt as _;
use nsh_core::desktop::{QuitMode, WindowAttributes};
use nsh_core::element::desktop::{
    OpenChange, WindowRef, cancel_quit_request, on_app_quit, on_quit_request, on_reopen,
    open_window, set_quit_mode, window,
};
use nsh_core::element::{Owner, Tokens, set_font_scale};
use nsh_core::prelude::*;

use super::{
    APP_ID, APP_NAME, FILE, Parts, appearance, load_settings, lock, settings, stop_serving_agents,
    theme_file, toolkit,
};
use crate::engine;
use crate::nsh_platform::{AppOptions, AppSource, Root};

/// Startup parameters passed to the app root via global state (nsh component props require
/// JS-compatible values).
struct Launch {
    /// Builder for the engine, or `None` in tests where the engine is already open.
    builder: Option<MailClientBuilder>,
    requests: Option<Requests>,
    /// Whether the app launched with `--background` (no initial window).
    hidden: bool,
}

static LAUNCH: Mutex<Option<Launch>> = Mutex::new(None);

/// Application hooks registered by [`run`].
static PARTS: Mutex<Option<Parts>> = Mutex::new(None);

fn parts() -> Parts {
    lock(&PARTS).expect("the app runs (`run`)")
}

/// Set once the engine has shut down or been abandoned during exit.
static FINISHED: AtomicBool = AtomicBool::new(false);

/// Tracks an open composer window: its handle, close-request sender, and edit lock.
/// Dropped when removed from [`COMPOSERS`], even if the view outlives the window.
type ComposerWindow = (WindowRef, mpsc::UnboundedSender<()>, Rc<EditMark>);

thread_local! {
    /// Root reactive owner for tasks that must outlive individual windows.
    static ROOT: Cell<Option<Owner>> = const { Cell::new(None) };
    /// Main window handle while open ([`set_main`]).
    static MAIN: RefCell<Option<WindowRef>> = const { RefCell::new(None) };
    static COMPOSERS: RefCell<OpenComposers<ComposerWindow>> = RefCell::default();
    /// Active shutdown state machine.
    static QUIT: RefCell<Quit<fn()>> = RefCell::default();
    /// Single-instance activation stream, cleared once shutdown begins ([`exit`]).
    static REQUESTS: RefCell<Option<Requests>> = RefCell::default();
}

/// Runs the application shell on the main thread until it quits and shuts down the engine.
/// When `hidden` is true, starts without opening a window. Returns the process exit code
/// (on Windows, nsh exits the process directly when its loop ends).
pub fn run(
    builder: MailClientBuilder,
    requests: Option<Requests>,
    file: Option<SettingsFile>,
    hidden: bool,
    parts: Parts,
) -> u8 {
    *lock(&PARTS) = Some(parts);
    let file = FILE.get_or_init(|| file.map(std::sync::Arc::new));
    load_settings(file.as_deref());
    *lock(&LAUNCH) = Some(Launch {
        builder: Some(builder),
        requests,
        hidden,
    });
    toolkit::launching();
    let options = AppOptions {
        title: APP_NAME.to_owned(),
        app_id: APP_ID.to_owned(),
        appearance: appearance(&settings()),
        // Attach the app icon to windows and toasts because the executable embeds none.
        #[cfg(windows)]
        icon: toolkit::icon(),
        // Start as an Accessory app when `--background` is passed so the Dock icon does not
        // flash; opening a window switches back to Regular. Keep Regular on normal launches
        // because Info.plist already displays the Dock icon immediately.
        #[cfg(target_os = "macos")]
        activation_policy: if hidden {
            nsh_platform_macos::ActivationPolicy::Accessory
        } else {
            nsh_platform_macos::ActivationPolicy::Regular
        },
        ..Default::default()
    };
    let code = crate::nsh_platform::run_app(AppSource::Rust(root()), options);
    finish();
    exit_code(code)
}

#[cfg(target_os = "linux")]
fn exit_code(code: nsh_platform_linux::gtk4::glib::ExitCode) -> u8 {
    code.get()
}

#[cfg(not(target_os = "linux"))]
fn exit_code(code: std::process::ExitCode) -> u8 {
    u8::from(code != std::process::ExitCode::SUCCESS)
}

/// Root component that wires platform quit/reopen events, engine startup, single-instance
/// requests, and application windows.
#[component]
pub(super) fn Catmail() -> impl IntoElement {
    ROOT.set(Some(Owner::current()));
    let Launch {
        builder,
        requests,
        hidden,
    } = lock(&LAUNCH).take().expect("a launch for the app's root");
    // Keep the app alive after the last window closes; shutdown runs after composers save.
    set_quit_mode(QuitMode::Explicit);
    // Allow OS logout/shutdown requests to wait for composers and cancel if a save fails
    // (macOS, Windows, and Linux session managers via longbridge/nsh#3669).
    nsh_core::element::desktop::set_quit_request_options(
        nsh_core::desktop::QuitRequestOptions::default().system(true),
    );
    on_quit_request(|| quit(QuitReason::Platform));
    // Reopen the main window on Dock/Finder clicks (macOS); secondary launches on Linux and
    // Windows hand over via single-instance IPC instead.
    on_reopen(|| show(None));
    // Ensure cleanup runs even when the OS terminates the app without asking first.
    on_app_quit(|| {
        finish();
        async {}
    });
    // Dispatch nsh notification clicks (including the click that launched the app). On Linux
    // notifications use GLib actions instead.
    spawn(async {
        loop {
            let id = next_notification_press().await.id;
            if !toolkit::notification_pressed(&id) {
                (parts().notification_pressed)(&id);
            }
        }
    });
    let mut applied_language = settings().language;
    crate::shell::i18n::apply(applied_language);
    restyle();
    spawn(async move {
        let (_, mut changes) = super::follow_settings();
        while changes.next().await.is_some() {
            let now = settings().language;
            if now != applied_language {
                applied_language = now;
                crate::shell::i18n::apply(now);
            }
            restyle();
        }
    });
    if let Some(mut jobs) = super::app_jobs() {
        spawn(async move {
            while let Some(job) = jobs.next().await {
                job();
            }
        });
    }
    #[cfg(target_os = "macos")]
    effect(super::appkit::menu_bar);
    spawn(async move {
        // Run toolkit startup on the main thread first so Windows can receive messages and
        // macOS can inspect whether the app launched at login.
        let started = run_on_main_thread(|| {
            toolkit::started();
            (parts().started)();
            toolkit::launched_at_login()
        });
        let at_login = started.await.unwrap_or(false);
        launched(hidden, at_login);
    });
    if let Some(builder) = builder {
        spawn(async move {
            // Clone a restorer before opening consumes `builder` in case startup fails.
            let restorer = builder.restorer();
            engine::opened_with(builder.open_async().await, Some(restorer));
            match engine::open() {
                Some(client) => {
                    // Always surface the window after a backup restore, even if launched hidden.
                    if client.restored() {
                        show(None);
                    }
                    under_root(parts().engine_opened_in_app);
                    let _ = super::on_main(move || {
                        (parts().engine_opened)();
                        super::serve_agents(client);
                    })
                    .await;
                }
                // Ensure a window opens to show the startup error if launched headless.
                None if !windows_open() => show(None),
                None => {}
            }
        });
    }
    REQUESTS.set(requests);
    spawn(answer());
    // Invisible root element; all UI renders inside windows opened from here.
    view()
}

/// Applies the current theme, color scheme and text size to all windows.
pub(super) fn restyle() {
    let settings = settings();
    set_color_scheme(appearance(&settings));
    set_font_scale(settings.font_scale());
    let theme = theme_file(&settings)
        .and_then(|file| match nsh_base::Theme::from_json_lenient(&file) {
            Ok((theme, _)) => Some(theme),
            Err(e) => {
                tracing::warn!(error = %e, "couldn't apply the theme");
                None
            }
        })
        .unwrap_or_default();
    set_tokens(Tokens::from(theme));
}

/// Spawns `future` under the app root so it runs until the app quits.
pub(crate) fn in_root(future: impl Future<Output = ()> + 'static) {
    under_root(|| drop(spawn(future)));
}

/// Runs `f` under the app root so created tasks, signals, and effects persist until quit.
fn under_root(f: impl FnOnce()) {
    match ROOT.get() {
        Some(root) => root.run(f),
        None => f(),
    }
}

/// Handles single-instance activation requests until shutdown begins.
async fn answer() {
    // Poll [`REQUESTS`] directly so [`exit`] can clear it immediately without waiting.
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
            Request::Activate { activation_token } => show(activation_token),
        }
    }
}

/// Decides at startup whether to open the main window or stay resident without one.
fn launched(hidden: bool, at_login: bool) {
    match at_launch(
        hidden || at_login,
        settings().keep_running,
        engine::usable(),
    ) {
        AtLaunch::Window => show(None),
        AtLaunch::NoWindow => {
            tracing::info!(at_login, "launched without a window; running on");
            resident();
        }
    }
}

/// Transitions the app to background residency (hides the Dock icon on macOS).
fn resident() {
    drop(run_on_main_thread(toolkit::resident));
}

/// Opens or focuses the main window, passing `activation_token` to grant focus on Wayland.
pub(super) fn show(activation_token: Option<String>) {
    let open = MAIN.with_borrow(Clone::clone);
    match open {
        Some(main) => main.focus(),
        None => match main_window() {
            Some(main) => {
                set_main(Some(main));
                tracing::info!("main window opened");
            }
            // Quit if nsh cannot create windows (for example, missing display capability).
            None => {
                tracing::error!("the main window couldn't be opened");
                if !windows_open() {
                    step(Quit::no_window);
                }
                return;
            }
        },
    }
    // Present via the toolkit after the current commit renders the window.
    drop(run_on_main_thread(move || {
        toolkit::presented(activation_token.as_deref());
    }));
}

/// Cross-thread flag tracking whether the main window is currently open (`main_window_open`).
static MAIN_OPEN: AtomicBool = AtomicBool::new(false);

fn set_main(main: Option<WindowRef>) {
    MAIN_OPEN.store(main.is_some(), Ordering::SeqCst);
    MAIN.set(main);
}

/// Reports from any thread whether the main window is open (shown or minimized).
#[cfg(any(target_os = "linux", windows))]
pub fn main_window_open() -> bool {
    MAIN_OPEN.load(Ordering::SeqCst)
}

/// Reports whether either the main window or any composer window is open.
fn windows_open() -> bool {
    MAIN.with_borrow(Option::is_some) || !COMPOSERS.with_borrow(OpenComposers::is_empty)
}

/// Window IDs for the main window and per-draft composer windows.
const MAIN_WINDOW: &str = "main";

fn composer_window_id(draft: DraftId) -> String {
    format!("composer-{draft}")
}

fn main_window() -> Option<WindowRef> {
    // Clear handle and suspend mailbox asks until the main window reopens.
    let closed = |change: &OpenChange| {
        if change.open {
            return;
        }
        tracing::info!("main window closed");
        set_main(None);
        lock(&super::ASKS).closed();
        window_removed();
    };
    open_window(
        window()
            .id(MAIN_WINDOW)
            // nsh keeps the main window's placement in its app storage (under the root's
            // app id) and fits it on the displays when it opens again, with no app-side
            // resize watchers.
            .restore_bounds(true)
            .title(APP_NAME)
            .default_size(size(px(1280.0), px(800.0)))
            .on_open_change(closed)
            .content(|| {
                content(
                    MAIN_WINDOW,
                    || nsh_core::element::desktop::current_window().close(),
                    |w| (parts().main_window)(w),
                )
            }),
    )
    .inspect(|_| opened_for_test(MAIN_WINDOW, APP_NAME))
}

/// Wraps a window's view with a per-window [`super::Window`] state and test ID.
/// Binds Ctrl+W to `close` on Windows (GTK and AppKit handle it through nsh/menus).
#[cfg_attr(not(windows), allow(unused_variables))]
fn content(
    id: &str,
    close: impl Fn() + 'static,
    view: impl FnOnce(super::Window) -> AnyElement,
) -> AnyElement {
    let w = super::Window::new();
    #[cfg(windows)]
    on_key("mod+w", move |_| close());
    nsh_core::element::view()
        .flex_1()
        .test_id(id)
        .child(view(w))
        .into_element()
}

/// Log of opened windows `(id, title)` inspected by headless tests.
#[cfg(test)]
pub(super) static OPENED: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

#[cfg_attr(not(test), allow(unused_variables))]
fn opened_for_test(id: &str, title: &str) {
    #[cfg(test)]
    lock(&OPENED).push((id.to_owned(), title.to_owned()));
}

/// Focuses an existing composer window for `draft` and returns whether one was open.
fn activate(draft: DraftId) -> bool {
    let window = COMPOSERS.with_borrow(|open| open.window(draft));
    window.inspect(|(window, ..)| window.focus()).is_some()
}

/// Claims opening rights for `from` unless its draft window is already open or opening.
pub fn begin_opening(from: ComposeFrom) -> bool {
    let open = matches!(from, ComposeFrom::Draft(id) if activate(id));
    !open && COMPOSERS.with_borrow_mut(|open| open.begin_opening(from))
}

/// Factory function for a composer window's root view, receiving close notifications on its
/// channel.
pub type ComposerView = fn(super::Window, Opening, mpsc::UnboundedReceiver<()>) -> AnyElement;

/// Opens a composer window for `opening`, or focuses the existing window if one opened while
/// the draft was loading.
pub fn opened(from: ComposeFrom, opening: Option<(Opening, EditMark)>, view: ComposerView) {
    COMPOSERS.with_borrow_mut(|open| open.end_opening(from));
    let Some((opening, mark)) = opening else {
        return;
    };
    let id = opening.draft.id;
    if activate(id) {
        return;
    }
    let title = crate::shell::i18n::text_now(&window_title(&opening.draft.content.subject));
    let (asks, close_requests) = mpsc::unbounded();
    // Consume the initial `Opening` state only on the first mount.
    let start = RefCell::new(Some((opening, close_requests)));
    // Ask the composer view to save before closing instead of closing immediately (`composer_closed`).
    let ask = asks.clone();
    let gone = move |change: &OpenChange| {
        if !change.open {
            COMPOSERS.with_borrow_mut(|open| open.remove(id));
            window_removed();
        }
    };
    let window_id = composer_window_id(id);
    let content_id = window_id.clone();
    let window = open_window(
        window()
            .id(window_id)
            .title(title.clone())
            .default_size(size(px(760.0), px(680.0)))
            .attributes(composer_attributes())
            .on_close_press({
                let ask = ask.clone();
                move |_| ask_to_close(&ask, id)
            })
            .on_open_change(gone)
            .content(move || {
                // Route Ctrl+W through the same save-and-close flow as the close button.
                let ask = ask.clone();
                content(
                    &content_id,
                    move || ask_to_close(&ask, id),
                    |w| match start.borrow_mut().take() {
                        Some((opening, close_requests)) => view(w, opening, close_requests),
                        None => nsh_core::element::view().into_element(),
                    },
                )
            }),
    );
    if let Some(window) = window {
        opened_for_test(&composer_window_id(id), &title);
        COMPOSERS.with_borrow_mut(|open| open.insert(id, (window, asks, Rc::new(mark))));
    }
}

/// Asks the composer view for `draft` to save and close, or closes its window immediately if
/// the view receiver was already dropped.
fn ask_to_close(ask: &mpsc::UnboundedSender<()>, draft: DraftId) {
    if ask.unbounded_send(()).is_err() {
        composer_closed(draft);
    }
}

/// Window attributes enforcing minimum composer size and intercepting close button presses.
fn composer_attributes() -> WindowAttributes {
    let mut attributes = WindowAttributes::default();
    attributes.min_size = Some(Some(size(px(480.0), px(360.0))));
    attributes.close_on_press = Some(false);
    attributes
}

/// Closes the composer window for `draft` asynchronously after the view finishes saving.
pub fn composer_closed(draft: DraftId) {
    let window = COMPOSERS.with_borrow_mut(|open| {
        let window = open.window(draft);
        open.remove(draft);
        window
    });
    if let Some((window, ..)) = window {
        in_root(async move { window.close() });
    }
}

/// Cancels a quit-triggered close-all sequence when a composer aborts closing.
pub fn stop_closing_all() {
    COMPOSERS.with_borrow_mut(|open| open.stop_closing_all());
}

/// Asks all open composers to save and close, resolving to `true` only if every composer
/// closed without errors.
fn close_all() -> oneshot::Receiver<bool> {
    let (windows, answer) = COMPOSERS.with_borrow_mut(|open| open.close_all());
    for (_, asks, _) in windows {
        let _ = asks.unbounded_send(());
    }
    answer
}

/// Checks after a window closes whether to quit or enter background residency when
/// `keep_running` is enabled.
fn window_removed() {
    if !windows_open() {
        let keep_running = settings().keep_running;
        step(|quit| quit.last_window_gone(keep_running, engine::usable()));
    }
}

/// Initiates graceful quit, asking every open composer to save first. Cancels platform quit
/// (including macOS logout) if any composer refuses to close.
pub fn quit(reason: QuitReason) {
    step(|quit| quit.ask(reason));
}

/// Initiates [`quit`] and runs `then` after the engine shuts down unless the quit is
/// cancelled. No-ops if a quit is already in progress.
pub fn quit_then(reason: QuitReason, then: fn()) {
    step(|quit| quit.ask_then(reason, Some(then)));
}

/// Initiates [`quit`] and relaunches the app once this process exits to apply a staged
/// backup restore.
pub fn restart_restored() {
    quit_then(QuitReason::Restore, start_in_flatpak);
}

/// Reports whether the process is running inside a Flatpak sandbox, where only the portal
/// can relaunch the app after exit.
fn in_flatpak() -> bool {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    return catmail_frontend::in_flatpak();
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    false
}

/// Requests a Flatpak portal restart so the new instance waits for this process to release
/// the data directory; non-Flatpak builds restart via nsh in [`end`].
fn start_in_flatpak() {
    if in_flatpak()
        && let Err(e) = catmail_frontend::system::update::restart()
    {
        tracing::error!(error = %e, "couldn't start the app again; quitting without it");
    }
}

/// Terminates or restarts nsh's event loop according to `reason`.
fn end(reason: QuitReason) {
    let restart = reason == QuitReason::Restore && !in_flatpak();
    // Headless tests only track quit vs. restart rather than spawning a new process.
    #[cfg(test)]
    RESTARTED.store(restart, Ordering::SeqCst);
    #[cfg(not(test))]
    if restart {
        nsh_core::element::desktop::restart();
        return;
    }
    nsh_core::element::desktop::quit();
}

/// Records whether the last test quit requested a restart ([`restart_restored`]).
#[cfg(test)]
pub static RESTARTED: AtomicBool = AtomicBool::new(false);

/// Handles a termination signal (`SIGHUP`, `SIGINT`, or `SIGTERM`); a second signal skips
/// composer saves and exits immediately.
pub(super) fn signalled(signal: &str) {
    tracing::info!(signal, "quitting on a signal");
    step(Quit::signal);
}

/// Returns the active [`QuitReason`] if shutdown is underway.
fn quitting() -> Option<QuitReason> {
    QUIT.with_borrow(Quit::reason)
}

/// Advances the [`Quit`] state machine and executes the resulting [`Step`].
fn step(next: impl FnOnce(&mut Quit<fn()>) -> Step<fn()>) {
    take(QUIT.with_borrow_mut(next));
}

/// Executes a [`Step`] outside the `RefCell` borrow on [`QUIT`].
fn take(step: Step<fn()>) {
    match step {
        Step::Nothing => {}
        Step::CloseComposers => {
            let closed = close_all();
            in_root(async move {
                let all = closed.await == Ok(true);
                take(QUIT.with_borrow_mut(|quit| quit.composers_closed(all)));
            });
        }
        Step::Exit { reason, then } => in_root(exit(reason, then)),
        Step::CallOff(reason) => {
            tracing::info!(%reason, "quit called off: a composer stayed open");
            cancel_quit_request();
        }
        Step::EndNow => {
            tracing::info!("quitting at once");
            nsh_core::element::desktop::quit();
        }
        Step::RunOn => {
            tracing::info!("no window open; running on");
            resident();
            // Reclaim freed heap pages once closed windows have released their memory.
            in_root(async {
                timer(Duration::from_secs(2)).await;
                if !windows_open() && quitting().is_none() {
                    std::thread::spawn(catmail_frontend::system::memory::release_freed);
                }
            });
        }
    }
}

/// Maximum time to wait for engine shutdown before forcing exit so a stalled write cannot
/// block process exit or OS session shutdown.
const ENGINE_CLOSING: Duration = Duration::from_secs(2);

/// Closes remaining windows, shuts down the engine off the UI thread, and exits nsh.
/// Shuts down the engine before calling `end` because on Windows nsh exits the process
/// directly inside `end`.
// korsai-ignore[blocking-in-async]: `in_flatpak` is one stat of a file in the sandbox's root
async fn exit(reason: QuitReason, then: Option<fn()>) {
    // Drop the single-instance receiver immediately so concurrent launches wait and restart
    // cleanly instead of handing off to an exiting process.
    if REQUESTS.with_borrow_mut(Option::take).is_some() {
        tracing::info!("no longer answering later launches");
    }
    if let Some(main) = MAIN.take() {
        main.close();
    }
    // Run shutdown off the engine thread so window teardown does not block on MCP or engine
    // shutdown.
    let _ = super::tasks::off_thread(move || shut_down(reason, then)).await;
    end(reason);
}

/// Fallback shutdown invoked when the platform terminates the app without running [`exit`].
fn finish() {
    shut_down(quitting().unwrap_or(QuitReason::Platform), None);
}

/// Stops the MCP host, shuts down the engine (waiting up to [`ENGINE_CLOSING`]), and runs
/// `then` ([`quit_then`]). Executes at most once per process.
fn shut_down(reason: QuitReason, then: Option<fn()>) {
    if FINISHED.swap(true, Ordering::SeqCst) {
        return;
    }
    tracing::info!(%reason, "quitting");
    stop_serving_agents();
    if let Some(client) = engine::take() {
        client.shut_down();
        if !closes_within(client.closed(), ENGINE_CLOSING) {
            // Proceeding leaves SQLite in crash-recoverable WAL state for the next launch.
            tracing::warn!(waited = ?ENGINE_CLOSING, "the engine didn't close in time, quitting without it");
        }
    }
    if let Some(then) = then {
        then();
    }
}

/// Waits up to `limit` on a detached thread for `closed` to resolve, leaving the thread
/// behind on timeout because the process is about to exit.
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

/// Configures the shell root for headless tests with no launch requests and a pre-opened
/// engine.
#[cfg(test)]
pub(super) fn launch_for_test(parts: Parts) {
    *lock(&PARTS) = Some(parts);
    *lock(&LAUNCH) = Some(Launch {
        builder: None,
        requests: None,
        hidden: false,
    });
    FINISHED.store(false, Ordering::SeqCst);
    MAIN_OPEN.store(false, Ordering::SeqCst);
    RESTARTED.store(false, Ordering::SeqCst);
}

/// Builds the nsh [`Root`] configured with the app's translation catalogs.
pub(super) fn root() -> Root {
    Root::of::<Catmail>()
        // Names the directory nsh keeps the app's storage in (the main window's
        // placement): without an id it is `default`, which nsh apps would share.
        .app_id(APP_ID)
        .translations(crate::shell::i18n::translations())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{APP_ID, closes_within, root};

    #[test]
    fn nsh_keeps_the_apps_storage_under_its_id() {
        assert_eq!(root().app_id_ref(), Some(APP_ID));
    }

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
