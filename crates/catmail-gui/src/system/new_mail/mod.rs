//! OS notifications for arriving mail, running in the app root even when no window is
//! open.
//!
//! Batches `Event::NewMail` events briefly, checks which messages remain unread, and formats
//! notifications using `catmail_frontend::new_mail`. Clicking a notification opens the main
//! window at that message ([`pressed`]). Uses nsh on macOS/Windows and `GNotification` via
//! `linux.rs` on Linux (so portal and GNOME Shell clicks route through `ActivateAction`).

use std::cell::RefCell;

use catmail_core::{Event, MessageId, RecvError};
use catmail_frontend::new_mail::{Arrivals, GATHER, Target, notifications};
use nsh_core::prelude::*;

use crate::{engine, shell};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use self::linux as platform;
#[cfg(not(target_os = "linux"))]
use self::nsh as platform;

thread_local! {
    /// Pending newly arrived message IDs waiting for the batch timer on the engine thread.
    static ARRIVALS: RefCell<Arrivals> = RefCell::default();
}

/// Subscribes to `Event::NewMail` in the app root once the engine opens and posts OS
/// notifications until the engine closes.
pub fn start() {
    let Some(client) = engine::open() else {
        return;
    };
    // Subscribe before requesting permission so mail arriving during the prompt is included.
    let mut events = client.subscribe();
    drop(client);
    shell::in_root(async move {
        if !platform::listen().await {
            return;
        }
        loop {
            match events.recv().await {
                Ok(Event::NewMail { messages, .. }) => arrived(messages),
                Ok(_) => {}
                // Lagged events cannot be replayed, though the messages remain in the list.
                Err(RecvError::Lagged(missed)) => {
                    tracing::warn!(missed, "missed events, maybe of new mail");
                }
                Err(RecvError::Closed) => break,
            }
        }
    });
}

fn arrived(messages: Vec<MessageId>) {
    if !ARRIVALS.with_borrow_mut(|arrivals| arrivals.arrived(messages)) {
        return;
    }
    shell::in_root(async {
        timer(GATHER).await;
        let arrived = ARRIVALS.with_borrow_mut(Arrivals::take);
        if !shell::settings().notify_new_mail {
            return;
        }
        // Engine is `None` once shutdown starts.
        let Some(client) = engine::open() else {
            return;
        };
        // Skip messages already read or moved before the gather window ended.
        let still_new = match client.unread_in_inbox(arrived).await {
            Ok(still_new) => still_new,
            Err(e) => return tracing::warn!(error = %e, "couldn't read new mail"),
        };
        // Post oldest first so the newest notification appears on top.
        for notice in notifications(&still_new) {
            platform::show(notice.map(|text| crate::shell::i18n::text_now(&text)));
        }
    });
}

/// Handles a notification click for `id` from any thread, opening the main window at its
/// target message if the tag is valid.
pub(super) fn pressed(id: &str) {
    let target = Target::from_tag(id);
    tracing::info!(id, known = target.is_some(), "a notification was pressed");
    if let Some(target) = target {
        shell::show_at(target.destination());
    }
}

/// nsh notification driver for macOS Notification Center (bundled builds) and Windows toasts.
#[cfg(not(target_os = "linux"))]
mod nsh {
    use catmail_frontend::new_mail::Notice;
    use nsh_core::notifications::{Notification, NotificationPermission};

    use super::*;

    /// Requests OS notification permission (macOS prompt; immediate on Windows) and reports
    /// whether notifications are supported.
    pub async fn listen() -> bool {
        let permission = request_notification_permission().await;
        if permission != NotificationPermission::Granted {
            // Users can re-enable notifications later in system settings.
            tracing::info!(permission = permission.as_str(), "new mail's notifications");
        }
        permission != NotificationPermission::Unavailable
    }

    /// Posts `notice`, replacing any existing notification with the same tag.
    pub fn show(notice: Notice<String>) {
        let shown = show_notification(Notification::new(notice.tag, notice.title, notice.body));
        drop(spawn(async {
            if !shown.await {
                tracing::info!("the system didn't take a notification");
            }
        }));
    }
}
