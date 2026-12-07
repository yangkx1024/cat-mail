//! System integrations outside application windows (passed to the shell via
//! [`crate::shell::Parts`]).
//!
//! - Tray icon and new-mail notifications run in the app root once the engine opens.
//! - Sleep/wake listeners subscribe once the engine opens.
//! - Flatpak and Windows auto-updaters start at launch.

pub(crate) mod new_mail;
pub(crate) mod tray;
pub(crate) mod update;
pub(crate) mod wake;

/// Dispatches a notification activation by `id` (update reminder on Windows, or new-mail
/// alert), running in the app root or on the main thread. (Linux update clicks use a
/// dedicated GLib action instead.)
pub(crate) fn notification_pressed(id: &str) {
    #[cfg(windows)]
    if update::pressed(id) {
        return;
    }
    new_mail::pressed(id);
}
