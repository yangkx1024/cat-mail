//! Gentle update reminders for background residency (`SPUStandardUserDriverDelegate`).
//!
//! When no window is open (`Accessory` policy), Sparkle would present scheduled updates
//! immediately behind other apps or in front right after login. Instead, this delegate
//! suppresses Sparkle's dialog and posts a silent notification; clicking the notification or
//! opening a window shows the update dialog. If notification permission is denied, the
//! update falls back to Sparkle's dialog immediately.

use std::cell::Cell;

use nsh_core::notifications::Notification;
use nsh_core::prelude::{close_notification, show_notification, spawn};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObjectProtocol};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use objc2_foundation::NSObject;

use crate::shell;

/// Notification ID used for update reminders ([`super::pressed`]).
pub(super) const REMINDER: &str = "update";

thread_local! {
    /// True while a silent update reminder notification is waiting for user attention.
    static WAITING: Cell<bool> = const { Cell::new(false) };
}

define_class!(
    /// Sparkle `SPUStandardUserDriverDelegate` implementation for gentle update reminders.
    /// Sparkle probes methods with `respondsToSelector:`, so no protocol declaration is needed.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "CatmailUpdateReminders"]
    pub struct Reminders;

    unsafe impl NSObjectProtocol for Reminders {}

    impl Reminders {
        #[unsafe(method(supportsGentleScheduledUpdateReminders))]
        fn supports_gentle_reminders(&self) -> Bool {
            Bool::YES
        }

        /// Lets Sparkle present updates directly whenever a window is open (`Regular` policy).
        #[unsafe(method(standardUserDriverShouldHandleShowingScheduledUpdate:andInImmediateFocus:))]
        fn sparkle_shows(&self, _update: &AnyObject, _immediate_focus: Bool) -> Bool {
            let app = NSApplication::sharedApplication(self.mtm());
            Bool::new(app.activationPolicy() != NSApplicationActivationPolicy::Accessory)
        }

        #[unsafe(method(standardUserDriverWillHandleShowingUpdate:forUpdate:state:))]
        fn will_show(&self, sparkle_shows: Bool, update: &AnyObject, _state: &AnyObject) {
            if !sparkle_shows.as_bool() {
                remind(update);
            }
        }

        /// Clears the reminder once the user views or acts on the update.
        #[unsafe(method(standardUserDriverDidReceiveUserAttentionForUpdate:))]
        fn attended(&self, _update: &AnyObject) {
            withdraw();
        }

        /// Clears the reminder when the update session finishes, skips, or errors.
        #[unsafe(method(standardUserDriverWillFinishUpdateSession))]
        fn finishing(&self) {
            withdraw();
        }
    }
);

impl Reminders {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        // SAFETY: `NSObject`'s `init` called on an allocated subclass with no ivars.
        unsafe { msg_send![Self::alloc(mtm), init] }
    }
}

/// Presents a pending update dialog when the app reopens a window.
pub fn came_back() {
    if WAITING.get() {
        super::show();
    }
}

/// Posts a silent notification for `update` (`SUAppcastItem`) from the app root, or falls
/// back to Sparkle's dialog if notification permission is unavailable.
fn remind(update: &AnyObject) {
    let version = super::version(update).to_string();
    tracing::info!(%version, "reminding of the update");
    WAITING.set(true);
    shell::in_app(move || {
        let title = crate::shell::i18n::t_now("update.available_title");
        let body = crate::shell::i18n::tf_now("update.sparkle_body", &[("version", &version)]);
        let reminder = Notification::new(REMINDER, title, body).silent(true);
        let shown = show_notification(reminder);
        drop(spawn(async {
            if !shown.await {
                tracing::info!("no reminder of the update; showing it");
                super::super::invoke(super::show);
            }
        }));
    });
}

/// Dismisses the pending update reminder notification if active.
fn withdraw() {
    if WAITING.replace(false) {
        shell::in_app(|| close_notification(REMINDER));
    }
}
