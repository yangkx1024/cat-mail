//! `catmail-gui`: catmail's desktop app, on Native Shell (nsh): its GTK 4 backend on
//! Linux, its AppKit one on macOS, its Win32 one on Windows, message bodies in web views.
//! `CATMAIL_DATA_DIR` opens another data directory, `CATMAIL_CONFIG_DIR` reads other
//! settings; a second launch brings the running one's window up. `--background` opens no
//! window, as at login.

// A release build opens no console window of its own on Windows; the logs are in the log
// file. A debug build keeps it, for the logs and Ctrl+C.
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

    catmail_core::logging::init(&format!(
        "catmail_gui=info,catmail_frontend=info,{}",
        catmail_frontend::settings::mcp::LOG_FILTER
    ));
    let config = match std::env::var_os("CATMAIL_DATA_DIR") {
        Some(dir) => Config::with_data_dir(dir),
        None => Config::platform_default()?,
    };
    let config_dir = std::env::var_os("CATMAIL_CONFIG_DIR")
        .map(Into::into)
        .or_else(Config::platform_config_dir);
    // Before any window: a launch that only hands over shows nothing of its own.
    let activate = Request::activate();
    let (builder, requests) = match instance::claim(&config, &activate)? {
        Claim::Handed => return Ok(std::process::ExitCode::SUCCESS),
        Claim::First { lock, requests } => {
            catmail_core::logging::write_file(&config, "gui");
            (MailClient::builder_locked(lock), requests)
        }
        // Opening the engine says why.
        Claim::Unavailable => (MailClient::builder(config), None),
    };
    // The engine syncs, prefetches, sends and collects garbage on its
    // own, and its futures don't need tokio, which the toolkit's loop isn't.
    let builder = builder.resident();
    let hidden = std::env::args_os().skip(1).any(|arg| arg == "--background");
    let parts = shell::Parts {
        main_window: || nsh_core::prelude::IntoElement::into_element(mailbox::window()),
        // Before the app has finished launching: a notification clicked to launch it is
        // heard.
        launching: || {
            #[cfg(target_os = "macos")]
            system::new_mail::install();
        },
        // On the UI thread, nsh's, as soon as it runs: a toast clicked to launch the app
        // is heard. Updates are watched with the engine open or not.
        started: || {
            #[cfg(windows)]
            system::new_mail::install();
            #[cfg(target_os = "linux")]
            system::update::start();
        },
        // The tray and the notifications follow the engine, and it hears of wakes.
        engine_opened: || {
            system::new_mail::start();
            system::tray::start();
            system::wake::follow();
        },
        // Windows shows a tray icon left behind until the pointer crosses it.
        stopped: system::tray::stop,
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
