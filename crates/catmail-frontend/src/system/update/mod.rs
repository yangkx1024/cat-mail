//! Updates of the app, from catmail's own servers, as an [`Update`] the app shows:
//! - the Flatpak's (`linux.rs`), from its repository: the Flatpak portal's update monitor
//!   (`org.freedesktop.portal.Flatpak`, flatpak 1.5) checks the repository on its own
//!   schedule, installs the new version when asked, and the portal starts it once the app
//!   has quit;
//! - the Windows app's (`windows.rs`), from its signed feed (`feed.rs`): Velopack downloads
//!   the new version when asked, and its `Update.exe` installs and starts it once the app
//!   has quit.
//!
//! On macOS Sparkle updates the app (catmail-gui's AppKit shell); outside the Flatpak and
//! a Velopack installation there's nothing here to update. See
//! docs/architecture/background.md.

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

// The Windows app's feed. Built everywhere for its tests, which need no Windows.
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

// What the portal's monitor says, made into an `Update`. Only the Flatpak's portal uses
// it; it's built everywhere for its tests, which need no portal.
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

/// A newer version of the app than the one running.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Update {
    /// Out (in the Flatpak's repository, the Windows app's feed), not installed.
    Available,
    /// Being made ready (installed, or downloaded on Windows): how far, in percent, once
    /// that's known.
    Installing(Option<u8>),
    /// Ready: the app runs it once started again. The Flatpak's is installed (by the app,
    /// or by the software center in the background); the Windows app's downloaded, for
    /// `Update.exe` to install as the app starts again.
    Ready,
    /// Installing it failed.
    Failed(Failure),
}

impl Update {
    /// The button the main window shows for it: none for a failure that trying again
    /// won't mend.
    pub fn button(&self) -> Option<Button> {
        match self {
            Self::Available | Self::Failed(Failure::Other(_)) => Some(Button::Install),
            Self::Installing(percent) => Some(Button::Installing(*percent)),
            Self::Ready => Some(Button::Restart),
            Self::Failed(Failure::Elsewhere | Failure::NotAllowed) => None,
        }
    }

    /// The notification's title and body while the main window isn't open; `None` takes
    /// it back: being installed (from the window, which shows how it goes) or failed.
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

/// What the main window's update button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Install,
    /// Nothing, while it shows how far installing is.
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
    /// The portal can't install it: the new version asks for more permissions than the
    /// one installed (the user has to grant them), or it can't ask the user (the desktop
    /// has no Access portal it finds, or that one fails). The software center or
    /// `flatpak update` can.
    Elsewhere,
    /// The user didn't let the app update itself, in the dialog the portal showed: the
    /// portal keeps that answer.
    NotAllowed,
    /// Anything else, in the portal's or Velopack's words.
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

/// For logs: what the user is told is [`Failure::message`], in the GUI's language.
impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

/// Why the newer version couldn't be started.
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

/// For logs: what the user is told is [`Error::message`], in the GUI's language.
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
