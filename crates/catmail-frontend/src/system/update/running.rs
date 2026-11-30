//! The other processes run from the app's directory: Velopack's `Update.exe` stops every
//! one of them, without asking, before it installs. The app's single instance is one
//! per data directory, so another data directory's app (`CATMAIL_DATA_DIR`) runs from
//! the same installation, composers open, unless this says so first.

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

/// Whether a process other than this one runs an executable in `dir`. One that can't be
/// asked (another user's, a protected one) isn't the app's: the app runs as the user.
pub fn others_in(dir: &Path) -> std::io::Result<bool> {
    let me = std::process::id();
    let dir = fold(dir.as_os_str());
    // SAFETY: a snapshot of the processes, closed by `Handle`.
    let snapshot = Handle(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }?);
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: a snapshot of processes, and an entry of the size it says.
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
        // SAFETY: as above.
        next = unsafe { Process32NextW(snapshot.0, &mut entry) };
    }
    Ok(false)
}

/// The full path of process `pid`'s executable, if it can be asked.
fn image(pid: u32) -> Option<OsString> {
    // SAFETY: only queried, and closed by `Handle`.
    let process =
        Handle(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?);
    let mut path = vec![0_u16; 32 * 1024];
    let mut len = path.len() as u32;
    // SAFETY: a buffer of `len` characters, which the call sets to what it wrote.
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

/// A path as Windows compares them: case doesn't count.
fn fold(path: &std::ffi::OsStr) -> String {
    path.to_string_lossy().to_lowercase()
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: a handle of ours, closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::*;

    /// The other process: this test binary again, until its input ends.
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
        // Not this one's: the other directory has no process of it.
        assert!(!others_in(&dir.join("elsewhere")).unwrap());
        drop(other.stdin.take());
        other.wait().unwrap();
        assert!(!others_in(dir).unwrap());
    }
}
