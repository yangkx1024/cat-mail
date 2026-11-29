//! The tray icon, nsh's (`set_tray`), set from the app's root, so that it is there with or
//! without a window: a template nsh paints in the panel's color, with the number of unread
//! messages in the INBOXes beside it on macOS (and on the Dock icon), on it elsewhere; a
//! click brings the main window back (on macOS it opens the menu); its menu writes a
//! message, syncs or quits. What it looks like is `catmail_frontend::system::tray`'s; here
//! the count is counted and the tray set. See docs/architecture/background.md.

#[cfg(target_os = "linux")]
mod linux;

use std::cell::RefCell;

use catmail_core::RecvError;
use catmail_frontend::coalesce::Coalesce;
use catmail_frontend::mailbox::refresh::Refresh;
use catmail_frontend::system::tray::{Command, MENU, PANEL, Panel};
use nsh_core::desktop::TrayTitleRun;
use nsh_core::element::ImageSrc;
use nsh_core::element::desktop::{MenuItem, set_tray, tray};
use nsh_core::prelude::*;

use crate::{engine, shell};

thread_local! {
    /// The engine thread's: one count at a time.
    static COUNTING: RefCell<Coalesce> = RefCell::default();
}

/// Shows the tray icon for the open engine's mail. In the app's root, once the engine is
/// open: it stays until the app quits.
pub fn start() {
    // Nothing shows before the first count. Setting the same count again does nothing.
    let unread = signal(None);
    #[cfg(target_os = "linux")]
    let appearance = linux::appearance_changes();
    effect(move || {
        #[cfg(target_os = "linux")]
        appearance.get();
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
            // The unread counts are the sidebar's.
            if Refresh::after(event.as_ref(), None, &[]).sidebar {
                count(unread);
            }
        }
    });
}

/// Counts the unread messages again into `unread`.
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

/// Sets the tray for `unread` messages.
fn show(unread: u32) {
    let look = PANEL.look(shell::APP_NAME, unread);
    let menu = MENU.iter().map(|entry| match *entry {
        Some((label, command)) => MenuItem::new(label).on_select(move || shell::chose(command)),
        None => MenuItem::separator(),
    });
    let mut icon = tray()
        .icon(ImageSrc::svg_markup(&look.icon))
        .tooltip(look.tool_tip)
        .menu(menu);
    if let Some(title) = look.title {
        icon = icon.title([TrayTitleRun::new(title)]);
    }
    if PANEL.click_opens() {
        icon = icon.on_click(|_| shell::chose(Command::Open));
    }
    set_tray(icon);
    // The Dock icon's too, as Mail's. Not elsewhere: the count is on the tray's icon.
    if PANEL == Panel::MenuBar {
        set_badge(unread);
    }
}
