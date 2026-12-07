//! Toolkit-independent logic for the catmail desktop app.
//!
//! `catmail-gui` handles rendering and window toolkits. Keeping this logic separate
//! lets tests run without GTK, WebKit, or nsh.
//!
//! Modules:
//! - Settings, watched state, and themes: [`settings`], [`settings::watched`]
//! - Mailboxes, lists, commands, and sorting rules: [`mailbox`], [`mailbox::rules`]
//! - Composer, login, outbox, and HTML body rendering: [`composer`], [`login`], [`outbox`], [`html`]
//! - System integration (single instance, notifications, tray, autostart, updates): [`system`], [`new_mail`]
//! - Formatting, localization, confirmation prompts, and read coalescing: [`mod@format`], [`i18n`], [`confirm`], [`coalesce`]
//!
//! The workspace denies `unsafe_code` rather than forbidding it because [`system::memory`]
//! calls glibc `malloc_trim`, [`system::autostart`] calls macOS ServiceManagement and Win32
//! APIs, and [`system::instance`] calls Win32 to focus an existing window.

pub mod coalesce;
pub mod composer;
pub mod confirm;
#[cfg(test)]
mod fixtures;
pub mod format;
mod fs;
pub mod html;
pub mod i18n;
pub mod login;
pub mod mailbox;
pub mod new_mail;
pub mod outbox;
pub mod settings;
pub mod system;

pub use catmail_core::APP_ID;

/// Returns `true` when the app runs inside a Flatpak sandbox (Flatpak creates
/// `/.flatpak-info` in every sandbox).
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub fn in_flatpak() -> bool {
    std::path::Path::new("/.flatpak-info").exists()
}

/// Computes a 64-bit FNV-1a hash. Unlike `DefaultHasher`, it is stable across Rust
/// versions, runs, and platforms.
fn fnv1a(bytes: impl IntoIterator<Item = u8>) -> u64 {
    bytes.into_iter().fold(0xcbf2_9ce4_8422_2325, |hash, b| {
        (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}
