//! The parts of the app outside its windows, there with or without one, which follow the
//! engine from its opening: the tray icon (in the app's root), the notifications of new
//! mail, and the system saying the computer woke; and from launch, the Flatpak's updates.
//! `main.rs` hands them to the shell ([`crate::shell::Parts`]).

pub(crate) mod new_mail;
#[cfg(windows)]
mod svg;
pub(crate) mod tray;
pub(crate) mod update;
pub(crate) mod wake;
