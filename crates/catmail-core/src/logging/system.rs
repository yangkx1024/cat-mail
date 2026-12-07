//! Non-identifying host environment details for startup logs (OS version, kernel,
//! desktop session, and locale). Reads OS release files directly without spawning
//! subprocesses, except `cmd /c ver` on Windows.

/// Returns the OS name and version (such as `"NixOS 26.05 (Zen)"`, `"macOS 26.1 (25B78)"`,
/// or `"Microsoft Windows [Version 10.0.26100.4652]"`).
// Windows returns early inside the `#[cfg(windows)]` block.
#[cfg_attr(windows, allow(unreachable_code))]
pub(crate) fn os() -> Option<String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // Suppress console window flash when invoked from a GUI subsystem process.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let output = std::process::Command::new("cmd")
            .args(["/c", "ver"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        return (!version.is_empty()).then_some(version);
    }
    if cfg!(target_os = "macos") {
        let plist =
            std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist").ok()?;
        let version = plist_string(&plist, "ProductVersion")?;
        return Some(match plist_string(&plist, "ProductBuildVersion") {
            Some(build) => format!("macOS {version} ({build})"),
            None => format!("macOS {version}"),
        });
    }
    // Check `/etc/os-release` first, then systemd's fallback `/usr/lib/os-release`.
    let release = std::fs::read_to_string("/etc/os-release")
        .or_else(|_| std::fs::read_to_string("/usr/lib/os-release"))
        .ok()?;
    os_release_name(&release)
}

/// Returns the Linux kernel release string, or `None` on other operating systems.
pub(crate) fn kernel() -> Option<String> {
    let release = std::fs::read_to_string("/proc/sys/kernel/osrelease").ok()?;
    Some(release.trim().to_owned())
}

/// Returns the active graphical session type and desktop environment on Linux/FreeBSD.
pub(crate) fn session() -> Option<String> {
    if !cfg!(any(target_os = "linux", target_os = "freebsd")) {
        return None;
    }
    let var = |name| std::env::var(name).ok().filter(|v| !v.is_empty());
    match (var("XDG_SESSION_TYPE"), var("XDG_CURRENT_DESKTOP")) {
        (None, None) => None,
        (kind, desktop) => Some(format!(
            "{} {}",
            kind.as_deref().unwrap_or("unknown"),
            desktop.as_deref().unwrap_or("unknown")
        )),
    }
}

/// Returns the active message locale from `LC_ALL`, `LC_MESSAGES`, or `LANG`.
pub(crate) fn locale() -> Option<String> {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()))
}

/// Extracts `PRETTY_NAME` (or `NAME` + `VERSION_ID`) from an `os-release` file.
fn os_release_name(release: &str) -> Option<String> {
    let field = |key: &str| {
        release.lines().find_map(|line| {
            let value = line.strip_prefix(key)?.strip_prefix('=')?;
            let value = value.trim().trim_matches(|c| c == '"' || c == '\'');
            (!value.is_empty()).then(|| value.to_owned())
        })
    };
    field("PRETTY_NAME").or_else(|| match (field("NAME"), field("VERSION_ID")) {
        (Some(name), Some(version)) => Some(format!("{name} {version}")),
        (name, _) => name,
    })
}

/// Extracts the `<string>` value following `<key>{key}</key>` in a macOS plist.
fn plist_string(plist: &str, key: &str) -> Option<String> {
    let after = plist.split_once(&format!("<key>{key}</key>"))?.1;
    let value = after.trim_start().strip_prefix("<string>")?;
    Some(value.split_once("</string>")?.0.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_system_from_os_release() {
        let release = "NAME=NixOS\nID=nixos\nVERSION_ID=\"26.05\"\n\
                       PRETTY_NAME=\"NixOS 26.05 (Zen)\"\n";
        assert_eq!(
            os_release_name(release).as_deref(),
            Some("NixOS 26.05 (Zen)")
        );
        let bare = "NAME='Some Linux'\nVERSION_ID=3\n";
        assert_eq!(os_release_name(bare).as_deref(), Some("Some Linux 3"));
        assert_eq!(os_release_name("ID=x\n"), None);
    }

    #[test]
    fn reads_the_macos_version_from_its_property_list() {
        let plist = "<dict>\n\t<key>ProductBuildVersion</key>\n\t<string>25B78</string>\n\
                     \t<key>ProductVersion</key>\n\t<string>26.1</string>\n</dict>";
        assert_eq!(
            plist_string(plist, "ProductVersion").as_deref(),
            Some("26.1")
        );
        assert_eq!(
            plist_string(plist, "ProductBuildVersion").as_deref(),
            Some("25B78")
        );
        assert_eq!(plist_string(plist, "Missing"), None);
    }
}
