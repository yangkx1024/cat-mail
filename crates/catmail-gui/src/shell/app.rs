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
use catmail_frontend::system::resident::{AtLaunch, Quit, QuitReason, Step, at_launch};
use futures_channel::{mpsc, oneshot};
use futures_util::StreamExt as _;
use nsh_core::desktop::{QuitMode, WindowAttributes};
use nsh_core::element::desktop::{
    OpenChange, WindowRef, cancel_quit_request, on_app_quit, on_quit_request, on_reopen,
    open_window, set_quit_mode, window,
};
use nsh_core::element::{Owner, Tokens};
use nsh_core::prelude::*;

use super::{
    APP_ID, APP_NAME, FILE, Parts, appearance, load_settings, lock, settings, stop_serving_agents,
    theme_file, toolkit,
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

/// The engine is shutting down (or has, or was given up on), however the app ends.
static FINISHED: AtomicBool = AtomicBool::new(false);

/// A composer's window, how to ask its view to close it, and the mark that keeps others
/// (an agent) from changing its draft: dropped once the window is gone from
/// [`COMPOSERS`], however long the view holds on.
type ComposerWindow = (WindowRef, mpsc::UnboundedSender<()>, Rc<EditMark>);

thread_local! {
    /// The root's owner: the app's own work runs under it, not a window's that closes.
    static ROOT: Cell<Option<Owner>> = const { Cell::new(None) };
    /// The main window, while it is open ([`set_main`]).
    static MAIN: RefCell<Option<WindowRef>> = const { RefCell::new(None) };
    static COMPOSERS: RefCell<OpenComposers<ComposerWindow>> = RefCell::default();
    /// How far the app is in quitting.
    static QUIT: RefCell<Quit<fn()>> = RefCell::default();
    /// What later launches ask for, until the app is sure to quit ([`exit`]).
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
    toolkit::launching();
    let options = AppOptions {
        title: APP_NAME.to_owned(),
        app_id: APP_ID.to_owned(),
        appearance: appearance(&settings()),
        // Its windows' and its toasts': the executable has none of its own.
        #[cfg(windows)]
        icon: toolkit::icon(),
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
    // The app decides, once its last window is gone, and before quitting: the composers
    // save what they hold first.
    set_quit_mode(QuitMode::Explicit);
    // A logout waits for them too, and a composer that can't close calls it off: on macOS
    // and Windows, and on Linux where a session manager asks the apps first (the portal's
    // or GNOME's; longbridge/nsh#3669).
    nsh_core::element::desktop::set_quit_request_options(
        nsh_core::desktop::QuitRequestOptions::default().system(true),
    );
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
    // The notifications the user presses, nsh's: the one that launched the app first, kept
    // until now. On Linux they are GLib's, and their presses come as an action instead.
    spawn(async {
        loop {
            let id = next_notification_press().await;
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
        // The main thread's part first: on Windows it can be asked for things from then
        // on, and on macOS it knows whether the launch was the login's.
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
            // Opening takes the builder: what restores a backup, should it fail, is asked
            // for first.
            let restorer = builder.restorer();
            engine::opened_with(builder.open_async().await, Some(restorer));
            match engine::open() {
                Some(client) => {
                    // Started again to put a backup in place, from a window: one says
                    // so, however the first launch was (at login, with none).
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

/// Gives every window the settings' theme and appearance.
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
pub(crate) fn in_root(future: impl Future<Output = ()> + 'static) {
    under_root(|| drop(spawn(future)));
}

/// Runs `f` under the app's root: what it makes (tasks, signals, effects) lasts until the
/// app quits.
fn under_root(f: impl FnOnce()) {
    match ROOT.get() {
        Some(root) => root.run(f),
        None => f(),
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
/// (`hidden`, or `at_login`) and the app may run without one. Once, at launch.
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
        None => match main_window() {
            Some(main) => {
                set_main(Some(main));
                tracing::info!("main window opened");
            }
            // nsh opens none off the desktops or without the capability: neither changes,
            // so nothing would ever bring a window back.
            None => {
                tracing::error!("the main window couldn't be opened");
                if !windows_open() {
                    step(Quit::no_window);
                }
                return;
            }
        },
    }
    // Once it is up: after this turn's commit.
    drop(run_on_main_thread(move || {
        toolkit::presented(activation_token.as_deref());
    }));
}

/// Whether the main window is open, for the main thread too (`main_window_open`).
static MAIN_OPEN: AtomicBool = AtomicBool::new(false);

fn set_main(main: Option<WindowRef>) {
    MAIN_OPEN.store(main.is_some(), Ordering::SeqCst);
    MAIN.set(main);
}

/// Whether the main window is open (shown or not), whose sidebar shows what the app has
/// to say. From any thread.
#[cfg(any(target_os = "linux", windows))]
pub fn main_window_open() -> bool {
    MAIN_OPEN.load(Ordering::SeqCst)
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
        set_main(None);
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
                content(
                    MAIN_WINDOW,
                    || nsh_core::element::desktop::current_window().close(),
                    |w| (parts().main_window)(w),
                )
            }),
    )
    .inspect(|_| opened_for_test(MAIN_WINDOW, APP_NAME))
}

/// A window's content: `view`, given the window's own state ([`super::Window`]), under the
/// window's id (what a test finds it by). Ctrl+W `close`s it on Windows; GTK's is nsh's,
/// AppKit's Command-W the menu's.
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
pub type ComposerView = fn(super::Window, Opening, mpsc::UnboundedReceiver<()>) -> AnyElement;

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
    let title = crate::shell::i18n::text_now(&window_title(&opening.draft.content.subject));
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
                // As the close button.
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

/// A composer stays open, to be dealt with: quitting, which waits for every composer to
/// close, doesn't.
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
fn window_removed() {
    if !windows_open() {
        let keep_running = settings().keep_running;
        step(|quit| quit.last_window_gone(keep_running, engine::usable()));
    }
}

/// Quits once every composer has saved what it holds and closed. One that can't close
/// (an address to correct, a save that failed) stays open, and so does the app (a quit
/// the platform asked for is cancelled: on macOS, a logout too).
pub fn quit(reason: QuitReason) {
    step(|quit| quit.ask(reason));
}

/// [`quit`]s, and once the engine has closed, `then`: unless the quit is called off or
/// cut short. Nothing if the app is quitting already.
pub fn quit_then(reason: QuitReason, then: fn()) {
    step(|quit| quit.ask_then(reason, Some(then)));
}

/// [`quit`]s, and starts the app again once this process has ended: for it to open the
/// data directory with the backup just staged in its place. Called off like any quit if a
/// composer stays open; the backup then takes its place whenever the app next starts.
pub fn restart_restored() {
    quit_then(QuitReason::Restore, start_in_flatpak);
}

/// Whether the app runs in its Flatpak, whose sandbox ends with this process, and what
/// it started with it: only the portal starts the app again there.
fn in_flatpak() -> bool {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    return catmail_frontend::in_flatpak();
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    false
}

/// In the Flatpak, has the portal start the app again: as for an update, it waits for
/// this process to let go of the data directory. Elsewhere nsh starts it ([`end`]).
fn start_in_flatpak() {
    if in_flatpak()
        && let Err(e) = catmail_frontend::system::update::restart()
    {
        tracing::error!(error = %e, "couldn't start the app again; quitting without it");
    }
}

/// Ends nsh's run, for `reason`: to start the program again, with the arguments it was
/// started with, if that is what the quit is for.
fn end(reason: QuitReason) {
    let restart = reason == QuitReason::Restore && !in_flatpak();
    // The headless platform of the tests knows of quitting alone.
    #[cfg(test)]
    RESTARTED.store(restart, Ordering::SeqCst);
    #[cfg(not(test))]
    if restart {
        nsh_core::element::desktop::restart();
        return;
    }
    nsh_core::element::desktop::quit();
}

/// Whether the app's last quit was to start again ([`restart_restored`]).
#[cfg(test)]
pub static RESTARTED: AtomicBool = AtomicBool::new(false);

/// SIGHUP, SIGINT or SIGTERM: quits as Ctrl+Q does; a second doesn't wait for the
/// composers.
pub(super) fn signalled(signal: &str) {
    tracing::info!(signal, "quitting on a signal");
    step(Quit::signal);
}

/// Why the app is quitting, if it is.
fn quitting() -> Option<QuitReason> {
    QUIT.with_borrow(Quit::reason)
}

/// Does what quitting says next, as `next` has it ([`Quit`]).
fn step(next: impl FnOnce(&mut Quit<fn()>) -> Step<fn()>) {
    take(QUIT.with_borrow_mut(next));
}

/// Takes the `step` quitting says: out of [`QUIT`]'s borrow, which what it does reads.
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
            // Once the windows have let go of what they held.
            in_root(async {
                timer(Duration::from_secs(2)).await;
                if !windows_open() && quitting().is_none() {
                    std::thread::spawn(catmail_frontend::system::memory::release_freed);
                }
            });
        }
    }
}

/// How long quitting waits for the engine to close: well over the millisecond it takes
/// (the logs), and short enough that a write stuck in it doesn't keep the process from
/// ending, nor the session ending from waiting for it.
const ENGINE_CLOSING: Duration = Duration::from_secs(2);

/// Quits now, for `reason`: the windows close, the engine shuts down, and nsh's run ends.
/// On Windows the process ends with it, so the engine is shut down first, whatever the
/// platform.
async fn exit(reason: QuitReason, then: Option<fn()>) {
    // Later launches wait to be the app themselves, rather than handing their request to
    // one that won't answer it, or opening a window that keeps it from quitting.
    if REQUESTS.with_borrow_mut(Option::take).is_some() {
        tracing::info!("no longer answering later launches");
    }
    if let Some(main) = MAIN.take() {
        main.close();
    }
    // Off this thread: the windows' last turns don't wait for the MCP server's requests
    // nor for the engine.
    let _ = super::tasks::off_thread(move || shut_down(reason, then)).await;
    end(reason);
}

/// The app has stopped without [`exit`]: the platform ended it (a session ending), or a
/// second signal cut it short. From the engine's thread as nsh stops the app, or the main
/// thread once its run is over (whose quit state is empty: the platform's).
fn finish() {
    shut_down(quitting().unwrap_or(QuitReason::Platform), None);
}

/// The engine shuts down, and is waited for up to [`ENGINE_CLOSING`]; then `then`, what
/// the quit was for ([`quit_then`]). Once, however the app ends.
fn shut_down(reason: QuitReason, then: Option<fn()>) {
    if FINISHED.swap(true, Ordering::SeqCst) {
        return;
    }
    tracing::info!(%reason, "quitting");
    stop_serving_agents();
    if let Some(client) = engine::take() {
        client.shut_down();
        if !closes_within(client.closed(), ENGINE_CLOSING) {
            // The process ends anyway: the database is left as a crash would leave it,
            // which it recovers from on opening.
            tracing::warn!(waited = ?ENGINE_CLOSING, "the engine didn't close in time, quitting without it");
        }
    }
    if let Some(then) = then {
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
    FINISHED.store(false, Ordering::SeqCst);
    MAIN_OPEN.store(false, Ordering::SeqCst);
    RESTARTED.store(false, Ordering::SeqCst);
}

/// The app's root, with its translations: for `run`, or a test to run.
pub(super) fn root() -> Root {
    Root::of::<Catmail>().translations(crate::shell::i18n::translations())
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
