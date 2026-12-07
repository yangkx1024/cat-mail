//! Linux XDG autostart implementation (`$XDG_CONFIG_HOME/autostart/net.yangkx.catmail.desktop`).
//!
//! - Desktop environments launch the entry at login with `--background` and expose it in autostart settings.
//! - The desktop entry file is the source of truth: entries disabled by the desktop (`Hidden=true`
//!   or `X-GNOME-Autostart-enabled=false`) read as off, and enabling rewrites the file for the current executable.
//! - Inside Flatpak, requests delegate to [`portal`] because the sandbox cannot write to the host autostart directory.

use std::io;
use std::path::{Path, PathBuf};

use super::{Error, State, portal};

/// Desktop entry `Name` shown in the desktop environment's autostart settings.
const NAME: &str = "catmail";

pub fn available(config: Option<&Path>) -> bool {
    if crate::in_flatpak() {
        return portal::available(config);
    }
    entry_path().is_some()
}

pub fn state(config: Option<&Path>) -> State {
    if crate::in_flatpak() {
        return portal::state(config);
    }
    entry_path().map_or(State::Off, |path| state_of(&path))
}

pub fn set(config: Option<&Path>, on: bool) -> (State, Result<(), Error>) {
    if crate::in_flatpak() {
        return portal::set(config, on);
    }
    let Some(path) = entry_path() else {
        let why = Error("There's no configuration folder to put the autostart entry in.".into());
        return (State::Off, Err(why));
    };
    let done = if on {
        std::env::current_exe().and_then(|exe| enable(&path, &exe))
    } else {
        crate::fs::remove_if_present(&path)
    };
    let done = done.map_err(|e| {
        tracing::warn!(on, error = %e, path = %path.display(), "couldn't change the autostart entry");
        Error(e.to_string())
    });
    (state_of(&path), done)
}

pub fn launched_at_login() -> bool {
    false
}

/// Returns `$XDG_CONFIG_HOME/autostart/<app id>.desktop`, matching the path written by the portal.
fn entry_path() -> Option<PathBuf> {
    let dirs = directories::BaseDirs::new()?;
    let name = format!("{}.desktop", crate::APP_ID);
    Some(dirs.config_dir().join("autostart").join(name))
}

/// Returns `On` if the desktop entry exists and has not been disabled in desktop settings.
fn state_of(path: &Path) -> State {
    match std::fs::read(path) {
        Ok(bytes) if enabled(&String::from_utf8_lossy(&bytes)) => State::On,
        Ok(_) => State::Off,
        Err(e) => {
            if e.kind() != io::ErrorKind::NotFound {
                tracing::warn!(error = %e, path = %path.display(), "couldn't read the autostart entry");
            }
            State::Off
        }
    }
}

/// Writes a fresh autostart desktop entry for `exe`, overwriting any existing or desktop-disabled entry.
fn enable(path: &Path, exe: &Path) -> io::Result<()> {
    crate::fs::write_atomically(path, entry(exe)?.as_bytes())
}

/// Builds desktop entry contents that start `exe` with `--background`; `TryExec` lets the desktop
/// ignore stale executable paths.
fn entry(exe: &Path) -> io::Result<String> {
    let exe = exe
        .to_str()
        .filter(|exe| !exe.contains(char::is_control))
        .ok_or_else(|| {
            let why = format!("an autostart entry can't start {}", exe.display());
            io::Error::new(io::ErrorKind::InvalidInput, why)
        })?;
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName={NAME}\nExec={} --background\nTryExec={}\n\
         Icon={}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
        string(&quoted(exe)),
        string(exe),
        crate::APP_ID,
    ))
}

/// Quotes an `Exec` argument per the Desktop Entry specification, escaping `"`, `` ` ``, `$`, `\`
/// and doubling `%`.
fn quoted(arg: &str) -> String {
    let mut out = String::from("\"");
    for c in arg.chars() {
        match c {
            '"' | '`' | '$' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Escapes backslashes in a desktop entry string value (applied to `Exec` arguments after quoting,
/// doubling backslashes again).
fn string(value: &str) -> String {
    value.replace('\\', "\\\\")
}

/// Returns `true` if `text` is enabled: neither `Hidden=true` nor `X-GNOME-Autostart-enabled=false`
/// in `[Desktop Entry]`. Later keys override earlier ones, matching GLib.
fn enabled(text: &str) -> bool {
    let mut group = "";
    let (mut hidden, mut on) = (false, true);
    for line in text.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            group = name;
        } else if group == "Desktop Entry"
            && let Some((key, value)) = line.split_once('=')
        {
            match key.trim_end() {
                "Hidden" => hidden = value.trim_start() == "true",
                "X-GNOME-Autostart-enabled" => on = value.trim_start() != "false",
                _ => {}
            }
        }
    }
    !hidden && on
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_entry_quotes_the_program_as_the_specification_asks() {
        let text = entry(Path::new("/opt/with space/catmail-gui")).unwrap();
        assert_eq!(
            text,
            format!(
                "[Desktop Entry]\nType=Application\nName=catmail\n\
                 Exec=\"/opt/with space/catmail-gui\" --background\n\
                 TryExec=/opt/with space/catmail-gui\nIcon={}\nTerminal=false\n\
                 X-GNOME-Autostart-enabled=true\n",
                crate::APP_ID
            )
        );
        // Quoting followed by desktop-string escaping doubles backslashes to four.
        let text = entry(Path::new(r#"/a "b" $c 100%/d\e"#)).unwrap();
        assert!(
            text.contains(r#"Exec="/a \\"b\\" \\$c 100%%/d\\\\e" --background"#),
            "{text}"
        );
        assert!(text.contains(r#"TryExec=/a "b" $c 100%/d\\e"#), "{text}");
        assert!(entry(Path::new("/a\nb")).is_err());
    }

    #[test]
    fn the_entry_is_the_setting() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(format!("{}.desktop", crate::APP_ID));
        let exe = Path::new("/opt/catmail/catmail-gui");
        assert_eq!(state_of(&path), State::Off);
        enable(&path, exe).unwrap();
        assert_eq!(state_of(&path), State::On);

        // Desktop settings disable the entry; keys in other groups have no effect.
        let ours = std::fs::read_to_string(&path).unwrap();
        for off in [
            "Hidden=true",
            "X-GNOME-Autostart-enabled=false",
            "X-GNOME-Autostart-enabled = false",
        ] {
            std::fs::write(&path, format!("{ours}{off}\n")).unwrap();
            assert_eq!(state_of(&path), State::Off, "{off}");
        }
        std::fs::write(&path, format!("{ours}[Desktop Action x]\nHidden=true\n")).unwrap();
        assert_eq!(state_of(&path), State::On);

        // Re-enabling rewrites the entry cleanly and overwrites copies from other executables.
        std::fs::write(&path, format!("{ours}Hidden=true\n")).unwrap();
        enable(&path, exe).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), ours);
        enable(&path, Path::new("/elsewhere/catmail-gui")).unwrap();
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("/elsewhere/")
        );

        crate::fs::remove_if_present(&path).unwrap();
        assert!(!path.exists());
        assert_eq!(state_of(&path), State::Off);
    }
}
