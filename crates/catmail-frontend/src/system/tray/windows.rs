//! The tray icon on Windows: the notification area's icon (`Shell_NotifyIconW`), the
//! app's icon with the count on it in the taskbar's appearance (Settings ›
//! Personalization › Colors, "Windows mode"). A click opens the main window; a secondary
//! click, or Shift+F10 and the menu key on the focused icon, opens the menu. Win32's, and
//! no UI toolkit's: the frontend draws the icon ([`Bitmap`]), and the item lives on the
//! main thread, whose message loop brings its window's messages.
//!
//! The icon is on a hidden top-level window of its own: Explorer tells top-level windows
//! that it restarted (`TaskbarCreated`, the icons forgotten) and that the colors changed
//! (`WM_SETTINGCHANGE`), and a message-only window hears neither. An icon left behind
//! when the process ends stays in the notification area until the pointer crosses it, so
//! the app removes it as it stops ([`Item::remove`]).

use std::cell::RefCell;
use std::marker::PhantomData;
use std::sync::OnceLock;

use futures_channel::mpsc::UnboundedSender;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject, HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION,
    NIN_SELECT, NOTIFY_ICON_MESSAGE, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyMenu, DestroyWindow, GetSystemMetrics, HICON, ICONINFO, MF_SEPARATOR, MF_STRING,
    PostMessageW, RegisterClassExW, RegisterWindowMessageW, SM_CXSMICON, SM_MENUDROPALIGNMENT,
    SetForegroundWindow, SetMenuDefaultItem, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY,
    TPM_RETURNCMD, TPM_RIGHTALIGN, TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_APP, WM_CONTEXTMENU,
    WM_DPICHANGED, WM_NULL, WM_SETTINGCHANGE, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{HSTRING, PCWSTR, w};

use super::{Chosen, Command, MENU};

/// The icon at one of its sizes, square: BGRA, straight alpha, rows top to bottom, as
/// an icon's 32-bit bitmap holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bitmap {
    pub size: u32,
    pub bgra: Vec<u8>,
}

impl Bitmap {
    /// From straight-alpha RGBA.
    pub fn from_rgba(size: u32, rgba: &[u8]) -> Self {
        let (pixels, _) = rgba.as_chunks::<4>();
        let bgra = pixels
            .iter()
            .flat_map(|&[r, g, b, a]| [b, g, r, a])
            .collect();
        Self { size, bgra }
    }
}

/// The message the icon sends its window.
const WM_TRAY: u32 = WM_APP + 1;
/// The item's own, from its queue: the colors changed; the scale changed; the taskbar
/// was made anew.
const WM_COLORS: u32 = WM_APP + 2;
const WM_REMAKE: u32 = WM_APP + 3;
const WM_READD: u32 = WM_APP + 4;
/// The icon's id on its window: the app has one.
const UID: u32 = 1;
/// `NIN_KEYSELECT`: Enter or Space on the focused icon (`NIN_SELECT | NINF_KEY`).
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
/// The longest tool tip, in UTF-16 units with its NUL.
const MAX_TIP: usize = 128;

const CLASS: PCWSTR = w!("CatmailTray");

/// The item, on the main thread.
struct State {
    hwnd: HWND,
    chosen: UnboundedSender<Chosen>,
    /// The app's name, the tool tip's first line: the notification area names the icon
    /// by nothing else.
    name: &'static str,
    /// The icon at each of its sizes, as last drawn: the one for the display is picked
    /// again when the DPI changes.
    bitmaps: Vec<Bitmap>,
    /// The icon in the notification area, made from one of `bitmaps`.
    icon: Option<HICON>,
    unread: u32,
    /// In the notification area now.
    added: bool,
    /// The taskbar's appearance, as last told, and who is told of changes.
    dark: bool,
    appearance: Option<fn(bool)>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// The item, on the main thread ([`STATE`]): [`remove`](Self::remove) takes it away
/// whoever still holds a clone.
#[derive(Clone)]
pub struct Item(PhantomData<*const ()>);

impl Item {
    /// Makes the item's window, for its icon to show on from the first
    /// [`show`](Self::show): what is chosen in its menu goes to `chosen`. On the main
    /// thread, once; `None` if the window can't be made.
    pub fn spawn(name: &'static str, chosen: UnboundedSender<Chosen>) -> Option<Self> {
        let hwnd = match open_window() {
            Ok(hwnd) => hwnd,
            Err(e) => {
                tracing::error!(error = %e, "no tray icon: couldn't make its window");
                return None;
            }
        };
        STATE.set(Some(State {
            hwnd,
            chosen,
            name,
            bitmaps: Vec::new(),
            icon: None,
            unread: 0,
            added: false,
            dark: taskbar_dark(),
            appearance: None,
        }));
        Some(Self(PhantomData))
    }

    /// Shows the count, and `bitmaps` (the icon at each of its sizes) unless it is `None`:
    /// the one there looks the same. On the main thread.
    pub fn show(&self, bitmaps: Option<Vec<Bitmap>>, unread: u32) {
        STATE.with_borrow_mut(|state| {
            let Some(state) = state else {
                return;
            };
            let remake = match bitmaps.filter(|bitmaps| !bitmaps.is_empty()) {
                Some(bitmaps) => {
                    state.bitmaps = bitmaps;
                    true
                }
                None => false,
            };
            state.unread = unread;
            state.update(remake);
        });
    }

    /// Tells `changed` whether the taskbar is dark, now and whenever that changes. On the
    /// main thread.
    pub fn follow_appearance(&self, changed: fn(bool)) {
        let dark = STATE.with_borrow_mut(|state| {
            let state = state.as_mut()?;
            state.appearance = Some(changed);
            Some(state.dark)
        });
        if let Some(dark) = dark {
            changed(dark);
        }
    }

    /// Takes the icon out of the notification area for good, as the app stops. On the
    /// main thread.
    pub fn remove(&self) {
        let Some(state) = STATE.take() else {
            return;
        };
        if state.added {
            notify(NIM_DELETE, &state.data());
        }
        if let Some(icon) = state.icon {
            // SAFETY: the icon this item made, which the notification area no longer shows.
            let _ = unsafe { DestroyIcon(icon) };
        }
        // SAFETY: the item's own window, on its thread.
        let _ = unsafe { DestroyWindow(state.hwnd) };
    }
}

impl State {
    fn data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: UID,
            ..Default::default()
        }
    }

    /// Shows the count, and the icon made again from the bitmap for the display's small
    /// icon if `remake`. The notification area may show the icon it was given until
    /// another replaces it: the old one goes after that.
    fn update(&mut self, remake: bool) {
        let old = if remake { self.make_icon() } else { None };
        self.show();
        if let Some(old) = old {
            // SAFETY: an icon this item made, replaced in the notification area above.
            let _ = unsafe { DestroyIcon(old) };
        }
    }

    /// Makes the icon from the bitmap for the display's small icon: the one it replaces.
    fn make_icon(&mut self) -> Option<HICON> {
        // SAFETY: plain queries on the item's window.
        let side = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForWindow(self.hwnd)) };
        let bitmap = pick(&self.bitmaps, side.max(1) as u32)?;
        match icon_of(bitmap) {
            Ok(icon) => self.icon.replace(icon),
            Err(e) => {
                tracing::warn!(error = %e, "couldn't make the tray icon");
                None
            }
        }
    }

    /// Adds the icon, or brings it up to date. Not before it has an icon.
    fn show(&mut self) {
        let Some(icon) = self.icon else {
            return;
        };
        let mut data = self.data();
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        data.uCallbackMessage = WM_TRAY;
        data.hIcon = icon;
        let tip = format!("{}\n{}", self.name, super::tool_tip(self.unread));
        let tip = tip.encode_utf16().take(MAX_TIP - 1);
        for (to, from) in data.szTip.iter_mut().zip(tip) {
            *to = from;
        }
        if self.added && notify(NIM_MODIFY, &data) {
            return;
        }
        self.added = notify(NIM_ADD, &data);
        if self.added {
            data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            notify(NIM_SETVERSION, &data);
        } else {
            // No taskbar yet: `TaskbarCreated` adds it.
            tracing::info!("the tray icon waits for the taskbar");
        }
    }
}

/// The smallest of `bitmaps` at least `side` pixels, else the largest: the system scales
/// it down to fit.
fn pick(bitmaps: &[Bitmap], side: u32) -> Option<&Bitmap> {
    let at_least = bitmaps.iter().filter(|b| b.size >= side);
    at_least
        .min_by_key(|b| b.size)
        .or_else(|| bitmaps.iter().max_by_key(|b| b.size))
}

fn notify(message: NOTIFY_ICON_MESSAGE, data: &NOTIFYICONDATAW) -> bool {
    // SAFETY: `data` is a whole structure of its own size.
    unsafe { Shell_NotifyIconW(message, data) }.as_bool()
}

/// The message Explorer broadcasts once it has made the taskbar: when it restarted, every
/// icon forgotten.
fn taskbar_created() -> u32 {
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    // SAFETY: a valid string.
    *MESSAGE.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) })
}

/// A top-level window, never shown: see the module's documentation.
fn open_window() -> windows::core::Result<HWND> {
    // Before any message can come.
    taskbar_created();
    // SAFETY: the class and window are made once, on the main thread, with valid strings.
    unsafe {
        let instance = GetModuleHandleW(None)?.into();
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&class);
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            CLASS,
            &HSTRING::new(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let post = |msg| {
        // SAFETY: posting to the item's own window.
        let _ = unsafe { PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(0)) };
    };
    match msg {
        WM_TRAY => acted_on(hwnd, wparam, lparam),
        // Sent, they may come while the item calls the notification area, its state in
        // use: seen to from the queue.
        WM_SETTINGCHANGE if is_color_set(lparam) => post(WM_COLORS),
        // Another scale: the icon is made again for it.
        WM_DPICHANGED => post(WM_REMAKE),
        msg if msg == taskbar_created() => post(WM_READD),
        WM_COLORS => appearance_changed(),
        WM_REMAKE | WM_READD => STATE.with_borrow_mut(|state| {
            if let Some(state) = state {
                state.added &= msg != WM_READD;
                state.update(true);
            }
        }),
        _ => {}
    }
    // SAFETY: the default handling, for everything.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// `WM_TRAY`: the user acted on the icon, as `NOTIFYICON_VERSION_4` says: the event in
/// `lparam`'s low word, where the icon is (in screen pixels) in `wparam`.
fn acted_on(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) {
    let event = (lparam.0 as u32) & 0xFFFF;
    let x = i32::from(wparam.0 as u16 as i16);
    let y = i32::from((wparam.0 >> 16) as u16 as i16);
    let command = match event {
        NIN_SELECT | NIN_KEYSELECT => {
            // Clicking the icon lets the app take the foreground, until another app does:
            // taken now, the window shown a moment later keeps the right to it.
            // SAFETY: the item's own window.
            let _ = unsafe { SetForegroundWindow(hwnd) };
            Some(Command::Open)
        }
        WM_CONTEXTMENU => choose(hwnd, x, y),
        _ => None,
    };
    if let Some(command) = command {
        let chosen = STATE.with_borrow(|state| state.as_ref().map(|s| s.chosen.clone()));
        if let Some(chosen) = chosen {
            chosen.unbounded_send((command, None)).ok();
        }
    }
}

/// Opens the menu at (`x`, `y`) and waits for it to close: what was chosen in it.
fn choose(hwnd: HWND, x: i32, y: i32) -> Option<Command> {
    // SAFETY: a menu made, shown and destroyed here, on the item's window's thread.
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        for (i, entry) in MENU.iter().enumerate() {
            let _ = match entry {
                Some((label, _)) => {
                    AppendMenuW(menu, MF_STRING, i + 1, &HSTRING::from(menu_text(label)))
                }
                None => AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()),
            };
        }
        // What clicking the icon does, in bold, as Windows has it.
        let open = MENU
            .iter()
            .position(|e| matches!(e, Some((_, Command::Open))));
        if let Some(open) = open {
            let _ = SetMenuDefaultItem(menu, open as u32, 1);
        }
        let side = if GetSystemMetrics(SM_MENUDROPALIGNMENT) != 0 {
            TPM_RIGHTALIGN
        } else {
            TPM_LEFTALIGN
        };
        // In front, or the menu stays open once the user clicks elsewhere; and the
        // message after it, or the next time it opens it closes at once (Microsoft's
        // KB135788).
        let _ = SetForegroundWindow(hwnd);
        let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | side;
        let id = TrackPopupMenuEx(menu, flags.0, x, y, hwnd, None).0;
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        let entry = usize::try_from(id).ok()?.checked_sub(1)?;
        MENU.get(entry)
            .copied()
            .flatten()
            .map(|(_, command)| command)
    }
}

/// A menu item's text: `&` marks the next letter as its key, and is doubled to show.
fn menu_text(label: &str) -> String {
    label.replace('&', "&&")
}

/// Whether a `WM_SETTINGCHANGE` says the colors changed: its `lparam` names
/// `ImmersiveColorSet`.
fn is_color_set(lparam: LPARAM) -> bool {
    if lparam.0 == 0 {
        return false;
    }
    // SAFETY: the message's `lparam` is a NUL-terminated string when it isn't null.
    let area = unsafe { PCWSTR(lparam.0 as *const u16).to_string() };
    area.is_ok_and(|area| area == "ImmersiveColorSet")
}

/// The colors changed: who follows the appearance is told if the taskbar's did.
fn appearance_changed() {
    let changed = STATE.with_borrow_mut(|state| {
        let state = state.as_mut()?;
        let dark = taskbar_dark();
        let was = std::mem::replace(&mut state.dark, dark);
        (was != dark).then_some((state.appearance, dark))
    });
    if let Some((Some(changed), dark)) = changed {
        changed(dark);
    }
}

/// Whether the taskbar is dark (Settings › Personalization › Colors, "Windows mode"):
/// unless the system says it is light. Windows 10 before 1903 says nothing, and its
/// taskbar is dark.
fn taskbar_dark() -> bool {
    let light = crate::system::registry::read_dword(
        r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
        "SystemUsesLightTheme",
    );
    !matches!(light, Ok(Some(1)))
}

/// An icon of `bitmap`.
fn icon_of(bitmap: &Bitmap) -> windows::core::Result<HICON> {
    let side = bitmap.size as i32;
    if bitmap.bgra.len() != (side * side * 4) as usize {
        return Err(windows::Win32::Foundation::E_INVALIDARG.into());
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: side,
            // Top-down, as the pixels are.
            biHeight: -side,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    // SAFETY: the header describes a DIB section of `side` rows of `side` 32-bit pixels,
    // which it allocates and `bits` points to, `bgra`'s length; the bitmaps are deleted
    // once the icon has copied them.
    unsafe {
        let color = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
        if bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(color.0));
            return Err(windows::core::Error::from_thread());
        }
        std::ptr::copy_nonoverlapping(bitmap.bgra.as_ptr(), bits.cast(), bitmap.bgra.len());
        // A 32-bit color bitmap carries the alpha: the mask stays empty.
        let mask = CreateBitmap(side, side, 1, 1, None);
        let icon = CreateIconIndirect(&ICONINFO {
            fIcon: true.into(),
            hbmMask: mask,
            hbmColor: color,
            ..Default::default()
        });
        let _ = DeleteObject(HGDIOBJ(mask.0));
        let _ = DeleteObject(HGDIOBJ(color.0));
        icon
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bitmap(size: u32) -> Bitmap {
        Bitmap {
            size,
            bgra: vec![0; (size * size * 4) as usize],
        }
    }

    #[test]
    fn pixels_come_out_as_bgra() {
        let bitmap = Bitmap::from_rgba(1, &[1, 2, 3, 0x80]);
        assert_eq!(bitmap.bgra, [3, 2, 1, 0x80]);
    }

    #[test]
    fn the_icon_is_the_smallest_bitmap_that_fills_it() {
        let bitmaps: Vec<_> = [16, 24, 32].map(bitmap).into();
        assert_eq!(pick(&bitmaps, 16).unwrap().size, 16);
        assert_eq!(pick(&bitmaps, 20).unwrap().size, 24);
        assert_eq!(pick(&bitmaps, 48).unwrap().size, 32);
        assert_eq!(pick(&[], 16), None);
    }

    #[test]
    fn an_icon_is_made_of_a_bitmap_of_its_size_only() {
        let icon = icon_of(&bitmap(20)).unwrap();
        // SAFETY: the icon just made.
        unsafe { DestroyIcon(icon) }.unwrap();
        let wrong = Bitmap {
            size: 20,
            bgra: vec![0; 4],
        };
        assert!(icon_of(&wrong).is_err());
    }

    #[test]
    fn ampersands_show_in_the_menu() {
        assert_eq!(menu_text("Q&A"), "Q&&A");
    }
}
