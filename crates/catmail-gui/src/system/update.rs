//! Auto-update watcher for Flatpak (Linux) and Velopack (Windows) via
//! `catmail_frontend::system::update`. (macOS uses Sparkle inside the AppKit shell.)
//!
//! Starts at launch regardless of whether the engine opened. Views subscribe via
//! [`follow`] to show update status in the sidebar, and background notifications alert the
//! user when the main window is closed.

use std::sync::OnceLock;

use catmail_frontend::settings::watched::Watched;
use catmail_frontend::system::resident::QuitReason;
use catmail_frontend::system::update::{Error, Update, Updates};
use futures_channel::mpsc;
#[cfg(any(target_os = "linux", windows, test))]
use futures_util::{Stream, StreamExt as _};

use crate::shell;

/// Latest update state watched by UI views.
static UPDATE: Watched<Option<Update>> = Watched::new(None);

/// Active platform update watcher (Flatpak portal monitor or Velopack worker thread).
static UPDATES: OnceLock<Updates> = OnceLock::new();

/// Notification ID for update-available alerts.
#[cfg(any(target_os = "linux", windows))]
const ID: &str = "update";

/// Starts watching for updates on the main thread at launch.
#[cfg(any(target_os = "linux", windows))]
pub fn start() {
    let Some(updates) = catmail_frontend::system::update::watch(|update| UPDATE.set(update)) else {
        return;
    };
    let _ = UPDATES.set(updates);
    if let Some(notifier) = platform::Notifier::new() {
        remind(notifier);
    }
}

/// Posts an OS notification when an actionable update arrives while the main window is
/// closed, and withdraws it once the update is staged or cleared.
#[cfg(any(target_os = "linux", windows))]
fn remind(notifier: platform::Notifier) {
    // Emit the initial value too so an update downloaded before launch triggers a notice.
    let mut updates = Box::pin(from_now(&UPDATE));
    shell::spawn(async move {
        // Tracks whether an update notification is currently posted.
        let mut told = false;
        while let Some(update) = updates.next().await {
            let Some((title, body)) = update.as_ref().and_then(|u| u.notice()) else {
                if std::mem::take(&mut told) {
                    notifier.withdraw();
                }
                continue;
            };
            if shell::main_window_open() {
                continue;
            }
            tracing::info!(?title, "told of the update");
            notifier.show(title, body).await;
            told = true;
        }
    });
}

/// Yields the current value of `watched` followed by each subsequent change.
#[cfg(any(target_os = "linux", windows, test))]
fn from_now<T: Clone + PartialEq>(watched: &Watched<T>) -> impl Stream<Item = T> + use<T> {
    let (now, changes) = watched.follow();
    futures_util::stream::once(std::future::ready(now)).chain(changes)
}

/// Overrides the current update state for tests.
#[cfg(test)]
pub fn said(update: Option<Update>) {
    UPDATE.set(update);
}

/// Returns the current update state and a stream of changes.
pub fn follow() -> (Option<Update>, mpsc::UnboundedReceiver<Option<Update>>) {
    UPDATE.follow()
}

/// Starts installing the available update; progress is reported through [`follow`].
pub fn install() {
    if let Some(updates) = UPDATES.get() {
        updates.install();
    }
}

/// Quits gracefully and launches the updated version once the engine closes.
/// Cancelled if an open composer prevents quitting; returns an error on Windows if another
/// instance is running from the same installation directory.
pub fn restart() -> Result<(), Error> {
    #[cfg(windows)]
    catmail_frontend::system::update::can_restart()?;
    shell::quit_then(QuitReason::Update, start_new_version);
    Ok(())
}

/// Handles clicks on the Windows update toast notification, opening the main window where
/// the restart action lives. Callable from any thread. (Linux uses a GLib action instead.)
#[cfg(windows)]
pub(super) fn pressed(id: &str) -> bool {
    let ours = id == ID;
    if ours {
        shell::show_at(None);
    }
    ours
}

/// Triggers the Flatpak portal or Velopack `Update.exe` to wait for exit and relaunch the
/// updated binary.
fn start_new_version() {
    if let Err(e) = catmail_frontend::system::update::restart() {
        tracing::error!(error = %e, "couldn't start the update; quitting without it");
    }
}

/// GLib update notifier used on Linux while the main window is closed.
#[cfg(target_os = "linux")]
mod platform {
    use nsh_platform_linux::gtk4::{gio, prelude::*};

    use super::ID;
    use crate::shell;
    use crate::shell::i18n::{self, Text};

    /// `GAction` name activated when the notification is clicked.
    const SHOW: &str = "show-update";

    pub struct Notifier(gio::Application);

    impl Notifier {
        /// Creates a notifier after registering the `show-update` action on the app.
        pub fn new() -> Option<Self> {
            let app = gio::Application::default()?;
            let show = gio::SimpleAction::new(SHOW, None);
            show.connect_activate(|_, _| shell::show_at(None));
            app.add_action(&show);
            Some(Self(app))
        }

        /// Formats `title` and `body` on the engine thread before sending via `GNotification`
        /// on the main thread.
        pub async fn show(&self, title: Text, body: Text) {
            let render = move || (i18n::text_now(&title), i18n::text_now(&body));
            let Some((title, body)) = shell::from_app(render).await else {
                return;
            };
            let notification = gio::Notification::new(&title);
            notification.set_body(Some(&body));
            notification.set_default_action(&format!("app.{SHOW}"));
            self.0.send_notification(Some(ID), &notification);
        }

        pub fn withdraw(&self) {
            self.0.withdraw_notification(ID);
        }
    }
}

/// Windows toast update notifier running in the app root; clicks route through [`pressed`].
#[cfg(windows)]
mod platform {
    use nsh_core::notifications::Notification;
    use nsh_core::prelude::{close_notification, show_notification, spawn};

    use super::ID;
    use crate::shell;
    use crate::shell::i18n::{self, Text};

    pub struct Notifier;

    impl Notifier {
        pub fn new() -> Option<Self> {
            Some(Self)
        }

        /// Formats `title` and `body` and posts a silent toast from the app root.
        pub async fn show(&self, title: Text, body: Text) {
            shell::in_app(move || {
                let (title, body) = (i18n::text_now(&title), i18n::text_now(&body));
                let shown = show_notification(Notification::new(ID, title, body).silent(true));
                drop(spawn(async {
                    if !shown.await {
                        tracing::info!("the system didn't take the update's notification");
                    }
                }));
            });
        }

        pub fn withdraw(&self) {
            shell::in_app(|| close_notification(ID));
        }
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt as _;

    use super::*;

    #[test]
    fn what_there_is_already_comes_first() {
        let watched = Watched::new(Some(Update::Ready));
        let mut updates = Box::pin(from_now(&watched));
        assert_eq!(
            updates.next().now_or_never(),
            Some(Some(Some(Update::Ready)))
        );
        watched.set(Some(Update::Available));
        let next = updates.next().now_or_never();
        assert_eq!(next, Some(Some(Some(Update::Available))));
    }
}
