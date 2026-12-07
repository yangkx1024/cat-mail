//! AppKit (macOS) main-thread platform integration.
//!
//! - Polls main-thread futures via `async-task` on the main dispatch queue drained by
//!   nsh's `run_app` (`NSApplication`).
//! - Implements macOS features missing from nsh's AppKit backend: login-launch detection,
//!   Sparkle auto-updates, and hiding the Dock icon while resident without windows.
//!
//! ⚠️ Unbundled `cargo run` builds show the binary name in the menu bar, lack a custom Dock
//! icon, and cannot deliver system notifications (which require an app bundle).

// AppKit bindings require `unsafe` for Objective-C class registration and `msg_send!`.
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

/// True if launch should stay headless (launched at login or relaunched by Sparkle while
/// windowless). Set when `NSApplicationDidFinishLaunchingNotification` fires.
static AT_LOGIN: AtomicBool = AtomicBool::new(false);

/// Whether Sparkle started successfully so the app menu includes "Check for Updates…".
static UPDATES: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// Retained observer token for launch-completion notification, kept for process life.
    static LAUNCH_END: RefCell<Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>> =
        const { RefCell::new(None) };
}

/// Initializes Sparkle, signal handlers, and the launch-completion observer on the main
/// thread before nsh's `run_app` runs.
pub fn launching() {
    let mtm = main_thread();
    UPDATES.store(updater::start(mtm).is_some(), Ordering::SeqCst);
    super::quit_on_ctrlc("SIGINT, SIGTERM or SIGHUP");
    LAUNCH_END.set(Some(hear_launch_end()));
}

/// Observes `NSApplicationDidFinishLaunchingNotification` while the launch Apple Event is
/// still current so we can distinguish a login launch from a Sparkle update relaunch.
/// Sparkle relaunches without an Apple Event, which would otherwise look like a login
/// launch when the login item is enabled.
fn hear_launch_end() -> Retained<ProtocolObject<dyn NSObjectProtocol>> {
    let block = RcBlock::new(|_: NonNull<NSNotification>| {
        let no_window = match updater::relaunched() {
            Some(window) => !window,
            None => catmail_frontend::system::autostart::launched_at_login(),
        };
        AT_LOGIN.store(no_window, Ordering::SeqCst);
    });
    // SAFETY: Standard AppKit notification name with no object filter; the block only
    // reads the current Apple Event and updates an atomic flag. Passing `queue: None`
    // delivers the notification synchronously on the main thread during launch.
    unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSApplicationDidFinishLaunchingNotification),
            None,
            None,
            &block,
        )
    }
}

/// Called once nsh's `run_app` starts; no extra setup needed on AppKit.
pub fn started() {}

/// Claims update-reminder notification clicks by `id` (`updater::pressed`). Callable from
/// any thread.
pub fn notification_pressed(id: &str) -> bool {
    updater::pressed(id)
}

pub fn launched_at_login() -> bool {
    AT_LOGIN.load(Ordering::SeqCst)
}

/// Builds the macOS menu bar (Application, Edit, and Window menus) from the app root.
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

/// Spawns `future` on the main dispatch queue, which AppKit's event loop drains.
pub fn spawn(future: impl Future<Output = ()> + 'static) {
    let (runnable, task) = async_task::spawn_local(future, |runnable: async_task::Runnable| {
        DispatchQueue::main().exec_async(|| {
            runnable.run();
        });
    });
    task.detach();
    runnable.schedule();
}

/// Schedules `f` to run asynchronously on the main dispatch queue from any thread.
pub fn invoke(f: impl FnOnce() + Send + 'static) {
    DispatchQueue::main().exec_async(f);
}

/// Switches to `Accessory` activation policy when no window is open (hiding the Dock icon
/// and app-switcher entry while keeping the status bar item). Reopening from Finder,
/// Launchpad, or a pinned Dock icon still triggers nsh's reopen handler.
pub fn resident() {
    NSApplication::sharedApplication(main_thread())
        .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
}

/// Activates the app in front and restores `Regular` activation policy if returning from
/// background residency ([`resident`]). Ignores `activation_token` (used only on Wayland).
pub fn presented(_activation_token: Option<&str>) {
    let app = NSApplication::sharedApplication(main_thread());
    let came_back = app.activationPolicy() != NSApplicationActivationPolicy::Regular;
    if came_back {
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    }
    // `activate` requires macOS 14+.
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    // Surface any pending update prompt once the restored window is visible.
    if came_back {
        updater::came_back();
    }
}
