//! Launch-at-login ("Open at login") integration and startup detection.
//!
//! Each platform stores and manages the login item in its native system location:
//! - macOS: `SMAppService.mainApp` login item (macOS 13+).
//! - Linux: XDG autostart desktop entry, or the Background portal inside Flatpak.
//! - Windows: `Run` registry value under `HKCU`.
//!
//! Because users can disable launch at login in system settings, state is queried from the
//! system instead of the settings file. Flatpak stores the last portal result in the app's
//! configuration folder because the sandbox cannot read the host autostart directory. See
//! `docs/architecture/background.md`.

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use thiserror::Error;

#[cfg(target_os = "macos")]
#[allow(
    unsafe_code,
    reason = "ServiceManagement and Foundation are Objective-C"
)]
#[path = "macos.rs"]
mod platform;

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[path = "linux.rs"]
mod platform;

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[path = "portal.rs"]
mod portal;

#[cfg(windows)]
#[path = "windows.rs"]
mod platform;

#[cfg(not(any(
    target_os = "macos",
    target_os = "linux",
    target_os = "freebsd",
    windows
)))]
mod platform {
    use std::path::Path;

    use super::{Error, State};

    pub fn available(_config: Option<&Path>) -> bool {
        false
    }

    pub fn state(_config: Option<&Path>) -> State {
        State::Off
    }

    pub fn set(_config: Option<&Path>, _on: bool) -> (State, Result<(), Error>) {
        let why = Error("Opening at login isn't available here.".into());
        (State::Off, Err(why))
    }

    pub fn launched_at_login() -> bool {
        false
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    On,
    Off,
    /// The user disabled the login item in system settings (Settings or Task Manager on Windows);
    /// it resumes at login once re-enabled there.
    NeedsApproval,
}

/// Error message returned by the operating system when changing the login item fails.
#[derive(Debug, Error)]
#[error("{0}")]
pub struct Error(String);

// Callers pass `config`, the application configuration directory; only the Flatpak portal
// backend uses it to persist its last response.

/// Reports whether launch at login is supported on this platform: macOS 13+ app bundles,
/// Linux with a configuration directory under Flatpak, and Windows.
pub fn available(config: Option<&Path>) -> bool {
    platform::available(config)
}

/// Returns the current launch-at-login state, or `Off` when unsupported. Waits for any
/// in-flight update to finish.
pub fn state(config: Option<&Path>) -> State {
    one_at_a_time(|| platform::state(config))
}

/// Enables or disables launch at login, returning the resulting state and any system error.
/// When [`State::NeedsApproval`] is returned, this opens system login-item settings (Startup Apps
/// on Windows). This call blocks and may trigger a system notification.
pub fn set(config: Option<&Path>, on: bool) -> (State, Result<(), Error>) {
    one_at_a_time(|| platform::set(config, on))
}

/// Removes both the Windows `Run` entry and its `StartupApproved` marker during uninstallation.
/// Disabling via [`set`] keeps the approval marker so user preferences in Settings persist.
#[cfg(windows)]
pub(crate) fn forget() -> Result<(), Error> {
    one_at_a_time(platform::forget)
}

/// Serializes login-item reads and writes across calls.
/// Updates run on detached threads that may outlive the settings page, so serializing prevents
/// a newer disable call from finishing before an older enable call.
fn one_at_a_time<R>(f: impl FnOnce() -> R) -> R {
    static SYSTEM: Mutex<()> = Mutex::new(());
    let _turn = SYSTEM.lock().unwrap_or_else(PoisonError::into_inner);
    f()
}

/// Reports whether the system started this process at login.
/// On macOS, call this after `applicationDidFinishLaunching:` while the launch Apple Event is
/// current. Linux and Windows pass `--background` instead, so this returns `false` there.
pub fn launched_at_login() -> bool {
    platform::launched_at_login()
}
