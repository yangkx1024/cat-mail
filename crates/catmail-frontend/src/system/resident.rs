//! Launch window policy and graceful shutdown state machine ([`Quit`]).
//!
//! - Decides whether launching with `--background` hides the initial window.
//! - Tracks whether closing the last window keeps the app running in the background
//!   ("Keep running after the window is closed").
//! - Coordinates composer saves and engine shutdown when quitting; see `docs/architecture/background.md`.

use std::fmt;

/// Cause of application exit, recorded in logs to distinguish clean exits from crashes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuitReason {
    /// User triggered the Quit shortcut (Ctrl+Q).
    Shortcut,
    Tray,
    /// OS termination signal (`SIGINT`, `SIGTERM`, `SIGHUP`, or a Windows console event).
    Signal,
    LastWindowClosed,
    /// Data directory failed to open and the user closed the error window.
    EngineFailed,
    /// Platform failed to open the main window and provided no fallback.
    NoWindow,
    /// Restarting to apply an installed Flatpak update.
    Update,
    /// Restarting to reload the data directory from a restored backup.
    Restore,
    /// OS-initiated quit, such as the macOS app menu or Dock Quit action.
    Platform,
}

impl fmt::Display for QuitReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Shortcut => "shortcut",
            Self::Tray => "tray",
            Self::Signal => "signal",
            Self::LastWindowClosed => "last_window_closed",
            Self::EngineFailed => "engine_failed",
            Self::NoWindow => "no_window",
            Self::Update => "update",
            Self::Restore => "restore",
            Self::Platform => "platform",
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum AtLaunch {
    Window,
    /// Launch hidden in the background without opening a window.
    NoWindow,
}

/// Chooses whether to open a window at launch.
/// Hidden launches (`--background` or login launches) skip the window only when the app can
/// keep running without windows ([`Quit::last_window_gone`]); unusable engines open a window to show the error.
pub fn at_launch(hidden: bool, keep_running: bool, engine_usable: bool) -> AtLaunch {
    if hidden && runs_on(keep_running, engine_usable) {
        AtLaunch::NoWindow
    } else {
        AtLaunch::Window
    }
}

/// Returns `true` when background residency is enabled and the engine is usable (not failed or shut down).
fn runs_on(keep_running: bool, engine_usable: bool) -> bool {
    keep_running && engine_usable
}

/// Tracks application shutdown progress on the main UI thread.
/// `T` is an optional follow-up action executed after the engine closes ([`Quit::ask_then`]).
#[derive(Debug)]
pub struct Quit<T> {
    state: State,
    then: Option<T>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Running,
    /// Waiting for open composers to save and close.
    Closing(QuitReason),
    /// Shutdown committed; closing remaining windows and engine.
    Exiting(QuitReason),
}

/// Next action directed by [`Quit`].
#[derive(Debug, PartialEq, Eq)]
pub enum Step<T> {
    /// Take no action because a quit is already in progress or the app keeps running.
    Nothing,
    /// Prompt every open composer to save and close, then report the result to [`Quit::composers_closed`].
    CloseComposers,
    /// Shut down windows and engine for `reason`, run `then`, and exit.
    Exit { reason: QuitReason, then: Option<T> },
    /// Cancel shutdown (including OS logout requests) because a composer stayed open to fix an
    /// address or retry a failed save.
    CallOff(QuitReason),
    /// Terminate immediately on a second OS signal without waiting for composers.
    EndNow,
    /// Keep running in the background until activated by the tray, a notification, or a new launch.
    RunOn,
}

impl<T> Default for Quit<T> {
    fn default() -> Self {
        Self {
            state: State::Running,
            then: None,
        }
    }
}

impl<T> Quit<T> {
    /// Returns the active quit reason once shutdown begins.
    pub fn reason(&self) -> Option<QuitReason> {
        match self.state {
            State::Running => None,
            State::Closing(reason) | State::Exiting(reason) => Some(reason),
        }
    }

    /// Starts quitting for `reason` after open composers save and close.
    pub fn ask(&mut self, reason: QuitReason) -> Step<T> {
        self.ask_then(reason, None)
    }

    /// Starts quitting for `reason` and schedules `then` after the engine closes.
    /// Drops `then` and returns [`Step::Nothing`] if a quit is already in progress.
    pub fn ask_then(&mut self, reason: QuitReason, then: Option<T>) -> Step<T> {
        if self.state != State::Running {
            return Step::Nothing;
        }
        self.state = State::Closing(reason);
        self.then = then;
        Step::CloseComposers
    }

    /// Advances shutdown after composers finish closing (`all == true`) or cancels it if any stayed open.
    pub fn composers_closed(&mut self, all: bool) -> Step<T> {
        let State::Closing(reason) = self.state else {
            return Step::Nothing;
        };
        if all {
            self.exit(reason)
        } else {
            self.state = State::Running;
            self.then = None;
            Step::CallOff(reason)
        }
    }

    /// Handles `SIGHUP`, `SIGINT`, or `SIGTERM`.
    /// The first signal triggers a graceful quit so composers save; a second signal exits immediately.
    pub fn signal(&mut self) -> Step<T> {
        match self.state {
            State::Running => self.ask(QuitReason::Signal),
            State::Closing(reason) | State::Exiting(reason) => {
                self.state = State::Exiting(reason);
                self.then = None;
                Step::EndNow
            }
        }
    }

    /// Handles the last window closing by keeping the app running if enabled, or exiting otherwise.
    pub fn last_window_gone(&mut self, keep_running: bool, engine_usable: bool) -> Step<T> {
        if self.state != State::Running {
            Step::Nothing
        } else if runs_on(keep_running, engine_usable) {
            Step::RunOn
        } else if engine_usable {
            self.exit(QuitReason::LastWindowClosed)
        } else {
            self.exit(QuitReason::EngineFailed)
        }
    }

    /// Exits immediately when the main window cannot open because no fallback window exists.
    pub fn no_window(&mut self) -> Step<T> {
        if self.state == State::Running {
            self.exit(QuitReason::NoWindow)
        } else {
            Step::Nothing
        }
    }

    fn exit(&mut self, reason: QuitReason) -> Step<T> {
        self.state = State::Exiting(reason);
        Step::Exit {
            reason,
            then: self.then.take(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Q = Quit<&'static str>;

    fn exit(reason: QuitReason) -> Step<&'static str> {
        Step::Exit { reason, then: None }
    }

    #[test]
    fn a_quit_waits_for_the_composers_and_runs_what_it_was_for() {
        let mut quit = Q::default();
        assert_eq!(
            quit.ask_then(QuitReason::Update, Some("restart")),
            Step::CloseComposers
        );
        assert_eq!(quit.reason(), Some(QuitReason::Update));
        // A second quit request while closing preserves the original reason and `then` action.
        assert_eq!(
            quit.ask_then(QuitReason::Tray, Some("other")),
            Step::Nothing
        );
        assert_eq!(
            quit.composers_closed(true),
            Step::Exit {
                reason: QuitReason::Update,
                then: Some("restart")
            }
        );
        assert_eq!(quit.composers_closed(true), Step::Nothing);
    }

    #[test]
    fn a_composer_that_stays_open_calls_the_quit_off() {
        let mut quit = Q::default();
        quit.ask_then(QuitReason::Update, Some("restart"));
        assert_eq!(
            quit.composers_closed(false),
            Step::CallOff(QuitReason::Update)
        );
        assert_eq!(quit.reason(), None);
        // A subsequent quit starts fresh without the canceled `then` action.
        assert_eq!(quit.ask(QuitReason::Shortcut), Step::CloseComposers);
        assert_eq!(quit.composers_closed(true), exit(QuitReason::Shortcut));
    }

    #[test]
    fn a_second_signal_ends_the_app_at_once() {
        let mut quit = Q::default();
        assert_eq!(quit.signal(), Step::CloseComposers);
        assert_eq!(quit.reason(), Some(QuitReason::Signal));
        assert_eq!(quit.signal(), Step::EndNow);

        let mut quit = Q::default();
        quit.ask_then(QuitReason::Update, Some("restart"));
        assert_eq!(quit.signal(), Step::EndNow);
        // Late composer completion has no effect after an immediate exit.
        assert_eq!(quit.composers_closed(true), Step::Nothing);
        assert_eq!(quit.reason(), Some(QuitReason::Update));
    }

    #[test]
    fn closing_the_last_window_keeps_the_engine_running_if_asked() {
        assert_eq!(Q::default().last_window_gone(true, true), Step::RunOn);
        assert_eq!(
            Q::default().last_window_gone(false, true),
            exit(QuitReason::LastWindowClosed)
        );
    }

    #[test]
    fn a_failed_engine_ends_the_app_with_its_last_window() {
        assert_eq!(
            Q::default().last_window_gone(true, false),
            exit(QuitReason::EngineFailed)
        );
    }

    #[test]
    fn the_last_window_gone_while_quitting_is_the_quit_s() {
        let mut quit = Q::default();
        quit.ask(QuitReason::Shortcut);
        assert_eq!(quit.last_window_gone(false, true), Step::Nothing);
        assert_eq!(quit.no_window(), Step::Nothing);
    }

    #[test]
    fn an_app_given_no_window_quits() {
        let mut quit = Q::default();
        assert_eq!(quit.no_window(), exit(QuitReason::NoWindow));
        assert_eq!(quit.reason(), Some(QuitReason::NoWindow));
    }

    #[test]
    fn a_launch_without_a_window_needs_keep_running_and_an_engine() {
        assert_eq!(at_launch(true, true, true), AtLaunch::NoWindow);
        assert_eq!(at_launch(false, true, true), AtLaunch::Window);
        // Background launch must still show a window when closing it would quit the app.
        assert_eq!(at_launch(true, false, true), AtLaunch::Window);
        assert_eq!(at_launch(true, true, false), AtLaunch::Window);
    }
}
