//! The system's notifications for new mail, from the app's root: what the engine announces
//! (`Event::NewMail`) is gathered for a moment, read again, and told about; pressing a
//! notification shows the main window on the message ([`pressed`]).
//! There with or without a window. What they say and where a press goes are
//! `catmail_frontend::new_mail`'s. nsh shows them on macOS and Windows (its notifications
//! are the app root's on `run_app`); on Linux GLib's `GNotification` does (`linux.rs`):
//! nsh's go to `org.freedesktop.Notifications` straight, not through the portal, and a
//! press from GNOME Shell or the portal (`ActivateAction`) wouldn't reach the app.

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

/// A notification as shown: [`catmail_frontend::new_mail::Notice`] in the language shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    /// [`Target::tag`].
    pub tag: String,
    /// Plain text.
    pub title: String,
    /// Plain text: see `Notice::body` on markup.
    pub body: String,
}

thread_local! {
    /// Announced and not yet told about (the engine's thread).
    static ARRIVALS: RefCell<Arrivals> = RefCell::default();
}

/// Tells about the new mail the open engine announces from now on, until it closes. In
/// the app's root, once the engine is open.
pub fn start() {
    let Some(client) = engine::open() else {
        return;
    };
    // Before asking to notify: what arrives while the user answers is told about too.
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
                // Missed announcements can't be had again; the mail is in the list.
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
        // None once the app is quitting.
        let Some(client) = engine::open() else {
            return;
        };
        // Read or moved meanwhile, here or elsewhere: not new any more.
        let still_new = match client.unread_in_inbox(arrived).await {
            Ok(still_new) => still_new,
            Err(e) => return tracing::warn!(error = %e, "couldn't read new mail"),
        };
        // In order: the newest last, on top.
        for notice in notifications(&still_new) {
            platform::show(Shown {
                tag: notice.tag,
                title: crate::shell::i18n::text_now(&notice.title),
                body: crate::shell::i18n::text_now(&notice.body),
            });
        }
    });
}

/// The user pressed the notification called `id`, from any thread: one of new mail's (its
/// tag) shows the main window where it says.
pub(super) fn pressed(id: &str) {
    let target = Target::from_tag(id);
    tracing::info!(id, known = target.is_some(), "a notification was pressed");
    if let Some(target) = target {
        shell::show_at(target.destination());
    }
}

/// nsh's notifications, the root's: macOS's notification center (inside the app's bundle
/// only), Windows' toasts.
#[cfg(not(target_os = "linux"))]
mod nsh {
    use nsh_core::notifications::{Notification, NotificationPermission};

    use super::*;

    /// Asks the user to let the app notify, the first time (macOS; Windows asks nothing):
    /// whether there are notifications at all.
    pub async fn listen() -> bool {
        let permission = request_notification_permission().await;
        if permission != NotificationPermission::Granted {
            // Turned off in the system's settings, they can be turned on again.
            tracing::info!(permission = permission.as_str(), "new mail's notifications");
        }
        permission != NotificationPermission::Unavailable
    }

    /// Notifies, in place of the notification with the notice's tag if it still shows.
    pub fn show(notice: Shown) {
        let shown = show_notification(Notification::new(notice.tag, notice.title, notice.body));
        drop(spawn(async {
            if !shown.await {
                tracing::info!("the system didn't take a notification");
            }
        }));
    }
}
