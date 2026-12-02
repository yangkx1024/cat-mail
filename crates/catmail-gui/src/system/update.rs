//! Updates of the Flatpak and of the Windows app (`catmail_frontend::system::update`; on
//! macOS Sparkle updates the app, in the AppKit shell, and there is never one here).
//! Watched from launch, with the engine open or not. The main window's sidebar shows what
//! there is ([`follow`]), installs it and restarts into it; while the main window isn't
//! open, a notification says there is one, and clicking it opens the window.

use std::sync::OnceLock;

use catmail_frontend::settings::watched::Watched;
use catmail_frontend::system::resident::QuitReason;
use catmail_frontend::system::update::{Error, Update, Updates};
use futures_channel::mpsc;
#[cfg(any(target_os = "linux", windows, test))]
use futures_util::{Stream, StreamExt as _};

use crate::shell;

/// What there is, for the views to follow.
static UPDATE: Watched<Option<Update>> = Watched::new(None);

/// What watches for updates (the portal's monitor, Velopack's thread), once watching.
static UPDATES: OnceLock<Updates> = OnceLock::new();

/// The notification's id.
#[cfg(any(target_os = "linux", windows))]
const ID: &str = "update";

/// Watches for updates, if there's anything to update. On the main thread, at launch.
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

/// Tells of an update to act on while the main window isn't open, and takes the
/// notification back once there's nothing to tell (being made ready, or gone).
#[cfg(any(target_os = "linux", windows))]
fn remind(notifier: platform::Notifier) {
    // From what there is already: the watching started first, and may have said so (an
    // update downloaded at an earlier launch), which it doesn't say again.
    let mut updates = Box::pin(from_now(&UPDATE));
    shell::spawn(async move {
        // A notification is out.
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

/// What `watched` holds now, then each time that changes.
#[cfg(any(target_os = "linux", windows, test))]
fn from_now<T: Clone + PartialEq>(watched: &Watched<T>) -> impl Stream<Item = T> + use<T> {
    let (now, changes) = watched.follow();
    futures_util::stream::once(std::future::ready(now)).chain(changes)
}

/// The monitor says `update`, as a test would have it.
#[cfg(test)]
pub fn said(update: Option<Update>) {
    UPDATE.set(update);
}

/// What there is now, and each time that changes.
pub fn follow() -> (Option<Update>, mpsc::UnboundedReceiver<Option<Update>>) {
    UPDATE.follow()
}

/// Installs the update: [`follow`] says how it goes.
pub fn install() {
    if let Some(updates) = UPDATES.get() {
        updates.install();
    }
}

/// Quits, and starts the new version once the engine has closed: unless a composer stays
/// open, which calls quitting off, as any quit. Not at all while another copy of the
/// Windows app runs from the installation, which installing would stop: what to tell the
/// user then. From a view.
pub fn restart() -> Result<(), Error> {
    #[cfg(windows)]
    catmail_frontend::system::update::can_restart()?;
    shell::quit_then(QuitReason::Update, start_new_version);
    Ok(())
}

/// Whether the notification called `id` is the update's toast: if so, its press shows the
/// main window, where the update's button is. From any thread. (On Linux the press is a
/// GLib action of its own.)
#[cfg(windows)]
pub(super) fn pressed(id: &str) -> bool {
    let ours = id == ID;
    if ours {
        shell::show_at(None);
    }
    ours
}

/// Starts the new version, from the Flatpak portal or Velopack's `Update.exe`: it outlives
/// this process, finds it quitting (no longer answering later launches), and waits for it
/// to let go of the data directory.
fn start_new_version() {
    if let Err(e) = catmail_frontend::system::update::restart() {
        tracing::error!(error = %e, "couldn't start the update; quitting without it");
    }
}

/// The notification while the main window isn't open: GLib's, as new mail's.
#[cfg(target_os = "linux")]
mod platform {
    use nsh_platform_linux::gtk4::{gio, prelude::*};

    use super::ID;
    use crate::shell;
    use crate::shell::i18n::{self, Text};

    /// The action the notification's click runs.
    const SHOW: &str = "show-update";

    pub struct Notifier(gio::Application);

    impl Notifier {
        /// The app's, once its click has an action to run.
        pub fn new() -> Option<Self> {
            let app = gio::Application::default()?;
            let show = gio::SimpleAction::new(SHOW, None);
            show.connect_activate(|_, _| shell::show_at(None));
            app.add_action(&show);
            Some(Self(app))
        }

        /// Shows `title` and `body` in the language shown, which only the app has: GLib's
        /// notifications are the main thread's.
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

/// The notification while the main window isn't open: nsh's toast, from the app's root, as
/// new mail's; its press comes back through [`pressed`].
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

        /// Shows `title` and `body`, in the language shown: nsh's notifications are the app's.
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
