//! Windows launch-at-login integration via the current-user `Run` registry key.
//!
//! - Stores `"<catmail-gui.exe>" --background` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, keyed by `APP_ID`.
//! - Windows Settings and Task Manager track user overrides in `...\Explorer\StartupApproved\Run`
//!   using a binary marker whose first byte is odd when disabled.
//! - Disabled entries read as [`State::NeedsApproval`], and enabling opens Windows Startup Apps
//!   because only the user can re-enable them there.
//! - Missing or unrecognized approval markers default to approved.

use std::io;
use std::path::Path;

use crate::system::registry::{delete_value, read_binary, read_string, write_string};

use super::{Error, State};

/// Registry subkey storing per-user startup commands.
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Registry subkey storing Settings and Task Manager startup-approval markers.
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
/// Maximum command length supported by the Windows `Run` registry key, in UTF-16 code units.
const MAX_COMMAND: usize = 260;

/// Registry paths under `HKEY_CURRENT_USER` (`RUN` and `APPROVED` in production, or test keys).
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

/// Always returns `false` because Windows login launches pass `--background`.
pub fn launched_at_login() -> bool {
    false
}

/// Opens Windows Settings › Apps › Startup so the user can re-enable the entry.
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

    /// Removes both the `Run` value and its `StartupApproved` marker.
    fn forget(&self) -> io::Result<()> {
        delete_value(self.run, crate::APP_ID)?;
        delete_value(self.approved, crate::APP_ID)
    }

    fn set(&self, on: bool, exe: &Path) -> io::Result<()> {
        if !on {
            return delete_value(self.run, crate::APP_ID);
        }
        let command = command(exe)?;
        // Skip rewriting an identical command so a startup-launched instance avoids touching the key.
        if read_string(self.run, crate::APP_ID)?.as_deref() != Some(command.as_str()) {
            write_string(self.run, crate::APP_ID, &command)?;
        }
        Ok(())
    }
}

/// Derives the autostart state from the `Run` value `command` and its `StartupApproved` `mark`.
fn state_of(command: Option<&str>, mark: Option<&[u8]>) -> State {
    match (command, mark) {
        (None, _) => State::Off,
        // Settings and Task Manager write an odd first byte (such as `03` or `07`) when disabled,
        // and an even byte (such as `02` or `06`) when enabled.
        (Some(_), Some([first, ..])) if first & 1 == 1 => State::NeedsApproval,
        (Some(_), _) => State::On,
    }
}

/// Formats the quoted `Run` command for `exe`, rejecting non-UTF-8 paths and commands exceeding [`MAX_COMMAND`].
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

    /// Isolated registry keys replacing [`RUN`] and [`APPROVED`] in tests.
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
        // Disabling an already disabled entry succeeds.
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
        // Toggling off and back on preserves the user's disabled approval marker in Settings.
        keys.set(false, exe).unwrap();
        keys.set(true, exe).unwrap();
        assert_eq!(keys.state().unwrap(), State::NeedsApproval);
        keys.forget().unwrap();
        assert_eq!(read_binary(&test.approved, crate::APP_ID).unwrap(), None);
        assert_eq!(keys.state().unwrap(), State::Off);
        // Forgetting a missing entry succeeds.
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
