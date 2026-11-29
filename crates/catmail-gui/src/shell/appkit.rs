//! The shell's main thread on AppKit (macOS): the main dispatch queue for the main
//! thread's work (its futures with `async-task`), which nsh's `run_app` drains in
//! `NSApplication`'s loop, and what AppKit has and nsh's AppKit backend hasn't: whether
//! the launch was the login's, the press that takes the focus off a text field, Sparkle's
//! updates, and the Dock icon going while the app runs without a window.
//!
//! ⚠️ Not bundled (`cargo run`): the menu bar names the app after its executable, the Dock
//! shows no icon of its own, and there are no notifications (the system's need a bundle).

// AppKit is Objective-C: its classes are defined and its messages sent with `unsafe`.
#![allow(unsafe_code)]

pub(crate) mod notifications;
mod updater;

use std::cell::RefCell;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchTime};
use nsh_core::desktop::MenuRole;
use nsh_core::element::desktop::{MenuItem, set_application_menu};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{ClassType as _, MainThreadMarker, Message as _};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDidFinishLaunchingNotification,
    NSEvent, NSEventMask, NSText, NSTextField, NSView, NSVisualEffectView,
};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSObjectProtocol};

use super::APP_NAME;

fn main_thread() -> MainThreadMarker {
    MainThreadMarker::new().expect("the shell's main thread is AppKit's")
}

/// Whether the launch was the login's, once the app has finished launching.
static AT_LOGIN: AtomicBool = AtomicBool::new(false);

/// Whether Sparkle's updater runs: the app menu has "Check for Updates…".
static UPDATES: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// Kept for as long as the process runs: the presses' monitor.
    static MONITOR: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
    /// Kept for as long as the process runs: the observer of the launch's end.
    static LAUNCH_END: RefCell<Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>> =
        const { RefCell::new(None) };
}

/// Before nsh's `run_app`, on the main thread: Sparkle starts, before the menu that
/// checks for updates; Ctrl+C and the like quit; and the app hears presses and the
/// launch's end.
pub fn launching() {
    let mtm = main_thread();
    UPDATES.store(updater::start(mtm).is_some(), Ordering::SeqCst);
    super::quit_on_ctrlc("SIGINT, SIGTERM or SIGHUP");
    MONITOR.set(blur_on_press_outside());
    LAUNCH_END.set(Some(hear_launch_end()));
}

/// While the launch's Apple Event is the current one, which says whether it was the
/// login's: as AppKit tells its delegate, nsh's, that it has finished launching.
fn hear_launch_end() -> Retained<ProtocolObject<dyn NSObjectProtocol>> {
    let block = RcBlock::new(|_: NonNull<NSNotification>| {
        AT_LOGIN.store(
            catmail_frontend::system::autostart::launched_at_login(),
            Ordering::SeqCst,
        );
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

pub fn launched_at_login() -> bool {
    AT_LOGIN.load(Ordering::SeqCst)
}

/// The menu bar: the app menu (About, Check for Updates… when there is an updater, Hide,
/// Quit), Edit (the text commands fields answer) and Window (minimize, zoom, full
/// screen, close). From the app's root.
pub fn menu_bar() {
    let mut app_menu = vec![MenuItem::role(MenuRole::About)];
    if UPDATES.load(Ordering::SeqCst) {
        app_menu.push(MenuItem::new("Check for Updates…").on_select(|| invoke(updater::show)));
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
            "Edit",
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
            "Window",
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

/// Runs `f` on the main thread once `delay` is over.
pub fn after(delay: Duration, f: impl FnOnce() + Send + 'static) {
    let when = DispatchTime::try_from(delay).unwrap_or(DispatchTime::FOREVER);
    let _ = DispatchQueue::main().after(when, f);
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

/// The app's root view in a window nsh opened, which handles the keys while no field has
/// the focus: in the window's content view, the container nsh puts it in, the first
/// subview that isn't a backdrop (a material nsh puts under the root, first; later ones
/// are development overlays).
fn root_of(content: &NSView) -> Option<Retained<NSView>> {
    content
        .subviews()
        .iter()
        .find(|view| !view.isKindOfClass(NSVisualEffectView::class()))
}

/// A press outside the text field that has the focus takes the focus off it, as in a
/// browser and as on Linux (`gtk.rs`): nsh leaves it in the field, as desktops do, and
/// the keys that act on messages (E, X, L) wouldn't reach the view. The view's root
/// takes it, as when nsh blurs a field. Watches the app's presses for as long as the
/// monitor returned is kept.
fn blur_on_press_outside() -> Option<Retained<AnyObject>> {
    let handler = RcBlock::new(|event: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit passes the event it is about to send.
        blur_outside(unsafe { event.as_ref() });
        event.as_ptr()
    });
    let mask = NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown;
    // SAFETY: the handler returns the event it was given, which AppKit then sends on.
    unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &handler) }
}

fn blur_outside(event: &NSEvent) {
    let mtm = main_thread();
    let Some(window) = event.window(mtm) else {
        return;
    };
    let Some(focus) = window.firstResponder() else {
        return;
    };
    let Some(focus) = focus.downcast_ref::<NSText>() else {
        return;
    };
    let Some(content) = window.contentView() else {
        return;
    };
    // A single-line field edits in the window's field editor, inside the field; a text
    // view in its scroll view: either is the field pressed.
    let field = field_of(focus);
    let at = event.locationInWindow();
    // SAFETY: the window retains its views while this runs: nothing changes them.
    let at = match unsafe { content.superview() } {
        Some(frame) => frame.convertPoint_fromView(at, None),
        None => at,
    };
    let on_it = content
        .hitTest(at)
        .is_some_and(|hit| hit.isDescendantOf(&field));
    if !on_it && let Some(root) = root_of(&content) {
        // The window takes it first: nsh's root refuses it while a field edits.
        window.makeFirstResponder(None);
        window.makeFirstResponder(Some(&root));
    }
}

/// The field `editor` edits: the text field around the field editor, the scroll view
/// around a text view.
fn field_of(editor: &NSView) -> Retained<NSView> {
    // SAFETY: the window retains its views while this runs: nothing changes them.
    let superview = |view: &NSView| unsafe { view.superview() };
    let mut view = superview(editor);
    while let Some(ancestor) = view {
        if ancestor.isKindOfClass(NSTextField::class()) {
            return ancestor;
        }
        view = superview(&ancestor);
    }
    editor
        .enclosingScrollView()
        .map(Retained::into_super)
        .unwrap_or_else(|| editor.retain())
}
