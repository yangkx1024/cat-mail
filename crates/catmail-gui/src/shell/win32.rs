//! The shell's main thread on Win32 (Windows): nsh's UI thread, whose message loop
//! `run_app` runs, with a hidden window of the shell's on it for the main thread's jobs,
//! which any thread can wake it with; Ctrl+Q, which nsh's Windows
//! backend has only on an application menu's Quit item (a menu bar); and the app's icon,
//! which nsh takes as a file ([`icon`], `catmail_frontend::system::app_icon`).

// Win32 is C: its windows are made and sent messages with `unsafe`.
#![allow(unsafe_code)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, HWND_MESSAGE, MSG, PM_REMOVE, PostMessageW,
    RegisterClassExW, SetWindowsHookExW, WH_GETMESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP,
    WM_KEYDOWN, WM_NULL, WNDCLASSEXW,
};
use windows::core::{HSTRING, PCWSTR, w};

use super::APP_NAME;

const CLASS: PCWSTR = w!("CatmailShell");

/// The shell's window has jobs for the main thread ([`JOBS`]).
const WM_JOBS: u32 = WM_APP + 1;

/// The shell's hidden window, for any thread to wake the main thread with (an `HWND` isn't
/// `Send`).
static SHELL: AtomicIsize = AtomicIsize::new(0);

fn shell_window() -> Option<HWND> {
    let hwnd = SHELL.load(Ordering::Acquire);
    (hwnd != 0).then_some(HWND(hwnd as *mut _))
}

/// What the main thread is asked to do, from any thread.
type Job = Box<dyn FnOnce() + Send>;

/// The jobs for the main thread, in order, and whether a message is on its way to run them.
/// Here rather than in the messages that wake it: any process may post the shell's window
/// a message, and a stray one finds nothing. Those asked before the window is there wait
/// for it ([`started`]).
struct Jobs {
    queue: Vec<Job>,
    posted: bool,
}

static JOBS: Mutex<Jobs> = Mutex::new(Jobs {
    queue: Vec::new(),
    posted: false,
});

/// Before nsh's `run_app`, on the first thread, which isn't the UI thread: Ctrl+C and
/// Ctrl+Break in a console quit.
pub fn launching() {
    super::quit_on_ctrlc("Ctrl+C or Ctrl+Break");
}

/// On nsh's UI thread, once its loop runs: the shell's window, which runs the jobs asked
/// for until now and from now on, and Ctrl+Q. Once, from the app's root.
pub fn started() {
    quit_on_ctrl_q();
    if let Err(e) = open_shell_window() {
        tracing::error!(error = %e, "couldn't make the shell's window; the tray and toasts can't reach the app");
        return;
    }
    post_jobs();
}

/// Ctrl+Q quits, as the tray's Quit does, wherever the focus is in one of the app's
/// windows, before the views see it: each message nsh's loop takes on this thread passes
/// here first. ⚠️ nsh's Windows backend quits on Ctrl+Q only through an application
/// menu's Quit item, which shows a menu bar, and keeps apps from binding it (`on_key`).
fn quit_on_ctrl_q() {
    // SAFETY: a hook on this thread only, whose procedure is this module's.
    let hooked =
        unsafe { SetWindowsHookExW(WH_GETMESSAGE, Some(taken), None, GetCurrentThreadId()) };
    if let Err(e) = hooked {
        tracing::warn!(error = %e, "Ctrl+Q doesn't quit");
    }
}

/// A message nsh's loop took from this thread's queue (`PM_REMOVE`), or only looked at.
unsafe extern "system" fn taken(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && wparam.0 == PM_REMOVE.0 as usize {
        // SAFETY: `WH_GETMESSAGE` passes the message the loop took, which it may change.
        let msg = unsafe { &mut *(lparam.0 as *mut MSG) };
        if is_ctrl_q(msg) {
            // Held down, it quits once.
            if (msg.lParam.0 >> 30) & 1 == 0 {
                super::quit_on_shortcut();
            }
            msg.message = WM_NULL;
        }
    }
    // SAFETY: the next hook gets what this one did.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn is_ctrl_q(msg: &MSG) -> bool {
    const Q: usize = 0x51;
    if msg.message != WM_KEYDOWN || msg.wParam.0 != Q {
        return false;
    }
    // SAFETY: plain state queries.
    let down = |key: VIRTUAL_KEY| unsafe { GetKeyState(i32::from(key.0)) } < 0;
    // Ctrl with Alt is AltGr: a character.
    down(VK_CONTROL) && !down(VK_SHIFT) && !down(VK_MENU) && !down(VK_LWIN) && !down(VK_RWIN)
}

/// Only macOS knows whether the launch was the login's.
pub fn launched_at_login() -> bool {
    false
}

/// Whether the toolkit takes a press of the notification called `id`: none is its own.
pub fn notification_pressed(_id: &str) -> bool {
    false
}

/// The app runs on with no window: nothing changes.
pub fn resident() {}

/// The app's icon file, for nsh's windows and toasts, kept next to the settings: `None`
/// without a config directory. Before nsh's `run_app`.
pub fn icon() -> Option<std::path::PathBuf> {
    catmail_frontend::system::app_icon::file(&super::config_dir()?)
}

/// nsh's focusing brings the window in front; activation tokens are Wayland's.
pub fn presented(_activation_token: Option<&str>) {}

/// A message-only window, never shown: what wakes the main thread.
fn open_shell_window() -> windows::core::Result<()> {
    // SAFETY: the class and window are made once, on the main thread, with valid strings.
    unsafe {
        let instance = GetModuleHandleW(None)?.into();
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(shell_proc),
            hInstance: instance,
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&class);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            CLASS,
            &HSTRING::from(APP_NAME),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance),
            None,
        )?;
        SHELL.store(hwnd.0 as isize, Ordering::Release);
    }
    Ok(())
}

unsafe extern "system" fn shell_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_JOBS => {
            let jobs = {
                let mut jobs = super::lock(&JOBS);
                jobs.posted = false;
                std::mem::take(&mut jobs.queue)
            };
            for job in jobs {
                job();
            }
            LRESULT(0)
        }
        // SAFETY: the default handling.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Runs `future` on the main thread's loop: each wake queues a poll as a job.
pub fn spawn(future: impl Future<Output = ()> + 'static) {
    let (runnable, task) = async_task::spawn_local(future, |runnable: async_task::Runnable| {
        invoke(move || {
            runnable.run();
        });
    });
    task.detach();
    runnable.schedule();
}

/// Runs `f` on the main thread, from any: once the shell's window is there.
pub fn invoke(f: impl FnOnce() + Send + 'static) {
    super::lock(&JOBS).queue.push(Box::new(f));
    post_jobs();
}

/// Wakes the main thread for the jobs queued. One message runs every job queued; one that
/// isn't posted (a full queue, no window yet) is posted with the next job.
fn post_jobs() {
    let Some(shell) = shell_window() else {
        return;
    };
    let mut jobs = super::lock(&JOBS);
    if jobs.posted || jobs.queue.is_empty() {
        return;
    }
    // SAFETY: posting to the shell's window by its handle.
    if unsafe { PostMessageW(Some(shell), WM_JOBS, WPARAM(0), LPARAM(0)) }.is_ok() {
        jobs.posted = true;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, PostMessageW,
    };

    use super::{WM_JOBS, invoke, shell_window, started};

    static DONE: Mutex<Vec<&str>> = Mutex::new(Vec::new());

    fn done(what: &'static str) {
        DONE.lock().unwrap().push(what);
    }

    #[test]
    fn jobs_run_on_the_thread_of_the_shells_window() {
        // Asked before the window is there: it waits for it.
        std::thread::spawn(|| invoke(|| done("job from before")))
            .join()
            .unwrap();
        started();
        let shell = shell_window().unwrap();
        // Another process's message finds no job.
        // SAFETY: posting to the test's window.
        unsafe { PostMessageW(Some(shell), WM_JOBS, WPARAM(0), LPARAM(0)) }.unwrap();
        std::thread::spawn(|| invoke(|| done("job from another thread")))
            .join()
            .unwrap();
        // As nsh's loop does, until both ran.
        let until = Instant::now() + Duration::from_secs(5);
        while DONE.lock().unwrap().len() < 2 && Instant::now() < until {
            let mut msg = MSG::default();
            // SAFETY: taking this thread's messages and dispatching them.
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            *DONE.lock().unwrap(),
            ["job from before", "job from another thread"]
        );
    }
}
