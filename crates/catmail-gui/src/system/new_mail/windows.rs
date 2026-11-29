//! No notifications on Windows yet: nsh's toasts go through a view's root, and the app
//! needs its own, as on macOS.

use catmail_frontend::new_mail::Notice;

/// Whether there are notifications: not yet.
pub fn listen() -> bool {
    false
}

pub fn show(_notice: &Notice) {}
