//! Win32 (Windows) main-thread platform integration.
//!
//! - Creates a message-only window (`HWND_MESSAGE`) on nsh's UI thread so any thread can
//!   post jobs to the main-thread message loop.
//! - Intercepts `Ctrl+Q` via a thread-local `WH_GETMESSAGE` hook because nsh's Windows
//!   backend only binds `Ctrl+Q` through a visible menu bar.
//! - Supplies the application icon file path (`icon`, `catmail_frontend::system::app_icon`).

// Win32 FFI calls and window-procedure pointers require `unsafe`.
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

/// Custom message waking the shell window to drain [`JOBS`].
const WM_JOBS: u32 = WM_APP + 1;

/// Handle of the hidden message-only window stored as an integer because `HWND` is not
/// `Send`.
static SHELL: AtomicIsize = AtomicIsize::new(0);

fn shell_window() -> Option<HWND> {
    let hwnd = SHELL.load(Ordering::Acquire);
    (hwnd != 0).then_some(HWND(hwnd as *mut _))
}

/// Closure queued from any thread to run on the Win32 UI thread.
type Job = Box<dyn FnOnce() + Send>;

/// FIFO queue of main-thread jobs and whether a `WM_JOBS` wake-up is already pending.
/// Stored in process memory rather than message payloads because external processes can
/// post arbitrary messages to any `HWND`. Jobs queued before [`started`] drain once the
/// window opens.
struct Jobs {
    queue: Vec<Job>,
    posted: bool,
}

static JOBS: Mutex<Jobs> = Mutex::new(Jobs {
    queue: Vec::new(),
    posted: false,
});

/// Installs console `Ctrl+C` / `Ctrl+Break` handlers on the startup thread before `run_app`.
pub fn launching() {
    super::quit_on_ctrlc("Ctrl+C or Ctrl+Break");
}

/// Installs the `Ctrl+Q` keyboard hook, creates the message-only shell window, and drains
/// any jobs queued prior to startup. Called once on nsh's UI thread.
pub fn started() {
    quit_on_ctrl_q();
    if let Err(e) = open_shell_window() {
        tracing::error!(error = %e, "couldn't make the shell's window; the tray and toasts can't reach the app");
        return;
    }
    post_jobs();
}

/// Intercepts `Ctrl+Q` on the UI thread via `WH_GETMESSAGE` before views see it.
/// ⚠️ nsh's Windows backend handles `Ctrl+Q` only through an application menu bar and
/// blocks apps from binding it via `on_key`.
fn quit_on_ctrl_q() {
    // SAFETY: Installs a thread-local `WH_GETMESSAGE` hook pointing to our hook function.
    let hooked =
        unsafe { SetWindowsHookExW(WH_GETMESSAGE, Some(taken), None, GetCurrentThreadId()) };
    if let Err(e) = hooked {
        tracing::warn!(error = %e, "Ctrl+Q doesn't quit");
    }
}

/// Filters `Ctrl+Q` key-down messages removed from the UI thread's message queue.
unsafe extern "system" fn taken(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && wparam.0 == PM_REMOVE.0 as usize {
        // SAFETY: `WH_GETMESSAGE` passes a valid mutable pointer to the dequeued `MSG`.
        let msg = unsafe { &mut *(lparam.0 as *mut MSG) };
        if is_ctrl_q(msg) {
            // Trigger quit once on initial key-down, ignoring auto-repeat messages.
            if (msg.lParam.0 >> 30) & 1 == 0 {
                super::quit_on_shortcut();
            }
            msg.message = WM_NULL;
        }
    }
    // SAFETY: Chains to the next installed hook.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn is_ctrl_q(msg: &MSG) -> bool {
    const Q: usize = 0x51;
    if msg.message != WM_KEYDOWN || msg.wParam.0 != Q {
        return false;
    }
    // SAFETY: Plain Win32 key-state query.
    let down = |key: VIRTUAL_KEY| unsafe { GetKeyState(i32::from(key.0)) } < 0;
    // Exclude Alt so AltGr combinations still type characters.
    down(VK_CONTROL) && !down(VK_SHIFT) && !down(VK_MENU) && !down(VK_LWIN) && !down(VK_RWIN)
}

/// Returns `false`; login-launch detection is only supported on macOS.
pub fn launched_at_login() -> bool {
    false
}

/// Returns `false`; Win32 does not intercept notification activations before the app.
pub fn notification_pressed(_id: &str) -> bool {
    false
}

/// No-op on Windows; the tray icon keeps the app accessible without open windows.
pub fn resident() {}

/// Returns the app icon file path in the config directory for nsh windows and toasts,
/// or `None` if no config directory is set. Called before nsh's `run_app`.
pub fn icon() -> Option<std::path::PathBuf> {
    catmail_frontend::system::app_icon::file(&super::config_dir()?)
}

/// No-op on Windows; nsh's `focus()` brings the window forward and activation tokens are
/// Wayland-only.
pub fn presented(_activation_token: Option<&str>) {}

/// Creates the invisible `HWND_MESSAGE` window that receives `WM_JOBS` wake-ups.
fn open_shell_window() -> windows::core::Result<()> {
    // SAFETY: Registers the class and creates the message-only window once on the main
    // thread with static/valid UTF-16 strings.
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
        // SAFETY: Delegates unhandled messages to the default Win32 window procedure.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Spawns `future` on the Win32 UI thread by queuing each poll as a shell job.
pub fn spawn(future: impl Future<Output = ()> + 'static) {
    let (runnable, task) = async_task::spawn_local(future, |runnable: async_task::Runnable| {
        invoke(move || {
            runnable.run();
        });
    });
    task.detach();
    runnable.schedule();
}

/// Queues `f` to run on the Win32 UI thread from any thread once the shell window exists.
pub fn invoke(f: impl FnOnce() + Send + 'static) {
    super::lock(&JOBS).queue.push(Box::new(f));
    post_jobs();
}

/// Posts `WM_JOBS` to wake the UI thread if queued jobs exist and no wake-up is pending.
/// Retries on the next `invoke` if the message queue is full or the window is not open yet.
fn post_jobs() {
    let Some(shell) = shell_window() else {
        return;
    };
    let mut jobs = super::lock(&JOBS);
    if jobs.posted || jobs.queue.is_empty() {
        return;
    }
    // SAFETY: Posts `WM_JOBS` to our valid `HWND_MESSAGE` handle.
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
        // Jobs queued before `started()` must drain once the shell window opens.
        std::thread::spawn(|| invoke(|| done("job from before")))
            .join()
            .unwrap();
        started();
        let shell = shell_window().unwrap();
        // A stray `WM_JOBS` message with an empty queue must be a harmless no-op.
        // SAFETY: Posts to the test's own shell window.
        unsafe { PostMessageW(Some(shell), WM_JOBS, WPARAM(0), LPARAM(0)) }.unwrap();
        std::thread::spawn(|| invoke(|| done("job from another thread")))
            .join()
            .unwrap();
        // Pump the Win32 message loop like nsh until both jobs execute.
        let until = Instant::now() + Duration::from_secs(5);
        while DONE.lock().unwrap().len() < 2 && Instant::now() < until {
            let mut msg = MSG::default();
            // SAFETY: Peeks and dispatches queued messages on the current test thread.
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
