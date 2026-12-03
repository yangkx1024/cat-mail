//! The shell's main thread on AppKit (macOS): the main dispatch queue for the main
//! thread's work (its futures with `async-task`), which nsh's `run_app` drains in
//! `NSApplication`'s loop, and what AppKit has and nsh's AppKit backend hasn't: whether
//! the launch was the login's, Sparkle's updates, and the Dock icon going while the app
//! runs without a window.
//!
//! ⚠️ Not bundled (`cargo run`): the menu bar names the app after its executable, the Dock
//! shows no icon of its own, and there are no notifications (the system's need a bundle).

// AppKit is Objective-C: its classes are defined and its messages sent with `unsafe`.
#![allow(unsafe_code)]

mod updater;

use std::cell::RefCell;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use nsh_core::desktop::MenuRole;
use nsh_core::element::desktop::{MenuItem, set_application_menu};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDidFinishLaunchingNotification,
};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSObjectProtocol};

use super::APP_NAME;

fn main_thread() -> MainThreadMarker {
    MainThreadMarker::new().expect("the shell's main thread is AppKit's")
}

/// Whether the launch asks for no window, once the app has finished launching: the
/// login's, or Sparkle's relaunch of the app running on without one.
static AT_LOGIN: AtomicBool = AtomicBool::new(false);

/// Whether Sparkle's updater runs: the app menu has "Check for Updates…".
static UPDATES: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// Kept for as long as the process runs: the observer of the launch's end.
    static LAUNCH_END: RefCell<Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>> =
        const { RefCell::new(None) };
}

/// Before nsh's `run_app`, on the main thread: Sparkle starts, before the menu that
/// checks for updates; Ctrl+C and the like quit; and the app hears the launch's end.
pub fn launching() {
    let mtm = main_thread();
    UPDATES.store(updater::start(mtm).is_some(), Ordering::SeqCst);
    super::quit_on_ctrlc("SIGINT, SIGTERM or SIGHUP");
    LAUNCH_END.set(Some(hear_launch_end()));
}

/// While the launch's Apple Event is the current one, which says whether it was the
/// login's: as AppKit tells its delegate, nsh's, that it has finished launching. Sparkle's
/// relaunch into an update opens as the app was, with a window or without: nobody opens
/// it, which would be taken for the login's launch while the login item is on.
fn hear_launch_end() -> Retained<ProtocolObject<dyn NSObjectProtocol>> {
    let block = RcBlock::new(|_: NonNull<NSNotification>| {
        let no_window = match updater::relaunched() {
            Some(window) => !window,
            None => catmail_frontend::system::autostart::launched_at_login(),
        };
        AT_LOGIN.store(no_window, Ordering::SeqCst);
    });
    // SAFETY: the name is AppKit's constant, there is no object to match, and the block
    // only reads the current Apple Event and stores a flag. No queue: AppKit posts it on
    // the main thread, while the launch's event is the current one.
    unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSApplicationDidFinishLaunchingNotification),
            None,
            None,
            &block,
        )
    }
}

/// nsh's `run_app` runs: nothing more.
pub fn started() {}

/// Whether the toolkit takes a press of the notification called `id`: the update's
/// reminder ([`updater::pressed`]). From any thread.
pub fn notification_pressed(id: &str) -> bool {
    updater::pressed(id)
}

pub fn launched_at_login() -> bool {
    AT_LOGIN.load(Ordering::SeqCst)
}

/// The menu bar: the app menu (About, Check for Updates… when there is an updater, Hide,
/// Quit), Edit (the text commands fields answer) and Window (minimize, zoom, full
/// screen, close). From the app's root.
pub fn menu_bar() {
    use crate::shell::i18n;
    let mut app_menu = vec![MenuItem::role(MenuRole::About)];
    if UPDATES.load(Ordering::SeqCst) {
        app_menu.push(
            MenuItem::new(i18n::t("menu.check_for_updates")).on_select(|| invoke(updater::show)),
        );
    }
    app_menu.extend([
        MenuItem::separator(),
        MenuItem::role(MenuRole::Hide),
        MenuItem::role(MenuRole::HideOthers),
        MenuItem::separator(),
        MenuItem::role(MenuRole::Quit),
    ]);
    set_application_menu(vec![
        MenuItem::submenu(APP_NAME, app_menu),
        MenuItem::submenu(
            i18n::t("menu.edit"),
            [
                MenuItem::role(MenuRole::Undo),
                MenuItem::role(MenuRole::Redo),
                MenuItem::separator(),
                MenuItem::role(MenuRole::Cut),
                MenuItem::role(MenuRole::Copy),
                MenuItem::role(MenuRole::Paste),
                MenuItem::role(MenuRole::SelectAll),
            ],
        ),
        MenuItem::submenu(
            i18n::t("menu.window"),
            [
                MenuItem::role(MenuRole::Minimize),
                MenuItem::role(MenuRole::Zoom),
                MenuItem::role(MenuRole::ToggleFullScreen),
                MenuItem::separator(),
                MenuItem::role(MenuRole::Close),
            ],
        ),
    ]);
}

/// Runs `future` on the main thread's loop: each wake queues a poll on the main dispatch
/// queue, which AppKit's loop drains.
pub fn spawn(future: impl Future<Output = ()> + 'static) {
    let (runnable, task) = async_task::spawn_local(future, |runnable: async_task::Runnable| {
        DispatchQueue::main().exec_async(|| {
            runnable.run();
        });
    });
    task.detach();
    runnable.schedule();
}

/// Runs `f` on the main thread, from any.
pub fn invoke(f: impl FnOnce() + Send + 'static) {
    DispatchQueue::main().exec_async(f);
}

/// The app runs on with no window: an accessory app, which only the status item shows (no
/// Dock icon, not in the app switcher), until [`presented`] makes it regular again.
/// Opening it again (Finder, Launchpad, a Dock icon kept there) still reaches nsh's
/// `reopen`.
pub fn resident() {
    NSApplication::sharedApplication(main_thread())
        .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
}

/// A window was shown: the app comes in front with it, a regular app again if it was
/// running without a window ([`resident`]): the status item's menu leaves it behind the
/// others, and so does becoming regular. Activation tokens are Wayland's.
pub fn presented(_activation_token: Option<&str>) {
    let app = NSApplication::sharedApplication(main_thread());
    let came_back = app.activationPolicy() != NSApplicationActivationPolicy::Regular;
    if came_back {
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    }
    // `activate` is macOS 14's.
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    // Over the window: an update the app reminded of while it had none.
    if came_back {
        updater::came_back();
    }
}
