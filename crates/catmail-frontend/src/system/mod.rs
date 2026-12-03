//! The app on the system, around its windows: one app per data directory ([`instance`]),
//! whether it opens a window and what it does once the last one is gone ([`resident`]),
//! the tray icon ([`tray`]), the app's icon as a file on Windows (`app_icon`),
//! opening at login ([`autostart`]), giving the memory the windows used back ([`memory`]),
//! and updating the Flatpak ([`update`]).

/// The app's icon, in its light version (`assets/app-icon/`, 512 × 512): the one every
/// system shows for the app (its packages draw theirs from it).
pub const APP_ICON: &str = include_str!("../../assets/app-icon/catmail-light.svg");

#[cfg(windows)]
pub mod app_icon;
pub mod autostart;
pub mod instance;
pub mod memory;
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
