//! System tray icon managed from the app root (`set_tray`) so it persists without open
//! windows.
//!
//! Displays the unread inbox count on the tray icon (a title beside it on macOS, badged into
//! the SVG elsewhere) and as the app icon's badge on the Dock, taskbar, and launcher using
//! `catmail_frontend::system::tray`. Clicking opens the main window (or the menu on macOS)
//! with actions to compose, sync, or quit. See `docs/architecture/background.md`.

use std::cell::RefCell;

use catmail_core::RecvError;
use catmail_frontend::coalesce::Coalesce;
use catmail_frontend::mailbox::refresh::Refresh;
use catmail_frontend::system::tray::{Command, MENU, PANEL};
use nsh_core::desktop::TrayTitleRun;
use nsh_core::element::ImageSrc;
use nsh_core::element::desktop::{MenuItem, set_tray, tray};
use nsh_core::prelude::*;

use crate::shell::i18n;
use crate::{engine, shell};

thread_local! {
    /// Coalesces concurrent unread-count queries on the engine thread.
    static COUNTING: RefCell<Coalesce> = RefCell::default();
}

/// Registers the tray icon in the app root once the engine opens and refreshes its unread
/// count until shutdown.
pub fn start() {
    // Wait for the initial count before showing the tray; duplicate counts are no-ops.
    let unread = signal(None);
    effect(move || {
        if let Some(unread) = unread.get() {
            show(unread);
        }
    });
    shell::in_root(async move {
        let Some(client) = engine::open() else {
            return;
        };
        let mut events = client.subscribe();
        drop(client);
        count(unread);
        loop {
            let event = match events.recv().await {
                Ok(event) => Some(event),
                Err(RecvError::Lagged(_)) => None,
                Err(RecvError::Closed) => break,
            };
            // Reuse sidebar refresh rules because the tray displays the same unread count.
            if Refresh::after(
                event.as_ref(),
                None,
                &[],
                &catmail_frontend::settings::sidebar::SidebarSettings::default(),
            )
            .sidebar
            {
                count(unread);
            }
        }
    });
}

/// Recomputes the unread inbox count into `unread`, coalescing overlapping refreshes.
fn count(unread: Signal<Option<u32>>) {
    let Some(client) = engine::open() else {
        return;
    };
    if !COUNTING.with_borrow_mut(Coalesce::start) {
        return;
    }
    shell::in_root(async move {
        match client.count_unread_in_inboxes().await {
            Ok(counted) => unread.set(Some(counted)),
            Err(e) => tracing::warn!(error = %e, "couldn't count the unread mail"),
        }
        if COUNTING.with_borrow_mut(Coalesce::finish) {
            count(unread);
        }
    });
}

/// Updates the tray icon, tooltip, menu, and app icon badge for `unread` messages.
fn show(unread: u32) {
    let look = PANEL.look(shell::APP_NAME, unread);
    let menu = MENU.iter().map(|entry| match *entry {
        Some(command) => {
            MenuItem::new(i18n::text(&command.label())).on_select(move || shell::chose(command))
        }
        None => MenuItem::separator(),
    });
    let mut icon = tray()
        .icon(ImageSrc::svg_markup(&look.icon))
        .tooltip(i18n::text(&look.tool_tip))
        .menu(menu);
    if let Some(title) = look.title {
        icon = icon.title([TrayTitleRun::new(title)]);
    }
    if PANEL.click_opens() {
        icon = icon.on_click(|_| shell::chose(Command::Open));
    }
    set_tray(icon);
    // Also badge the app icon itself (Dock on macOS, taskbar on Windows, launcher on Linux).
    set_badge(unread);
}
