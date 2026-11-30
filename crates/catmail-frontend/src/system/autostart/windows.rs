//! Opening at login on Windows: a value of `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
//! named by the app id, `"<catmail-gui.exe>" --background`, which Windows starts when the
//! user logs in, and Settings › Apps › Startup and Task Manager's Startup tab list. The
//! value is the setting, the app's whichever copy wrote it, as on Linux: turning it on
//! writes it again for this executable.
//!
//! Turned off in Settings or Task Manager, the value stays and is marked in
//! `...\Explorer\StartupApproved\Run` (a binary value of the same name whose first byte is
//! odd). Only the user turns it back on there, so that reads as [`State::NeedsApproval`], as
//! a login item turned off in System Settings on macOS, and turning it on opens Settings'
//! list. The mark's format isn't documented: one missing or of a form not known reads as
//! approved.

use std::io;
use std::path::Path;

use crate::system::registry::{delete_value, read_binary, read_string, write_string};

use super::{Error, State};

/// The programs Windows starts at the user's login.
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Where Settings and Task Manager mark the ones the user turned off.
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
/// The longest command a `Run` value holds, in characters.
const MAX_COMMAND: usize = 260;

/// The keys, under `HKEY_CURRENT_USER`: [`RUN`] and [`APPROVED`], or a test's own.
struct Keys<'a> {
    run: &'a str,
    approved: &'a str,
}

const KEYS: Keys = Keys {
    run: RUN,
    approved: APPROVED,
};

pub fn available(_config: Option<&Path>) -> bool {
    std::env::current_exe().is_ok()
}

pub fn state(_config: Option<&Path>) -> State {
    now()
}

fn now() -> State {
    KEYS.state().unwrap_or_else(|e| {
        tracing::warn!(error = %e, "couldn't read whether the app opens at login");
        State::Off
    })
}

pub fn set(_config: Option<&Path>, on: bool) -> (State, Result<(), Error>) {
    let done = std::env::current_exe().and_then(|exe| KEYS.set(on, &exe));
    let done = done.map_err(|e| {
        tracing::warn!(on, error = %e, "couldn't change opening at login");
        Error(e.to_string())
    });
    let state = now();
    if on && state == State::NeedsApproval {
        open_startup_apps();
    }
    (state, done)
}

pub fn forget() -> Result<(), Error> {
    KEYS.forget().map_err(|e| Error(e.to_string()))
}

/// The login's launch says `--background`.
pub fn launched_at_login() -> bool {
    false
}

/// Settings › Apps › Startup, where the user turns the app back on.
fn open_startup_apps() {
    let opened = std::process::Command::new("explorer.exe")
        .arg("ms-settings:startupapps")
        .spawn();
    if let Err(e) = opened {
        tracing::warn!(error = %e, "couldn't open Settings' startup apps");
    }
}

impl Keys<'_> {
    fn state(&self) -> io::Result<State> {
        let command = read_string(self.run, crate::APP_ID)?;
        let mark = read_binary(self.approved, crate::APP_ID)?;
        Ok(state_of(command.as_deref(), mark.as_deref()))
    }

    /// The value and its mark, both gone.
    fn forget(&self) -> io::Result<()> {
        delete_value(self.run, crate::APP_ID)?;
        delete_value(self.approved, crate::APP_ID)
    }

    fn set(&self, on: bool, exe: &Path) -> io::Result<()> {
        if !on {
            return delete_value(self.run, crate::APP_ID);
        }
        let command = command(exe)?;
        // Not written again as it is: a program the key started shouldn't write to it.
        if read_string(self.run, crate::APP_ID)?.as_deref() != Some(command.as_str()) {
            write_string(self.run, crate::APP_ID, &command)?;
        }
        Ok(())
    }
}

/// The state for the `Run` value `command` and its `StartupApproved` `mark`.
fn state_of(command: Option<&str>, mark: Option<&[u8]>) -> State {
    match (command, mark) {
        (None, _) => State::Off,
        // Odd first bytes (`03`, `07`) are what Settings and Task Manager write for an app
        // turned off; even ones (`02`, `06`) for one turned on.
        (Some(_), Some([first, ..])) if first & 1 == 1 => State::NeedsApproval,
        (Some(_), _) => State::On,
    }
}

/// The `Run` command that starts `exe` without a window: its path, quoted. A path that
/// isn't Unicode (an unpaired surrogate, which Windows allows) is refused: written as text,
/// it would name another file.
fn command(exe: &Path) -> io::Result<String> {
    let exe = exe.to_str().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "the app's path isn't Unicode")
    })?;
    let command = format!("\"{exe}\" --background");
    if command.encode_utf16().count() > MAX_COMMAND {
        let why = format!("the app's path is over {MAX_COMMAND} characters");
        return Err(io::Error::new(io::ErrorKind::InvalidInput, why));
    }
    Ok(command)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::system::registry::testing::TestKey;

    /// A test's own keys, in place of [`RUN`] and [`APPROVED`].
    struct TestKeys {
        key: TestKey,
        run: String,
        approved: String,
    }

    impl TestKeys {
        fn new(test: &str) -> Self {
            let key = TestKey::new(test);
            let (run, approved) = (key.under("Run"), key.under(r"StartupApproved\Run"));
            Self { key, run, approved }
        }

        fn keys(&self) -> Keys<'_> {
            Keys {
                run: &self.run,
                approved: &self.approved,
            }
        }

        fn mark(&self, first: u8) {
            let data = [first, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            self.key
                .write_binary(r"StartupApproved\Run", crate::APP_ID, &data);
        }
    }

    #[test]
    fn the_value_starts_the_app_without_a_window_until_turned_off() {
        let test = TestKeys::new("on-off");
        let keys = test.keys();
        let exe = PathBuf::from(r"C:\Program Files\catmail\catmail-gui.exe");
        assert_eq!(keys.state().unwrap(), State::Off);
        keys.set(true, &exe).unwrap();
        assert_eq!(keys.state().unwrap(), State::On);
        let command = read_string(&test.run, crate::APP_ID).unwrap();
        assert_eq!(
            command.as_deref(),
            Some(r#""C:\Program Files\catmail\catmail-gui.exe" --background"#)
        );
        keys.set(false, &exe).unwrap();
        assert_eq!(keys.state().unwrap(), State::Off);
        // Off twice is off.
        keys.set(false, &exe).unwrap();
    }

    #[test]
    fn turned_off_in_settings_it_needs_the_user_there() {
        let test = TestKeys::new("approval");
        let keys = test.keys();
        keys.set(true, Path::new(r"C:\catmail-gui.exe")).unwrap();
        test.mark(0x03);
        assert_eq!(keys.state().unwrap(), State::NeedsApproval);
        test.mark(0x02);
        assert_eq!(keys.state().unwrap(), State::On);
    }

    #[test]
    fn forgetting_takes_the_mark_too_turning_off_keeps_it() {
        let test = TestKeys::new("forget");
        let keys = test.keys();
        let exe = Path::new(r"C:\catmail-gui.exe");
        keys.set(true, exe).unwrap();
        test.mark(0x03);
        // Turned off and on again here, it's still the user's to approve in Settings.
        keys.set(false, exe).unwrap();
        keys.set(true, exe).unwrap();
        assert_eq!(keys.state().unwrap(), State::NeedsApproval);
        keys.forget().unwrap();
        assert_eq!(read_binary(&test.approved, crate::APP_ID).unwrap(), None);
        assert_eq!(keys.state().unwrap(), State::Off);
        // Nothing left to forget is done.
        keys.forget().unwrap();
    }

    #[test]
    fn marks_read_as_settings_write_them() {
        assert_eq!(state_of(None, Some(&[3])), State::Off);
        assert_eq!(state_of(Some("x"), None), State::On);
        assert_eq!(state_of(Some("x"), Some(&[])), State::On);
        assert_eq!(state_of(Some("x"), Some(&[6, 0])), State::On);
        assert_eq!(state_of(Some("x"), Some(&[7, 0])), State::NeedsApproval);
    }

    #[test]
    fn a_path_too_long_for_the_key_is_refused() {
        let long = PathBuf::from(format!(r"C:\{}.exe", "a".repeat(250)));
        assert!(command(&long).is_err());
    }
}
