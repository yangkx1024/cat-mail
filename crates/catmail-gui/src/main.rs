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

    // Before any thread starts, the logger's included.
    #[cfg(windows)]
    web::set_up_webview2();
    catmail_core::logging::init(&format!(
        "catmail_gui=info,catmail_frontend=info,velopack=info,{}",
        catmail_frontend::settings::mcp::LOG_FILTER
    ));
    // Not `?` yet: Update.exe's hooks run without a data directory too.
    let config = match std::env::var_os("CATMAIL_DATA_DIR") {
        Some(dir) => Ok(Config::with_data_dir(dir)),
        None => Config::platform_default(),
    };
    // What Velopack's Update.exe asks of the Windows app it installed: done here, and the
    // process ends, when it asks for anything. It opens the log file first, if it can:
    // such a process ends before the app's launch would.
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
    // Before any window: a launch that only hands over shows nothing of its own.
    let activate = Request::activate();
    let (builder, requests) = match instance::claim(&config, &activate)? {
        Claim::Handed => return Ok(std::process::ExitCode::SUCCESS),
        Claim::First { lock, requests } => {
            catmail_core::logging::write_file(&config, "gui");
            // An update downloaded earlier is installed now, the app alone: Update.exe
            // starts it again once this launch has ended.
            #[cfg(windows)]
            if catmail_frontend::system::update::install_downloaded() {
                return Ok(std::process::ExitCode::SUCCESS);
            }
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
        main_window: |w| nsh_core::prelude::IntoElement::into_element(mailbox::window(w)),
        // On the UI thread, nsh's, as soon as it runs. Updates are watched with the engine
        // open or not.
        started: || {
            #[cfg(any(target_os = "linux", windows))]
            system::update::start();
        },
        // It hears of wakes.
        engine_opened: system::wake::follow,
        // From the app's root, with or without a window: nsh's tray, which goes with the
        // root's window as the app quits, and the notifications of new mail.
        engine_opened_in_app: || {
            system::tray::start();
            system::new_mail::start();
        },
        // The update's shows the main window; those of new mail show it on their message.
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
