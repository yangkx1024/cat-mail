//! Whether the app opens a window at launch, what it does once its last window is gone,
//! and how it quits ([`Quit`]): the decisions of running without a window ("Keep running
//! after the window is closed") and of quitting, which the app carries out. See
//! docs/architecture/background.md.

use std::fmt;

/// Why the app quits. Said in the log, where an app that was killed or crashed just stops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuitReason {
    /// The Quit action (Ctrl Q).
    Shortcut,
    Tray,
    /// SIGINT, SIGTERM or SIGHUP; on Windows, a console event.
    Signal,
    LastWindowClosed,
    /// The data directory couldn't be opened, and the window that said so was closed.
    EngineFailed,
    /// The main window couldn't be opened: the platform gives the app no window.
    NoWindow,
    /// To start the update installed (the Flatpak's).
    Update,
    /// To open the data directory again with the backup just read in its place.
    Restore,
    /// Not by the app: the platform's own Quit (macOS's app menu or Dock).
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
    /// No window: the app runs as it does once its last window is closed.
    NoWindow,
}

/// A launch that asks for no window (`--background`, or the login's) gets none, if the
/// app would run on once its last window closed ([`Quit::last_window_gone`]): a failed
/// engine leaves the window to say why.
pub fn at_launch(hidden: bool, keep_running: bool, engine_usable: bool) -> AtLaunch {
    if hidden && runs_on(keep_running, engine_usable) {
        AtLaunch::NoWindow
    } else {
        AtLaunch::Window
    }
}

/// Whether the app runs on with no window: with `keep_running` on, unless the engine has
/// nothing to run, as it couldn't be opened or has been shut down (`engine_usable` false;
/// one still opening is usable).
fn runs_on(keep_running: bool, engine_usable: bool) -> bool {
    keep_running && engine_usable
}

/// How far the app is in quitting: what it does on each ask to quit, and once its last
/// window is gone. One for the app, on the thread its windows are on; `T` is what a quit
/// runs once the engine has closed ([`Quit::ask_then`]).
#[derive(Debug)]
pub struct Quit<T> {
    state: State,
    then: Option<T>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Running,
    /// The composers are asked to close, saving first.
    Closing(QuitReason),
    /// Sure to quit.
    Exiting(QuitReason),
}

/// What the app does next, as [`Quit`] says.
#[derive(Debug, PartialEq, Eq)]
pub enum Step<T> {
    /// Nothing: the quit asked for is on its way already, or the app runs.
    Nothing,
    /// Ask every composer to close once it has saved what it holds, and tell
    /// [`Quit::composers_closed`] how that went.
    CloseComposers,
    /// Quit now for `reason`: the windows close, the engine shuts down, then `then` runs,
    /// and the app ends.
    Exit { reason: QuitReason, then: Option<T> },
    /// A composer stayed open (an address to correct, a save that failed), and so does
    /// the app: the quit is called off, as is the platform's request (a logout).
    CallOff(QuitReason),
    /// End at once, without waiting for the composers: a second signal.
    EndNow,
    /// Run on with no window, until the tray, a notification or another launch shows one.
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
    /// Why the app quits, once a quit was asked for and not called off.
    pub fn reason(&self) -> Option<QuitReason> {
        match self.state {
            State::Running => None,
            State::Closing(reason) | State::Exiting(reason) => Some(reason),
        }
    }

    /// Quit for `reason`, once every composer has saved what it holds and closed.
    pub fn ask(&mut self, reason: QuitReason) -> Step<T> {
        self.ask_then(reason, None)
    }

    /// [`Quit::ask`], and `then` once the engine has closed: unless the quit is called
    /// off or cut short (a second signal, the platform ending the app). Nothing, `then`
    /// dropped, if the app is quitting already.
    pub fn ask_then(&mut self, reason: QuitReason, then: Option<T>) -> Step<T> {
        if self.state != State::Running {
            return Step::Nothing;
        }
        self.state = State::Closing(reason);
        self.then = then;
        Step::CloseComposers
    }

    /// The composers asked to close have, `all` of them, or one stayed open.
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

    /// SIGHUP, SIGINT or SIGTERM: quits as Ctrl+Q does, so that the composers save first
    /// and the engine shuts down rather than being cut off. Another, while quitting,
    /// doesn't wait.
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

    /// The last window is gone: the app quits, or runs on (`runs_on`). While quitting,
    /// the quit sees to it.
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

    /// The main window couldn't be opened, and no other is: the platform gives the app no
    /// window, now or later, so running on would leave nothing to bring back.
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
        // Asked again meanwhile: the first goes on, and its `then` with it.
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
        // The next quit is asked anew, without the last one's `then`.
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
        // Cut short: the composers closing after all changes nothing.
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
        // Closing the window would quit: one that never opened would leave nothing.
        assert_eq!(at_launch(true, false, true), AtLaunch::Window);
        assert_eq!(at_launch(true, true, false), AtLaunch::Window);
    }
}
