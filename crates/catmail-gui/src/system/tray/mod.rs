//! The tray icon: on Linux and Windows the app's icon with the number of unread messages
//! in the INBOXes, a click to bring the main window back; on macOS a template in the menu
//! bar with the number beside it, and on the Dock icon. Each has a menu to write a
//! message, sync or quit, and is there with or without a window. The
//! items, their menu, what they say, the icons and when to count and draw are
//! `catmail_frontend::system::tray`'s; here the count is counted and the icon drawn
//! ([`super::svg`], off the main thread), on the main thread. See
//! docs/architecture/background.md.

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "windows.rs"]
mod platform;

use std::cell::RefCell;

use catmail_core::RecvError;
use catmail_frontend::mailbox::refresh::Refresh;
use catmail_frontend::system::tray::{Chosen, TrayModel};
use futures_channel::mpsc;
use futures_util::StreamExt as _;

use self::platform::Item;
use crate::{engine, shell};

#[derive(Default)]
struct Tray {
    item: Option<Item>,
    model: TrayModel,
}

thread_local! {
    /// The main thread's.
    static TRAY: RefCell<Tray> = RefCell::default();
}

/// Shows the tray icon for the open engine's mail, where the desktop has a tray. Counts
/// nothing where it hasn't. On the main thread, once the engine is open.
pub fn start() {
    let (choose, mut chosen) = mpsc::unbounded::<Chosen>();
    shell::spawn(async move {
        while let Some((command, activation_token)) = chosen.next().await {
            shell::chose(command, activation_token);
        }
    });
    shell::spawn(async move {
        let Some(item) = Item::spawn(choose).await else {
            return;
        };
        // The app is quitting.
        let Some(client) = engine::open() else {
            return;
        };
        TRAY.with_borrow_mut(|tray| tray.item = Some(item));
        platform::follow_appearance();
        count();
        let mut events = client.subscribe();
        drop(client);
        loop {
            let event = match events.recv().await {
                Ok(event) => Some(event),
                Err(RecvError::Lagged(_)) => None,
                Err(RecvError::Closed) => break,
            };
            // The unread counts are the sidebar's.
            if Refresh::after(event.as_ref(), None, &[]).sidebar {
                count();
            }
        }
    });
}

/// The app has stopped: the icon goes with it. On the main thread.
pub fn stop() {
    let item = TRAY.with_borrow_mut(|tray| tray.item.take());
    if let Some(item) = item {
        item.remove();
    }
}

/// The desktop's appearance is `dark` now: the icon is drawn again in it if it changed.
#[cfg_attr(
    target_os = "macos",
    expect(dead_code, reason = "a template follows by itself")
)]
fn appearance_changed(dark: bool) {
    if TRAY.with_borrow_mut(|tray| tray.model.appearance(dark)) {
        draw();
    }
}

/// Counts the unread messages again, and shows the count if it changed.
fn count() {
    let Some(client) = engine::open() else {
        return;
    };
    if !TRAY.with_borrow_mut(|tray| tray.model.count()) {
        return;
    }
    shell::spawn(async move {
        let counted = client.count_unread_in_inboxes().await;
        let counted = counted
            .inspect_err(|e| tracing::warn!(error = %e, "couldn't count the unread mail"))
            .ok();
        let (changed, again) = TRAY.with_borrow_mut(|tray| tray.model.counted(counted));
        if changed {
            draw();
        }
        if again {
            count();
        }
    });
}

/// Shows the count, with the icon for it drawn off the main thread if it changed.
fn draw() {
    let drawing = TRAY.with_borrow_mut(|tray| Some((tray.item.clone()?, tray.model.draw()?)));
    let Some((item, drawing)) = drawing else {
        return;
    };
    shell::spawn(async move {
        let pixmaps = match drawing.icon.clone() {
            Some((svg, sizes)) => {
                crate::shell::tasks::off_thread(move || {
                    let pixmaps = super::svg::pixmaps(&svg, sizes).into_iter();
                    pixmaps.map(platform::icon_from).collect::<Vec<_>>()
                })
                .await
            }
            None => None,
        };
        item.show(pixmaps, drawing.unread).await;
        // What changed meanwhile is drawn now, from what it is now.
        if TRAY.with_borrow_mut(|tray| tray.model.shown(drawing)) {
            draw();
        }
    });
}
