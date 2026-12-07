//! `catmail-gui`: catmail's desktop application built on Native Shell (nsh).
//!
//! - Uses GTK 4 on Linux, AppKit on macOS, Win32 on Windows, and native web views for bodies.
//! - Honors `CATMAIL_DATA_DIR` and `CATMAIL_CONFIG_DIR` overrides.
//! - Hands off a second launch to the running instance; `--background` starts without a window.

// Hide the Windows console window in release builds (logs go to the log file), while
// keeping it in debug builds for console logs and Ctrl+C.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![cfg_attr(
    not(any(target_os = "linux", target_os = "macos", windows)),
    allow(dead_code)
)]

#[cfg(target_os = "linux")]
use nsh_platform_linux as nsh_platform;
#[cfg(target_os = "macos")]
use nsh_platform_macos as nsh_platform;
#[cfg(windows)]
use nsh_platform_windows as nsh_platform;

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod accounts;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod buttons;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod clock;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod engine;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod form;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod icons;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod mailbox;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod motion;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod shell;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod system;
#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod tests;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod toast;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod web;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod windows;

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn main() -> anyhow::Result<std::process::ExitCode> {
    use catmail_core::{Config, MailClient};
    use catmail_frontend::settings::SettingsFile;
    use catmail_frontend::system::instance::{self, Claim, Request};

    // Initialize WebView2 environment before any threads (including logging) spawn.
    #[cfg(windows)]
    web::set_up_webview2();
    catmail_core::logging::init(&format!(
        "catmail_gui=info,catmail_frontend=info,velopack=info,{}",
        catmail_frontend::settings::mcp::LOG_FILTER
    ));
    // Defer `?` so Velopack Update.exe hooks can still run without a data directory.
    let config = match std::env::var_os("CATMAIL_DATA_DIR") {
        Some(dir) => Ok(Config::with_data_dir(dir)),
        None => Config::platform_default(),
    };
    // Handle Velopack's Update.exe lifecycle hooks and exit immediately when triggered.
    // Open the log file first if possible so hook failures are recorded.
    #[cfg(windows)]
    catmail_frontend::system::update::launching(|| {
        if let Ok(config) = &config {
            catmail_core::logging::write_file(config, "gui");
        }
    });
    let config = config?;
    let config_dir = std::env::var_os("CATMAIL_CONFIG_DIR")
        .map(Into::into)
        .or_else(Config::platform_config_dir);
    // Claim single-instance ownership before opening any window.
    let activate = Request::activate();
    let (builder, requests) = match instance::claim(&config, &activate)? {
        Claim::Handed => return Ok(std::process::ExitCode::SUCCESS),
        Claim::First { lock, requests } => {
            catmail_core::logging::write_file(&config, "gui");
            // Apply any staged update before locking the engine; Update.exe relaunches us.
            #[cfg(windows)]
            if catmail_frontend::system::update::install_downloaded() {
                return Ok(std::process::ExitCode::SUCCESS);
            }
            (MailClient::builder_locked(lock), requests)
        }
        // Let engine startup surface the lock-directory error to the user.
        Claim::Unavailable => (MailClient::builder(config), None),
    };
    // Run the engine in resident mode with background sync, prefetch, send, and GC tasks;
    // its futures stay executor-agnostic because the UI event loop is not tokio.
    let builder = builder.resident();
    let hidden = std::env::args_os().skip(1).any(|arg| arg == "--background");
    let parts = shell::Parts {
        main_window: |w| nsh_core::prelude::IntoElement::into_element(mailbox::window(w)),
        // Runs on nsh's UI thread at startup so update checks run even if startup fails.
        started: || {
            #[cfg(any(target_os = "linux", windows))]
            system::update::start();
        },
        // Subscribe to system sleep/wake events once the engine opens.
        engine_opened: system::wake::follow,
        // Start tray and new-mail notifications in the app root so they survive window closes.
        engine_opened_in_app: || {
            system::tray::start();
            system::new_mail::start();
        },
        // Handle notification activations (update reminders and new-mail alerts).
        notification_pressed: system::notification_pressed,
    };
    let settings = config_dir.map(SettingsFile::new);
    let code = shell::run(builder, requests, settings, hidden, parts);
    Ok(std::process::ExitCode::from(code))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn main() {
    eprintln!("catmail-gui: runs on Linux, macOS and Windows only, as nsh does");
    std::process::exit(1);
}
