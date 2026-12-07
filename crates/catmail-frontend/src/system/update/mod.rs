//! Application self-update model and platform backends ([`Update`]).
//!
//! - Linux (Flatpak): uses `org.freedesktop.portal.Flatpak` (`linux.rs`) to monitor, install,
//!   and relaunch updates from the Flatpak repository.
//! - Windows (Velopack): fetches signed feeds (`feed.rs`), downloads packages (`windows.rs`),
//!   and lets `Update.exe` apply updates on restart.
//! - macOS: handled natively by Sparkle in `catmail-gui`'s AppKit shell.
//!
//! Non-Flatpak Linux builds and unpacked Windows builds perform no self-updates; see
//! `docs/architecture/background.md`.

use std::fmt;

use crate::i18n::Text;

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[path = "linux.rs"]
mod platform;

#[cfg(windows)]
#[path = "windows.rs"]
mod platform;

#[cfg(windows)]
#[allow(unsafe_code, reason = "Tool Help and the processes' queries")]
mod running;

// Windows signed feed client; compiled everywhere so unit tests run on all platforms.
#[cfg(any(windows, test))]
#[cfg_attr(
    not(windows),
    allow(
        dead_code,
        reason = "only the Windows app reads the feed; tested everywhere"
    )
)]
mod feed;

#[cfg(not(any(target_os = "linux", target_os = "freebsd", windows)))]
mod platform {
    use super::{Error, Update};

    pub struct Updates;

    impl Updates {
        pub fn install(&self) {}
    }

    pub fn watch(_said: impl Fn(Option<Update>) + Send + 'static) -> Option<Updates> {
        None
    }

    pub fn restart() -> Result<(), Error> {
        Err(Error::NoNewer)
    }
}

// Converts Flatpak portal monitor state into `Update`; compiled everywhere so unit tests run on all platforms.
#[cfg_attr(
    not(any(target_os = "linux", target_os = "freebsd")),
    allow(
        dead_code,
        reason = "only the Flatpak's portal reports updates; tested everywhere"
    )
)]
mod tracker;

pub use self::platform::{Updates, restart, watch};
#[cfg(windows)]
pub use self::platform::{can_restart, install_downloaded, launching};

/// Status of an available or in-progress application update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Update {
    /// A newer version exists in the Flatpak repository or Windows update feed.
    Available,
    /// The update is installing (Flatpak) or downloading (Windows), with optional completion percentage.
    Installing(Option<u8>),
    /// The update is ready to apply on restart (installed in Flatpak, or staged for `Update.exe` on Windows).
    Ready,
    /// Installing or downloading the update failed.
    Failed(Failure),
}

impl Update {
    /// Returns the action button to display in the main window, or `None` if retrying cannot help.
    pub fn button(&self) -> Option<Button> {
        match self {
            Self::Available | Self::Failed(Failure::Other(_)) => Some(Button::Install),
            Self::Installing(percent) => Some(Button::Installing(*percent)),
            Self::Ready => Some(Button::Restart),
            Self::Failed(Failure::Elsewhere | Failure::NotAllowed) => None,
        }
    }

    /// Returns the notification title and body when the main window is closed, or `None` to retract it.
    pub fn notice(&self) -> Option<(Text, Text)> {
        match self {
            Self::Available => Some((
                Text::key("update.available_title"),
                Text::key("update.available_body"),
            )),
            Self::Ready => Some((
                Text::key("update.ready_title"),
                Text::key("update.ready_body"),
            )),
            Self::Installing(_) | Self::Failed(_) => None,
        }
    }
}

/// Action triggered by the main window's update button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Install,
    /// Installation or download is in progress; clicking performs no action.
    Installing(Option<u8>),
    Restart,
}

impl Button {
    pub fn label(self) -> Text {
        match self {
            Self::Install => Text::key("update.install"),
            Self::Installing(Some(percent)) => {
                Text::key("update.updating_percent").arg("percent", percent)
            }
            Self::Installing(None) => Text::key("update.updating"),
            Self::Restart => Text::key("update.restart"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Portal cannot install the update because it requests new permissions or the Access portal
    /// is unavailable. Users must update via the software center or `flatpak update`.
    Elsewhere,
    /// User denied permission in the portal dialog; the portal remembers this choice.
    NotAllowed,
    /// Any other failure message reported by the portal or Velopack.
    Other(String),
}

impl Failure {
    pub fn message(&self) -> Text {
        match self {
            Self::Elsewhere => Text::key("update.failure.elsewhere"),
            Self::NotAllowed => Text::key("update.failure.not_allowed"),
            Self::Other(why) => Text::key("update.failure.other").arg("error", why),
        }
    }
}

/// Formats the variant name for logs; user-facing text comes from [`Failure::message`].
impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

/// Error returned when restarting into an update fails.
#[derive(Debug)]
pub enum Error {
    #[cfg(windows)]
    OthersRunning,
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    NoNewer,
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    NotInFlatpak,
    #[cfg(any(target_os = "linux", target_os = "freebsd", windows))]
    Other(String),
}

impl Error {
    pub fn message(&self) -> Text {
        match self {
            #[cfg(windows)]
            Self::OthersRunning => Text::key("update.error.others_running"),
            #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
            Self::NoNewer => Text::key("update.error.no_newer"),
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            Self::NotInFlatpak => Text::key("update.error.not_in_flatpak"),
            #[cfg(any(target_os = "linux", target_os = "freebsd", windows))]
            Self::Other(message) => message.into(),
        }
    }
}

/// Formats the variant name for logs; user-facing text comes from [`Error::message`].
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_button_is_there_while_the_app_can_do_something() {
        assert_eq!(Update::Available.button(), Some(Button::Install));
        let retry = Update::Failed(Failure::Other("no network".into()));
        assert_eq!(retry.button(), Some(Button::Install));
        assert_eq!(Update::Failed(Failure::Elsewhere).button(), None);
        assert_eq!(Update::Failed(Failure::NotAllowed).button(), None);
        assert_eq!(Update::Ready.button(), Some(Button::Restart));
        let installing = Update::Installing(Some(40)).button().unwrap();
        assert_eq!(
            installing.label(),
            Text::key("update.updating_percent").arg("percent", 40u8)
        );
        assert_eq!(
            Button::Installing(None).label(),
            Text::key("update.updating")
        );
    }

    #[test]
    fn only_an_update_to_act_on_is_told_of() {
        assert!(Update::Available.notice().is_some());
        assert!(Update::Ready.notice().is_some());
        assert_eq!(Update::Installing(None).notice(), None);
        assert_eq!(Update::Failed(Failure::Elsewhere).notice(), None);
    }
}
