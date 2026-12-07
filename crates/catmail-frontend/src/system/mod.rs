//! OS integration models around application windows:
//!
//! - [`instance`]: single-instance locking and request handoff per data directory
//! - [`resident`]: background residency and quit coordination
//! - [`tray`]: tray icon rendering and menu commands
//! - `app_icon`: Windows `.ico` file generation
//! - [`autostart`]: launch-at-login integration
//! - [`memory`]: returning freed heap memory to the OS when windows close
//! - [`update`]: in-app update monitoring and restarts

/// Light variant of the application icon (`assets/app-icon/`, 512 × 512), used by all
/// platforms and package icon generators.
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
