//! The app on the system, around its windows: one app per data directory ([`instance`]),
//! whether it opens a window and what it does once the last one is gone ([`resident`]),
//! the tray icon ([`tray`]), the system's notifications on Windows (`notifications`),
//! opening at login ([`autostart`]), giving the memory the windows used back ([`memory`]),
//! and updating the Flatpak ([`update`]).

pub mod autostart;
pub mod instance;
pub mod memory;
#[cfg(windows)]
#[allow(unsafe_code, reason = "COM's class for the clicks")]
pub mod notifications;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
mod portal_bus;
#[cfg(windows)]
#[allow(unsafe_code, reason = "the registry's calls")]
mod registry;
pub mod resident;
#[cfg(all(test, any(target_os = "linux", target_os = "freebsd")))]
mod test_bus;
pub mod tray;
pub mod update;
