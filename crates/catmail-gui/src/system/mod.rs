//! The parts of the app outside its windows, there with or without one, which follow the
//! engine from its opening: the tray icon and the notifications of new mail (in the app's
//! root), and the system saying the computer woke; and from launch, the updates of the
//! Flatpak and the Windows app. `main.rs` hands them to the shell
//! ([`crate::shell::Parts`]).

pub(crate) mod new_mail;
pub(crate) mod tray;
pub(crate) mod update;
pub(crate) mod wake;

/// The user pressed the notification called `id`, one the toolkit doesn't take: the
/// update's shows the main window (on Windows; on Linux its press is a GLib action of its
/// own), new mail's show it on their message. In the app's root, or on the main thread.
pub(crate) fn notification_pressed(id: &str) {
    #[cfg(windows)]
    if update::pressed(id) {
        return;
    }
    new_mail::pressed(id);
}
