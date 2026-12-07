//! Detects other running instances from the same Windows installation directory.
//!
//! Velopack's `Update.exe` terminates all processes running from the installation directory
//! before applying an update. Checking first prevents silently killing another profile's
//! instance (`CATMAIL_DATA_DIR`) while it has unsaved composers open.

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt as _;
use std::path::Path;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::core::PWSTR;

/// Returns `true` if another process is running an executable inside `dir`.
/// Inaccessible processes (protected or other users') are ignored because catmail runs as the current user.
pub fn others_in(dir: &Path) -> std::io::Result<bool> {
    let me = std::process::id();
    let dir = fold(dir.as_os_str());
    // SAFETY: Tool Help snapshot handle is closed on drop via `Handle`.
    let snapshot = Handle(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }?);
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: `dwSize` matches `PROCESSENTRY32W` and `snapshot.0` is a valid snapshot handle.
    let mut next = unsafe { Process32FirstW(snapshot.0, &mut entry) };
    while next.is_ok() {
        let pid = entry.th32ProcessID;
        if pid != me
            && pid != 0
            && let Some(exe) = image(pid)
            && Path::new(&exe)
                .parent()
                .is_some_and(|parent| fold(parent.as_os_str()) == dir)
        {
            return Ok(true);
        }
        // SAFETY: Same invariants as `Process32FirstW`.
        next = unsafe { Process32NextW(snapshot.0, &mut entry) };
    }
    Ok(false)
}

/// Returns the full executable path of process `pid`, or `None` if access is denied.
fn image(pid: u32) -> Option<OsString> {
    // SAFETY: Handle requests query-only access and closes on drop via `Handle`.
    let process =
        Handle(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?);
    let mut path = vec![0_u16; 32 * 1024];
    let mut len = path.len() as u32;
    // SAFETY: `path` holds `len` UTF-16 code units and `QueryFullProcessImageNameW` updates `len`.
    unsafe {
        QueryFullProcessImageNameW(
            process.0,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        )
    }
    .ok()?;
    Some(OsString::from_wide(&path[..len as usize]))
}

/// Normalizes a path for case-insensitive Windows comparison.
fn fold(path: &std::ffi::OsStr) -> String {
    path.to_string_lossy().to_lowercase()
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a valid handle owned exclusively by this struct and closed once on drop.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::*;

    /// Helper child process that blocks until stdin closes.
    #[test]
    #[ignore = "run by another_process_from_the_directory_is_seen, as the other process"]
    fn waits_for_its_input_to_end() {
        let _ = std::io::stdin().read_to_end(&mut Vec::new());
    }

    #[test]
    fn another_process_from_the_directory_is_seen() {
        let exe = std::env::current_exe().unwrap();
        let dir = exe.parent().unwrap();
        let mut other = Command::new(&exe)
            .args([
                "--ignored",
                "--exact",
                "system::update::running::tests::waits_for_its_input_to_end",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let started = Instant::now();
        while !others_in(dir).unwrap() {
            assert!(started.elapsed() < Duration::from_secs(30), "never seen");
            std::thread::sleep(Duration::from_millis(50));
        }
        // Processes in another directory do not match.
        assert!(!others_in(&dir.join("elsewhere")).unwrap());
        drop(other.stdin.take());
        other.wait().unwrap();
        assert!(!others_in(dir).unwrap());
    }
}
