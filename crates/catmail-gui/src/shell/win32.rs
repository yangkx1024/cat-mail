//! The shell on Win32 (Windows): nsh's windows (each `AppView` is a top-level window of its
//! own), a hidden window of the app's for the main thread's work (its jobs and timers) and
//! for what Windows tells every app (the session ending), and the message loop. What GTK
//! has and nsh's Windows backend hasn't is here: Ctrl+W and Ctrl+Q, a window's smallest
//! size, and asking the app before a window closes (a subclass of each window).
//!
//! The main thread is one the shell starts ([`on_ui_thread`]), as nsh's `run_app` has it:
//! the process ends from the first thread while it waits, so that its thread locals (the
//! graphics devices and fonts nsh caches per thread) are never destroyed. Destroyed as the
//! thread exits, under the loader lock, a driver that waits for its own threads (NVIDIA's)
//! never returns; destroyed inside `ExitProcess`, the process ends with a stray code.

// Win32 is C: its windows are made, subclassed and sent messages with `unsafe`.
#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use catmail_frontend::system::resident::QuitReason;
use nsh_platform_windows::{AppOptions, AppView, Appearance};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::OleInitialize;
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GA_ROOT, GWL_EXSTYLE,
    GWL_STYLE, GetAncestor, GetMessageW, GetWindowLongPtrW, IsIconic, IsWindowVisible, KillTimer,
    MB_ICONERROR, MB_OK, MINMAXINFO, MSG, MWMO_INPUTAVAILABLE, MessageBoxW,
    MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, PostMessageW, QS_ALLINPUT,
    RegisterClassExW, SW_RESTORE, SendMessageW, SetForegroundWindow, SetTimer, ShowWindow,
    TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_DESTROY, WM_ENDSESSION,
    WM_GETMINMAXINFO, WM_KEYDOWN, WM_NCDESTROY, WM_NULL, WM_QUERYENDSESSION, WM_QUIT, WM_TIMER,
    WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{HSTRING, PCWSTR, w};

use super::{APP_NAME, Hooks, Spec};

/// Where the main thread's run ends: the code the process exits with.
static EXIT: Mutex<Option<mpsc::Sender<u8>>> = Mutex::new(None);

/// Runs `app` on a main thread of its own, and waits for the code it ends with, for this
/// thread to end the process with, while that one waits ([`exit_with`]).
pub fn on_ui_thread(app: impl FnOnce() -> u8 + Send + 'static) -> u8 {
    let (exit, exited) = mpsc::channel();
    *super::lock(&EXIT) = Some(exit);
    let ui = std::thread::Builder::new()
        .name("catmail-ui".into())
        // Deep view trees recurse in drawing and hit testing, as on `run_app`'s thread.
        .stack_size(8 << 20)
        .spawn(|| {
            // A panic has said what it was: the process ends as it would have.
            let code = std::panic::catch_unwind(AssertUnwindSafe(app)).unwrap_or(101);
            exit_with(code)
        });
    if let Err(e) = ui {
        tracing::error!(error = %e, "couldn't start the main thread");
        return 1;
    }
    exited.recv().unwrap_or(101)
}

/// The main thread's run is over: the process ends with `code`, from the first thread.
/// This one waits until it has.
fn exit_with(code: u8) -> ! {
    let exit = super::lock(&EXIT).take();
    if let Some(exit) = exit {
        let _ = exit.send(code);
    }
    loop {
        std::thread::park();
    }
}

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
/// a message, and a stray one finds nothing.
struct Jobs {
    queue: Vec<Job>,
    posted: bool,
}

static JOBS: Mutex<Jobs> = Mutex::new(Jobs {
    queue: Vec::new(),
    posted: false,
});

thread_local! {
    static WINDOWS: RefCell<Vec<Window>> = RefCell::default();
    /// What [`after`] put off, by the timer's id.
    static TIMERS: RefCell<HashMap<usize, Box<dyn FnOnce()>>> = RefCell::default();
    static NEXT_TIMER: Cell<usize> = const { Cell::new(1) };
    /// [`end`] was called: the loop is over.
    static ENDED: Cell<bool> = const { Cell::new(false) };
    /// Windows asked whether the session may end, and the app is quitting before it
    /// answers.
    static ASKED: Cell<bool> = const { Cell::new(false) };
}

/// Runs the application until it quits. `started` runs once, before its first window.
pub fn run(started: impl FnOnce() + 'static) -> u8 {
    // Before any window, as `run_app`: points sharp on every monitor, and an OLE
    // apartment for the clipboard, drag and drop and WIC.
    // SAFETY: plain calls, on the thread that makes the windows.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = OleInitialize(None);
    }
    if let Err(e) = open_shell_window() {
        tracing::error!(error = %e, "couldn't open the shell's window");
        return 1;
    }
    super::quit_on_ctrlc("Ctrl+C or Ctrl+Break");
    started();
    super::launched(false);
    run_loop();
    0
}

/// Handles the thread's messages until [`end`].
fn run_loop() {
    let mut msg = MSG::default();
    while !ENDED.get() {
        // SAFETY: the standard message loop.
        match unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 {
            -1 => {
                let error = windows::core::Error::from_thread();
                tracing::error!(%error, "the message loop failed");
                break;
            }
            // nsh's windows quit the thread's loop with the last of them: the shell decides
            // when the app ends ([`end`]).
            0 => {}
            _ => dispatch(&msg),
        }
    }
}

/// A top-level window, never shown: Windows tells every top-level window, shown or not,
/// that the session ends; a message-only window hears nothing of it.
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
            WS_EX_TOOLWINDOW,
            CLASS,
            &HSTRING::from(APP_NAME),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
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
        WM_TIMER => {
            let id = wparam.0;
            // SAFETY: the shell's own timer.
            let _ = unsafe { KillTimer(Some(hwnd), id) };
            let due = TIMERS.with_borrow_mut(|timers| timers.remove(&id));
            if let Some(f) = due {
                f();
            }
            LRESULT(0)
        }
        WM_QUERYENDSESSION => LRESULT(isize::from(session_may_end())),
        WM_ENDSESSION if wparam.0 != 0 => session_ended(),
        // SAFETY: the default handling.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Handles `msg` as the loop does, Ctrl+W and Ctrl+Q first.
fn dispatch(msg: &MSG) {
    if shortcut(msg) {
        return;
    }
    // SAFETY: a message the loop took from this thread's queue.
    unsafe {
        let _ = TranslateMessage(msg);
        DispatchMessageW(msg);
    }
}

/// Ctrl+W closes the window it was pressed in, as GTK's; Ctrl+Q quits, as the tray's Quit
/// does. Before the views: pressed in one of the app's windows, wherever the focus is in
/// it, as in a menu's shortcuts.
fn shortcut(msg: &MSG) -> bool {
    const W: usize = 0x57;
    const Q: usize = 0x51;
    if msg.message != WM_KEYDOWN || !matches!(msg.wParam.0, W | Q) {
        return false;
    }
    // SAFETY: plain state queries.
    let down = |key: VIRTUAL_KEY| unsafe { GetKeyState(i32::from(key.0)) } < 0;
    // Ctrl with Alt is AltGr: a character.
    if !down(VK_CONTROL) || down(VK_SHIFT) || down(VK_MENU) || down(VK_LWIN) || down(VK_RWIN) {
        return false;
    }
    // SAFETY: a plain query.
    let Some(window) = window_of(unsafe { GetAncestor(msg.hwnd, GA_ROOT) }) else {
        return false;
    };
    // Held down, it acts once.
    let repeat = (msg.lParam.0 >> 30) & 1 == 1;
    if !repeat {
        if msg.wParam.0 == W {
            window.close();
        } else {
            super::quit(QuitReason::Shortcut);
        }
    }
    true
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

/// Runs `f` on the main thread, from any. Once the loop is over, never.
pub fn invoke(f: impl FnOnce() + Send + 'static) {
    let Some(shell) = shell_window() else {
        return;
    };
    let mut jobs = super::lock(&JOBS);
    jobs.queue.push(Box::new(f));
    // One message runs every job queued. One that isn't posted (a full queue) is posted
    // with the next job.
    // SAFETY: posting to the shell's window by its handle.
    if !jobs.posted && unsafe { PostMessageW(Some(shell), WM_JOBS, WPARAM(0), LPARAM(0)) }.is_ok() {
        jobs.posted = true;
    }
}

/// Runs `f` on the main thread once `delay` is over.
pub fn after(delay: Duration, f: impl FnOnce() + 'static) {
    let Some(shell) = shell_window() else {
        return;
    };
    let id = NEXT_TIMER.replace(NEXT_TIMER.get() + 1);
    TIMERS.with_borrow_mut(|timers| timers.insert(id, Box::new(f)));
    // `USER_TIMER_MAXIMUM`, some 24 days, at most.
    let ms = delay.as_millis().min(0x7FFF_FFFF) as u32;
    // SAFETY: a timer on the shell's window, on its thread.
    if unsafe { SetTimer(Some(shell), id, ms, None) } == 0 {
        tracing::warn!(?delay, "couldn't set a timer");
        TIMERS.with_borrow_mut(|timers| timers.remove(&id));
    }
}

pub fn windows() -> Vec<Window> {
    WINDOWS.with_borrow(Clone::clone)
}

fn window_of(hwnd: HWND) -> Option<Window> {
    WINDOWS.with_borrow(|windows| windows.iter().find(|w| w.0.hwnd == hwnd).cloned())
}

/// The app ends, with whatever windows it has.
pub fn end() {
    ENDED.set(true);
    // Out of `GetMessage`, if it waits.
    if let Some(shell) = shell_window() {
        // SAFETY: posting to the shell's window.
        let _ = unsafe { PostMessageW(Some(shell), WM_NULL, WPARAM(0), LPARAM(0)) };
    }
}

/// The app runs on with no window: nothing changes.
pub fn resident() {}

/// Each view sets its window's appearance itself (its title bar's too).
pub fn set_appearance(_appearance: Appearance) {}

/// A window's view.
pub type View = AppView;

/// A view in a top-level window of its own, hidden until [`Window::present`].
pub fn new_view(options: AppOptions) -> Rc<AppView> {
    match AppView::new(None, options) {
        Ok(view) => view,
        Err(e) => {
            tracing::error!(error = %e, "couldn't open a window");
            let message = format!("{APP_NAME} couldn't open a window: {e}");
            // SAFETY: valid strings; no owner window.
            unsafe {
                MessageBoxW(
                    None,
                    &HSTRING::from(message),
                    &HSTRING::from(APP_NAME),
                    MB_OK | MB_ICONERROR,
                )
            };
            super::finish();
            exit_with(1)
        }
    }
}

/// A window's view, and what to do once the window is gone.
type Open = (Rc<AppView>, Box<dyn FnOnce()>);

struct Inner {
    hwnd: HWND,
    /// Its content's, in points.
    min_size: Option<(i32, i32)>,
    close_requested: Option<Box<dyn Fn() -> bool>>,
    /// Until the window is gone: its handle may be another window's after that.
    open: RefCell<Option<Open>>,
}

/// The list of open windows keeps one until it is destroyed.
#[derive(Clone)]
pub struct Window(Rc<Inner>);

/// The subclass's id on the windows: one per window, the shell's.
const SUBCLASS: usize = 0x4361_744d;

impl Window {
    /// The window of `view`, which it keeps while it is open and stops when it is gone.
    /// Not shown yet; nsh made it at its size (`AppOptions::size`).
    pub fn open(spec: &Spec, view: &Rc<AppView>, hooks: Hooks) -> Self {
        let hwnd = view.hwnd();
        let window = Self(Rc::new(Inner {
            hwnd,
            min_size: spec.min_size,
            close_requested: hooks.close_requested,
            open: RefCell::new(Some((view.clone(), hooks.gone))),
        }));
        // Before nsh's handling of the window's messages: it is told of them first.
        // SAFETY: the view's window, on its thread; the subclass is removed with it.
        if !unsafe { SetWindowSubclass(hwnd, Some(subclass), SUBCLASS, 0) }.as_bool() {
            tracing::error!("couldn't follow a window: closing it won't be seen to");
        }
        WINDOWS.with_borrow_mut(|windows| windows.push(window.clone()));
        window
    }

    fn is_open(&self) -> bool {
        self.0.open.borrow().is_some()
    }

    /// Shows the window in front, as it was left (restored if minimized). Activation
    /// tokens are Wayland's: on Windows a later launch lets the app take the focus
    /// (`catmail_frontend::system::instance`).
    pub fn present(&self, _activation_token: Option<&str>) {
        let hwnd = self.0.hwnd;
        let Some(view) = self.0.open.borrow().as_ref().map(|(view, _)| view.clone()) else {
            return;
        };
        // SAFETY: plain calls on the open window.
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
                // Painted before it shows: a dark window doesn't flash white.
                view.show();
            } else if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
        }
    }

    /// Closes the window as the user would: [`Hooks::close_requested`] may keep it.
    pub fn close(&self) {
        if self.is_open() {
            // SAFETY: the open window, on its thread: through the subclass.
            unsafe { SendMessageW(self.0.hwnd, WM_CLOSE, None, None) };
        }
    }

    /// Closes the window, without asking.
    pub fn destroy(&self) {
        if self.is_open() {
            // SAFETY: the open window, on its thread.
            let _ = unsafe { DestroyWindow(self.0.hwnd) };
        }
    }
}

/// Each of the app's windows' messages, before nsh's handling.
unsafe extern "system" fn subclass(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    _data: usize,
) -> LRESULT {
    // SAFETY: on to nsh's handling, with the message as it came.
    let next = || unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
    match msg {
        // Its close button, Alt+F4, the taskbar, Ctrl+W ([`Window::close`]): the app sees
        // to it, or nsh closes it.
        WM_CLOSE => {
            let kept = window_of(hwnd)
                .is_some_and(|w| w.0.close_requested.as_ref().is_some_and(|asked| asked()));
            if kept { LRESULT(0) } else { next() }
        }
        WM_GETMINMAXINFO => {
            let result = next();
            if let Some(min_size) = window_of(hwnd).and_then(|window| window.0.min_size) {
                // SAFETY: `lparam` is the window's MINMAXINFO.
                let info = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
                let (width, height) = frame_size(hwnd, min_size);
                info.ptMinTrackSize.x = info.ptMinTrackSize.x.max(width);
                info.ptMinTrackSize.y = info.ptMinTrackSize.y.max(height);
            }
            result
        }
        // nsh stops the view first.
        WM_DESTROY => {
            let result = next();
            gone(hwnd);
            result
        }
        WM_NCDESTROY => {
            // SAFETY: the subclass set on this window.
            let _ = unsafe { RemoveWindowSubclass(hwnd, Some(subclass), id) };
            next()
        }
        _ => next(),
    }
}

/// The window `hwnd` is being destroyed: its view, which nsh has stopped, goes with it.
fn gone(hwnd: HWND) {
    let Some(window) = window_of(hwnd) else {
        return;
    };
    WINDOWS.with_borrow_mut(|windows| windows.retain(|w| w.0.hwnd != hwnd));
    let open = window.0.open.borrow_mut().take();
    if let Some((_view, gone)) = open {
        gone();
    }
    // Out of the window's destruction: the last window's may end the loop.
    invoke(super::window_removed);
}

/// How big `hwnd` is, frame and all, around content of `size` points, at its DPI.
fn frame_size(hwnd: HWND, (width, height): (i32, i32)) -> (i32, i32) {
    // SAFETY: plain queries on a live window.
    let (dpi, style, ex_style) = unsafe {
        (
            GetDpiForWindow(hwnd),
            WINDOW_STYLE(GetWindowLongPtrW(hwnd, GWL_STYLE) as u32),
            WINDOW_EX_STYLE(GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32),
        )
    };
    let scale = |points: i32| (f64::from(points) * f64::from(dpi) / 96.0).round() as i32;
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: scale(width),
        bottom: scale(height),
    };
    // SAFETY: a plain call with a local value.
    let _ = unsafe { AdjustWindowRectExForDpi(&mut rect, style, false, ex_style, dpi) };
    (rect.right - rect.left, rect.bottom - rect.top)
}

/// How long the session ending waits for the composers to save and close.
const SAVING: Duration = Duration::from_secs(4);

/// `WM_QUERYENDSESSION`: the app quits as on Ctrl+Q before it answers, the composers saving
/// what they hold, for once it has, nsh stops the windows' views (`WM_ENDSESSION`) whatever
/// they hold. True: the session may end. A composer that can't close (an address to
/// correct, a save that failed) holds it up, as a logout is called off on macOS: Windows
/// says the app keeps the session from ending, and the user may end it anyway
/// ([`session_ended`]). [`SAVING`] at most, then the session may end.
fn session_may_end() -> bool {
    // Asked again while quitting, by another of the app's windows.
    if ENDED.get() || ASKED.get() {
        return true;
    }
    tracing::info!("the session is ending");
    ASKED.set(true);
    super::quit(QuitReason::Platform);
    let deadline = Instant::now() + SAVING;
    // A composer that stays open calls the quit off.
    pump_until(deadline, || ENDED.get() || !super::is_quitting());
    ASKED.set(false);
    ENDED.get() || super::is_quitting()
}

/// [`super::quit`] was called off: the session ending sees it ([`session_may_end`]).
pub fn quit_called_off() {}

/// `WM_ENDSESSION`, the session ending: Windows may end the process as soon as this
/// returns. Unless it has quit already, the app quits at once, as on a second signal, the
/// engine shuts down, and the process ends.
fn session_ended() -> ! {
    if !ENDED.get() {
        tracing::info!("the session ended: quitting at once");
        super::quit_at_once(QuitReason::Platform);
    }
    super::finish();
    exit_with(0)
}

/// Runs the loop until `done`, or `deadline`.
fn pump_until(deadline: Instant, done: impl Fn() -> bool) {
    let mut msg = MSG::default();
    while !done() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            tracing::warn!(waited = ?SAVING, "the app didn't quit in time");
            return;
        }
        let ms = u32::try_from(left.as_millis()).unwrap_or(u32::MAX);
        // SAFETY: waiting on this thread's queue, then taking what is in it.
        unsafe {
            MsgWaitForMultipleObjectsEx(None, ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            while !done() && PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                // nsh's last window quits the thread's loop, which is the shell's to end.
                if msg.message != WM_QUIT {
                    dispatch(&msg);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, PostQuitMessage};

    use super::{WM_JOBS, after, end, invoke, open_shell_window, run_loop, shell_window};

    static DONE: Mutex<Vec<&str>> = Mutex::new(Vec::new());

    fn done(what: &'static str) {
        DONE.lock().unwrap().push(what);
    }

    #[test]
    fn the_loop_runs_jobs_and_timers_until_it_ends() {
        open_shell_window().unwrap();
        let shell = shell_window().unwrap();
        // Another process's message finds no job.
        // SAFETY: posting to the test's window.
        unsafe { PostMessageW(Some(shell), WM_JOBS, WPARAM(0), LPARAM(0)) }.unwrap();
        std::thread::spawn(|| invoke(|| done("job from another thread")))
            .join()
            .unwrap();
        after(Duration::from_millis(50), || {
            done("later");
            end();
        });
        after(Duration::ZERO, || {
            done("soon");
            // As nsh's last window does: the loop runs on.
            // SAFETY: a plain call.
            unsafe { PostQuitMessage(0) };
        });
        run_loop();
        assert_eq!(
            *DONE.lock().unwrap(),
            ["job from another thread", "soon", "later"]
        );
    }
}
