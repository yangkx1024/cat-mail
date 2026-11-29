//! The app's root, which nsh's `run_app` runs on its engine thread: an invisible host
//! that lives until the app quits, with the app's windows opened from it (nsh's
//! `open_window`): the main window, and a composer's per draft. With none open it runs on
//! (`QuitMode::Explicit`) as the settings say, and it decides when it quits: the
//! composers save first, then the engine shuts down, then nsh's run ends.
//!
//! Everything here runs on the engine's thread; the main thread asks for it with
//! [`super::in_app`].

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
use catmail_frontend::system::resident::{
    AfterLastWindow, AtLaunch, QuitReason, after_last_window, at_launch,
};
use futures_channel::{mpsc, oneshot};
use futures_util::StreamExt as _;
use futures_util::future::{Either, select};
use nsh_core::desktop::{QuitMode, WindowAttributes};
use nsh_core::element::desktop::{
    OpenChange, WindowRef, cancel_quit_request, on_app_quit, on_quit_request, on_reopen,
    open_window, set_quit_mode, window,
};
use nsh_core::element::{Owner, Tokens};
use nsh_core::prelude::*;

use super::{
    APP_ID, APP_NAME, FILE, MAIN_OPEN, Parts, appearance, load_settings, lock, settings,
    stop_serving_agents, theme_file, toolkit,
};
use crate::engine;
use crate::nsh_platform::{AppOptions, AppSource, Root};

/// What the launch hands the app's root: nsh's props are values JS has, so it comes this
/// way.
struct Launch {
    /// The engine to open, unless it is open already (a test's).
    builder: Option<MailClientBuilder>,
    requests: Option<Requests>,
    /// The launch asked for no window (`--background`).
    hidden: bool,
}

static LAUNCH: Mutex<Option<Launch>> = Mutex::new(None);

/// What the app runs besides the shell, from [`run`] on.
static PARTS: Mutex<Option<Parts>> = Mutex::new(None);

fn parts() -> Parts {
    lock(&PARTS).expect("the app runs (`run`)")
}

/// Why the app is quitting, once it is sure to: from any thread, for [`finish`].
static QUIT_REASON: Mutex<Option<QuitReason>> = Mutex::new(None);

/// The engine has shut down (or was given up on), however the app ended.
static FINISHED: AtomicBool = AtomicBool::new(false);

/// What runs once the engine has closed, if the quit that asked for it goes through
/// ([`quit_then`]).
static THEN: Mutex<Option<fn()>> = Mutex::new(None);

/// A composer's window, how to ask its view to close it, and the mark that keeps others
/// (an agent) from changing its draft: dropped once the window is gone from
/// [`COMPOSERS`], however long the view holds on.
type ComposerWindow = (WindowRef, mpsc::UnboundedSender<()>, Rc<EditMark>);

thread_local! {
    /// The root's owner: the app's own work runs under it, not a window's that closes.
    static ROOT: Cell<Option<Owner>> = const { Cell::new(None) };
    /// The main window, while it is open.
    static MAIN: RefCell<Option<WindowRef>> = const { RefCell::new(None) };
    static COMPOSERS: RefCell<OpenComposers<ComposerWindow>> = RefCell::default();
    /// Quit was asked for, and why: the composers are closing, or the app is quitting.
    static QUITTING: Cell<Option<QuitReason>> = const { Cell::new(None) };
    /// The launch asked for no window (`--background`).
    static HIDDEN: Cell<bool> = const { Cell::new(false) };
    /// What later launches ask for, until the app is sure to quit ([`stop_answering`]).
    static REQUESTS: RefCell<Option<Requests>> = RefCell::default();
}

/// Runs the app made of `parts` until it quits, then shuts the engine down: the process's
/// exit code. `hidden`, it opens no window at launch, as once its last is closed. On the
/// main thread. On Windows it doesn't return: nsh ends the process once its run is over.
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
    (parts.launching)();
    toolkit::launching();
    let options = AppOptions {
        title: APP_NAME.to_owned(),
        app_id: APP_ID.to_owned(),
        appearance: appearance(&settings()),
        // With `--background`, the Dock icon doesn't flash up first (a login's launch is
        // only known once it has finished). Showing a window makes the app regular,
        // whatever the launch. Not accessory for every launch: the bundle's Dock icon is
        // up already (Info.plist), and would go and come back.
        #[cfg(target_os = "macos")]
        activation_policy: if hidden {
            nsh_platform_macos::ActivationPolicy::Accessory
        } else {
            nsh_platform_macos::ActivationPolicy::Regular
        },
        ..Default::default()
    };
    let code = crate::nsh_platform::run_app(AppSource::Rust(Root::of::<Catmail>()), options);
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

/// The app's root: what it hears of the platform (quitting, reopening), the engine's
/// opening, later launches, and the windows it opens.
#[component]
pub(super) fn Catmail() -> impl IntoElement {
    ROOT.set(Some(Owner::current()));
    let Launch {
        builder,
        requests,
        hidden,
    } = lock(&LAUNCH).take().expect("a launch for the app's root");
    HIDDEN.set(hidden);
    // The app decides, once its last window is gone, and before quitting: the composers
    // save what they hold first.
    set_quit_mode(QuitMode::Explicit);
    // A logout waits for them too, and a composer that can't close calls it off.
    #[cfg(target_os = "macos")]
    {
        let mut options = nsh_core::desktop::QuitRequestOptions::default();
        options.system = true;
        nsh_core::element::desktop::set_quit_request_options(options);
    }
    on_quit_request(|| quit(QuitReason::Platform));
    // The Dock's icon, Finder; on Linux and Windows nothing launches the app again but
    // the desktop, as a notification's click does: later launches hand over themselves.
    on_reopen(|| show(None));
    // However the app ends: also as the platform ends it (a session ending), without
    // asking.
    on_app_quit(|| {
        finish();
        async {}
    });
    restyle();
    spawn(async {
        let (_, mut changes) = super::follow_settings();
        while changes.next().await.is_some() {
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
    super::appkit::menu_bar();
    spawn(async move {
        // The main thread's part first: on Windows it can be asked for things from then
        // on, and on macOS it knows whether the launch was the login's.
        let started = run_on_main_thread(|| {
            toolkit::started();
            (parts().started)();
            toolkit::launched_at_login()
        });
        let at_login = started.await.unwrap_or(false);
        launched(at_login);
    });
    if let Some(builder) = builder {
        spawn(async move {
            engine::opened_with(builder.open_async().await);
            match engine::open() {
                Some(client) => {
                    let _ = super::on_main(move || {
                        (parts().engine_opened)();
                        super::serve_agents(client);
                    })
                    .await;
                }
                // Launched without one, or it was closed while the engine opened: the
                // window says why, and the app quits once it is closed.
                None if !windows_open() => show(None),
                None => {}
            }
        });
    }
    REQUESTS.set(requests);
    spawn(answer());
    // The host shows nothing: the windows are the app's own.
    view()
}

/// Gives every window the settings' theme and appearance. ⚠️ Not their text size: nsh
/// has it on an embedded view only (`AppView::set_font_scale`), and `run_app` hands the
/// app none.
pub(super) fn restyle() {
    let settings = settings();
    set_color_scheme(appearance(&settings));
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

/// Runs `future` under the app's root: on until the app quits, whatever window started it.
fn in_root(future: impl Future<Output = ()> + 'static) {
    match ROOT.get() {
        Some(root) => root.run(|| drop(spawn(future))),
        None => drop(spawn(future)),
    }
}

/// What later launches ask for, until the app is sure to quit.
async fn answer() {
    // From [`REQUESTS`], which quitting empties at once, without waiting for this to be
    // polled.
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

/// The app has launched: the main window opens, unless the launch asked for none
/// (`--background`, or `at_login`) and the app may run without one. Once, at launch.
fn launched(at_login: bool) {
    let hidden = HIDDEN.get() || at_login;
    match at_launch(hidden, settings().keep_running, engine::usable()) {
        AtLaunch::Window => show(None),
        AtLaunch::NoWindow => {
            tracing::info!(at_login, "launched without a window; running on");
            resident();
        }
    }
}

/// The app runs on with no window: on macOS, with no Dock icon meanwhile.
fn resident() {
    drop(run_on_main_thread(toolkit::resident));
}

/// The main window in front, opened if there is none. `activation_token` is the asking
/// launch's (or the tray's), which lets the window take the focus on Wayland.
pub(super) fn show(activation_token: Option<String>) {
    let open = MAIN.with_borrow(Clone::clone);
    match open {
        Some(main) => main.focus(),
        None => {
            if let Some(main) = main_window() {
                MAIN.set(Some(main));
                MAIN_OPEN.store(true, Ordering::SeqCst);
                tracing::info!("main window opened");
            }
        }
    }
    // Once it is up: after this turn's commit.
    drop(run_on_main_thread(move || {
        toolkit::presented(APP_NAME, activation_token.as_deref());
    }));
}

/// Whether a window is open: the main window or a composer.
fn windows_open() -> bool {
    MAIN.with_borrow(Option::is_some) || !COMPOSERS.with_borrow(OpenComposers::is_empty)
}

/// The ids of the app's windows: the main window's, and a composer's by its draft.
const MAIN_WINDOW: &str = "main";

fn composer_window_id(draft: DraftId) -> String {
    format!("composer-{draft}")
}

fn main_window() -> Option<WindowRef> {
    // Its mailbox goes with it: what is asked from now on waits for the next.
    let closed = |change: &OpenChange| {
        if change.open {
            return;
        }
        tracing::info!("main window closed");
        MAIN.take();
        MAIN_OPEN.store(false, Ordering::SeqCst);
        lock(&super::ASKS).closed();
        window_removed();
    };
    open_window(
        window()
            .id(MAIN_WINDOW)
            .title(APP_NAME)
            .default_size(size(px(1280.0), px(800.0)))
            .on_open_change(closed)
            .content(|| {
                super::locals::provide();
                // GTK's Ctrl+W is nsh's, AppKit's Command-W the menu's.
                #[cfg(windows)]
                on_key("mod+w", |_| {
                    nsh_core::element::desktop::current_window().close()
                });
                content(MAIN_WINDOW, (parts().main_window)())
            }),
    )
    .inspect(|_| opened_for_test(MAIN_WINDOW, APP_NAME))
}

/// A window's content, under its id: what a test finds it by.
fn content(id: &str, view: AnyElement) -> AnyElement {
    nsh_core::element::view()
        .flex_1()
        .test_id(id)
        .child(view)
        .into_element()
}

/// The windows opened, by id and title, for a test to find.
#[cfg(test)]
pub(super) static OPENED: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

#[cfg_attr(not(test), allow(unused_variables))]
fn opened_for_test(id: &str, title: &str) {
    #[cfg(test)]
    lock(&OPENED).push((id.to_owned(), title.to_owned()));
}

/// Brings the draft's window forward, if it has one.
fn activate(draft: DraftId) -> bool {
    let window = COMPOSERS.with_borrow(|open| open.window(draft));
    window.inspect(|(window, ..)| window.focus()).is_some()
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

/// A composer window's view: on the opening's draft, asked to close through the
/// receiver (its close button, Ctrl+W, quitting).
pub type ComposerView = fn(Opening, mpsc::UnboundedReceiver<()>) -> AnyElement;

/// `from`'s draft was made or read (or couldn't be, `None`): opens a window on it, or
/// brings forward the one it has (a reply or forward made it, and it was opened from the
/// drafts before its window came up).
pub fn opened(from: ComposeFrom, opening: Option<(Opening, EditMark)>, view: ComposerView) {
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
    let (asks, close_requests) = mpsc::unbounded();
    // Made once, as it first opens.
    let start = RefCell::new(Some((opening, close_requests)));
    // The view decides: it saves first, and closes the window itself (`composer_closed`).
    let ask = asks.clone();
    let gone = move |change: &OpenChange| {
        if !change.open {
            COMPOSERS.with_borrow_mut(|open| open.remove(id));
            window_removed();
        }
    };
    let window_id = composer_window_id(id);
    opened_for_test(&window_id, &title);
    let content_id = window_id.clone();
    let window = open_window(
        window()
            .id(window_id)
            .title(title)
            .default_size(size(px(760.0), px(680.0)))
            .attributes(composer_attributes())
            .on_close_press({
                let ask = ask.clone();
                move |_| ask_to_close(&ask, id)
            })
            .on_open_change(gone)
            .content(move || {
                super::locals::provide();
                // As the close button: GTK's Ctrl+W is nsh's, AppKit's Command-W the
                // menu's.
                #[cfg(windows)]
                {
                    let ask = ask.clone();
                    on_key("mod+w", move |_| ask_to_close(&ask, id));
                }
                let view = match start.borrow_mut().take() {
                    Some((opening, close_requests)) => view(opening, close_requests),
                    None => nsh_core::element::view().into_element(),
                };
                content(&content_id, view)
            }),
    );
    if let Some(window) = window {
        COMPOSERS.with_borrow_mut(|open| open.insert(id, (window, asks, Rc::new(mark))));
    }
}

/// Asks the draft's composer to close its window, once it has saved: through `ask`, its
/// view's. One that is gone can't, and the window just goes.
fn ask_to_close(ask: &mpsc::UnboundedSender<()>, draft: DraftId) {
    if ask.unbounded_send(()).is_err() {
        composer_closed(draft);
    }
}

/// A composer window's: its smallest size, and closing it asks its view, which saves
/// first.
fn composer_attributes() -> WindowAttributes {
    let mut attributes = WindowAttributes::default();
    attributes.min_size = Some(Some(size(px(480.0), px(360.0))));
    attributes.close_on_press = Some(false);
    attributes
}

/// The draft's composer is done: its window goes, once what its view is doing now (it
/// asks from its own work) is over.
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

/// A window is gone. The last: the app quits, or with "Keep running after the window is
/// closed" on, runs on until the tray, a notification or another launch shows the window
/// again (on macOS, with no Dock icon meanwhile: opening it from Finder or Launchpad).
/// While quitting, the quit sees to it.
fn window_removed() {
    if windows_open() || QUITTING.get().is_some() {
        return;
    }
    match after_last_window(settings().keep_running, engine::usable(), false) {
        AfterLastWindow::Quit => {
            let reason = if engine::usable() {
                QuitReason::LastWindowClosed
            } else {
                QuitReason::EngineFailed
            };
            QUITTING.set(Some(reason));
            in_root(exit(reason));
        }
        AfterLastWindow::KeepRunning => {
            tracing::info!("no window open; running on");
            resident();
            // Once the windows have let go of what they held.
            in_root(async {
                timer(Duration::from_secs(2)).await;
                if !windows_open() && QUITTING.get().is_none() {
                    std::thread::spawn(catmail_frontend::system::memory::release_freed);
                }
            });
        }
    }
}

/// Quits once every composer has saved what it holds and closed. One that can't close
/// (an address to correct, a save that failed) stays open, and so does the app (a quit
/// the platform asked for is cancelled: on macOS, a logout too).
pub fn quit(reason: QuitReason) {
    if QUITTING.get().is_some() {
        return;
    }
    QUITTING.set(Some(reason));
    let closed = close_all();
    in_root(async move {
        if closed.await == Ok(true) {
            exit(reason).await;
        } else {
            tracing::info!(%reason, "quit called off: a composer stayed open");
            QUITTING.set(None);
            lock(&THEN).take();
            cancel_quit_request();
        }
    });
}

/// [`quit`]s, and once the engine has closed, `then`: unless the quit is called off, or
/// another signal cuts it short. Nothing if the app is quitting already.
pub fn quit_then(reason: QuitReason, then: fn()) {
    if QUITTING.get().is_none() {
        *lock(&THEN) = Some(then);
        quit(reason);
    }
}

/// SIGHUP, SIGINT or SIGTERM: quits as Ctrl+Q does, so that the composers save first and
/// the engine shuts down rather than being cut off. A second signal doesn't wait for the
/// composers.
pub(super) fn signalled(signal: &str) {
    if QUITTING.get().is_none() {
        tracing::info!(signal, "quitting on a signal");
        quit(QuitReason::Signal);
    } else {
        tracing::info!(signal, "quitting at once, on another signal");
        lock(&THEN).take();
        nsh_core::element::desktop::quit();
    }
}

/// The app is sure to quit, for `reason`: later launches are told so.
fn quitting(reason: QuitReason) {
    QUITTING.set(Some(reason));
    *lock(&QUIT_REASON) = Some(reason);
    stop_answering();
}

/// Later launches are told the app is quitting, and wait to be the app themselves, rather
/// than handing their request to one that won't answer it, or opening a window that
/// keeps it from quitting.
fn stop_answering() {
    if REQUESTS.with_borrow_mut(Option::take).is_some() {
        tracing::info!("no longer answering later launches");
    }
}

/// How long quitting waits for the engine to close: well over the millisecond it takes
/// (the logs), and short enough that a write stuck in it doesn't keep the process from
/// ending, nor the session ending from waiting for it.
const ENGINE_CLOSING: Duration = Duration::from_secs(2);

/// Quits now, for `reason`: the windows close, the engine shuts down, and nsh's run ends.
/// On Windows the process ends with it, so the engine is shut down first, whatever the
/// platform.
async fn exit(reason: QuitReason) {
    quitting(reason);
    tracing::info!(%reason, "quitting");
    if let Some(main) = MAIN.take() {
        main.close();
    }
    let _ = super::on_main(parts().stopped).await;
    stop_serving_agents();
    if let Some(client) = engine::take() {
        client.shut_down();
        let closed = select(Box::pin(client.closed()), Box::pin(timer(ENGINE_CLOSING))).await;
        if let Either::Right(_) = closed {
            // The process ends anyway: the database is left as a crash would leave it,
            // which it recovers from on opening.
            tracing::warn!(waited = ?ENGINE_CLOSING, "the engine didn't close in time, quitting without it");
        }
    }
    FINISHED.store(true, Ordering::SeqCst);
    // Nothing is left to save, and later launches are told the app is quitting.
    if let Some(then) = lock(&THEN).take() {
        then();
    }
    nsh_core::element::desktop::quit();
}

/// The app has stopped without [`exit`]: the platform ended it (a session ending), or a
/// second signal cut it short. The engine shuts down, and the process waits for it to
/// close, up to [`ENGINE_CLOSING`]. From the engine's thread as nsh stops the app, or the
/// main thread once its run is over; once.
fn finish() {
    if FINISHED.swap(true, Ordering::SeqCst) {
        return;
    }
    let reason = lock(&QUIT_REASON).unwrap_or(QuitReason::Platform);
    tracing::info!(%reason, "quitting");
    toolkit::invoke(|| (parts().stopped)());
    stop_serving_agents();
    if let Some(client) = engine::take() {
        client.shut_down();
        if !closes_within(client.closed(), ENGINE_CLOSING) {
            tracing::warn!(waited = ?ENGINE_CLOSING, "the engine didn't close in time, quitting without it");
        }
    }
    if let Some(then) = lock(&THEN).take() {
        then();
    }
}

/// Whether `closed` resolves within `limit`. It is waited for on a thread of its own, left
/// behind if it doesn't: the process is about to end.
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

/// What a test's app starts with: the engine open already, and no launch's requests.
#[cfg(test)]
pub(super) fn launch_for_test(parts: Parts) {
    *lock(&PARTS) = Some(parts);
    *lock(&LAUNCH) = Some(Launch {
        builder: None,
        requests: None,
        hidden: false,
    });
    *lock(&QUIT_REASON) = None;
    *lock(&THEN) = None;
    FINISHED.store(false, Ordering::SeqCst);
}

/// The app's root, for a test to run.
#[cfg(test)]
pub(super) fn root() -> Root {
    Root::of::<Catmail>()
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
