//! The system's notifications on Windows: toasts, WinRT's `ToastNotificationManager`.
//! WinRT's and no UI toolkit's; nsh's toasts go through a view's root, and the app runs on
//! without one. See docs/architecture/background.md.
//!
//! The app isn't packaged, so Windows knows it by what it registers for the current user,
//! again at each launch ([`install`]), as the executable may have moved:
//! - `HKCU\Software\Classes\AppUserModelId\<app id>`: the name and icon toasts show, and the
//!   COM class that hears their clicks. No Start menu shortcut is needed.
//! - That class's `LocalServer32`, the command that starts the app when a toast is clicked
//!   once it has quit: the click then comes to the new process.
//!
//! The class is registered with COM from the main thread, in its apartment, so a click comes
//! there, through its message loop: on the app's own process while it runs, rather than a
//! second launch.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::{Path, PathBuf};

use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager, ToastNotifier};
use windows::Win32::Foundation::CLASS_E_NOAGGREGATION;
use windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, CoRegisterClassObject, IClassFactory, IClassFactory_Impl,
    REGCLS_MULTIPLEUSE,
};
use windows::Win32::UI::Notifications::{
    INotificationActivationCallback, INotificationActivationCallback_Impl,
    NOTIFICATION_USER_INPUT_DATA,
};
use windows::core::{BOOL, GUID, HSTRING, IUnknown, Interface as _, PCWSTR, Ref, implement};

use crate::new_mail::Notice;
use crate::system::registry::write_string;

/// The COM class that hears the toasts' clicks: the app's own, the same in every copy.
const CLASS: GUID = GUID::from_u128(0xF208E8D1_C69C_4853_8592_DB71E229554B);
/// What the system passes the app it starts for a click, before COM's `-Embedding`.
pub const ACTIVATED: &str = "-ToastActivated";
/// The app's icon, in its light version (`assets/app-icon/`, 512 × 512), which the toasts
/// show drawn into a PNG.
pub const APP_ICON: &str = include_str!("../../assets/app-icon/catmail-light.svg");
/// The file the toasts' icon is kept in, in the folder [`install`] is given.
const ICON_FILE: &str = "notification-icon.png";
/// Every toast's group: a toast is replaced by its tag and group.
const GROUP: &str = "catmail";
/// The longest tag Windows takes, in UTF-16 units.
const MAX_TAG: usize = 64;

thread_local! {
    /// The main thread's: what hears the clicks, once [`install`]ed.
    static CLICKED: Cell<Option<fn(&str)>> = const { Cell::new(None) };
    static NOTIFIER: RefCell<Option<ToastNotifier>> = const { RefCell::new(None) };
}

/// Registers the app for toasts, as `name` with `icon` (a folder of the app's to keep it
/// in, and the PNG), and hears their clicks: `clicked` gets a clicked toast's tag
/// ([`Notice::tag`]). On the main thread, in its COM apartment, before its message loop
/// runs: a click that launched the app comes then.
pub fn install(name: &str, icon: Option<(&Path, &[u8])>, clicked: fn(&str)) {
    let icon = icon.and_then(|(dir, png)| icon_file(dir, png));
    if let Err(e) = register(name, icon.as_deref()) {
        tracing::warn!(error = %e, "couldn't register the app for notifications");
        return;
    }
    CLICKED.set(Some(clicked));
    let factory: IClassFactory = Factory.into();
    // SAFETY: the class and its factory. The registration lasts as the process does, so
    // its cookie isn't kept.
    let registered =
        unsafe { CoRegisterClassObject(&CLASS, &factory, CLSCTX_LOCAL_SERVER, REGCLS_MULTIPLEUSE) };
    if let Err(e) = registered {
        tracing::warn!(error = %e, "notifications' clicks won't be heard");
    }
    match ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(crate::APP_ID)) {
        Ok(notifier) => NOTIFIER.set(Some(notifier)),
        Err(e) => tracing::warn!(error = %e, "no notifications"),
    }
}

/// Whether toasts can be shown: [`install`] went through. On the main thread.
pub fn installed() -> bool {
    NOTIFIER.with_borrow(Option::is_some)
}

/// `png` in its file in `dir`, written unless it is there already: `None` if it can't be.
fn icon_file(dir: &Path, png: &[u8]) -> Option<PathBuf> {
    let path = dir.join(ICON_FILE);
    if std::fs::read(&path).is_ok_and(|there| there == png) {
        return Some(path);
    }
    match crate::fs::write_atomically(&path, png) {
        Ok(()) => Some(path),
        Err(e) => {
            tracing::warn!(error = %e, path = %path.display(), "couldn't write the notifications' icon");
            None
        }
    }
}

/// Shows `notice`, which replaces the one with its tag. Nothing shows if the user turned
/// the app's notifications off (Settings › System › Notifications). On the main thread,
/// once [`install`]ed.
pub fn show(notice: &Notice) -> windows::core::Result<()> {
    let Some(notifier) = NOTIFIER.with_borrow(Clone::clone) else {
        return Ok(());
    };
    let document = XmlDocument::new()?;
    document.LoadXml(&HSTRING::from(toast_xml(notice)))?;
    let toast = ToastNotification::CreateToastNotification(&document)?;
    if notice.tag.encode_utf16().count() <= MAX_TAG {
        toast.SetTag(&HSTRING::from(&notice.tag))?;
        toast.SetGroup(&HSTRING::from(GROUP))?;
    }
    notifier.Show(&toast)
}

/// The toast showing `notice`. A click hands back its `launch`, the tag, exactly.
fn toast_xml(notice: &Notice) -> String {
    let mut lines = format!("<text>{}</text>", escape(&notice.title));
    if !notice.body.is_empty() {
        lines += &format!("<text>{}</text>", escape(&notice.body));
    }
    format!(
        r#"<toast launch="{}"><visual><binding template="ToastGeneric">{lines}</binding></visual></toast>"#,
        escape(&notice.tag),
    )
}

/// `text` as XML, in an element or a quoted attribute, without what XML can't hold.
fn escape(text: &str) -> String {
    let held = |&c: &char| {
        matches!(c, '\t' | '\n' | '\r') || (c >= ' ' && !matches!(c, '\u{FFFE}' | '\u{FFFF}'))
    };
    let text: String = text.chars().filter(held).collect();
    quick_xml::escape::escape(&text).into_owned()
}

/// Writes what Windows knows the app's toasts by: see the module's documentation.
fn register(name: &str, icon: Option<&Path>) -> std::io::Result<()> {
    let class = format!("{{{CLASS:?}}}");
    let app = format!(r"Software\Classes\AppUserModelId\{}", crate::APP_ID);
    write_string(&app, Some("DisplayName"), name)?;
    write_string(&app, Some("CustomActivator"), &class)?;
    if let Some(icon) = icon {
        write_string(&app, Some("IconUri"), &icon.display().to_string())?;
    }
    let exe = std::env::current_exe()?;
    let server = format!(r"Software\Classes\CLSID\{class}\LocalServer32");
    write_string(&server, None, &format!("\"{}\" {ACTIVATED}", exe.display()))
}

/// Makes the [`Activator`]s for COM.
#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        interface: *const GUID,
        object: *mut *mut c_void,
    ) -> windows::core::Result<()> {
        if outer.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let activator: INotificationActivationCallback = Activator.into();
        // SAFETY: COM's output pointer and the interface it asks for.
        unsafe { activator.query(interface, object) }.ok()
    }

    fn LockServer(&self, _lock: BOOL) -> windows::core::Result<()> {
        Ok(())
    }
}

/// Hears the toasts' clicks, on the main thread.
#[implement(INotificationActivationCallback)]
struct Activator;

impl INotificationActivationCallback_Impl for Activator_Impl {
    fn Activate(
        &self,
        _app: &PCWSTR,
        arguments: &PCWSTR,
        _data: *const NOTIFICATION_USER_INPUT_DATA,
        _count: u32,
    ) -> windows::core::Result<()> {
        // SAFETY: the call's string, or null.
        let tag = if arguments.is_null() {
            String::new()
        } else {
            unsafe { arguments.to_string() }.unwrap_or_default()
        };
        // Synchronously: Windows lets the app take the foreground while it answers.
        match CLICKED.get() {
            Some(clicked) => clicked(&tag),
            None => tracing::warn!(tag, "a notification's click came off the main thread"),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(tag: &str, title: &str, body: &str) -> Notice {
        Notice {
            tag: tag.into(),
            title: title.into(),
            body: body.into(),
        }
    }

    #[test]
    fn the_toast_escapes_text_and_leaves_out_an_empty_body() {
        let xml = toast_xml(&notice("new-mail/1", "<T> & \u{1}\"x\"", ""));
        assert_eq!(
            xml,
            r#"<toast launch="new-mail/1"><visual><binding template="ToastGeneric"><text>&lt;T&gt; &amp; &quot;x&quot;</text></binding></visual></toast>"#
        );
        let xml = toast_xml(&notice("new-mail/1/2", "Ann", "Q&A"));
        assert!(xml.contains("<text>Q&amp;A</text>"), "{xml}");
    }

    #[test]
    fn the_class_is_written_as_the_registry_has_it() {
        let class = format!("{{{CLASS:?}}}");
        assert_eq!(class, "{F208E8D1-C69C-4853-8592-DB71E229554B}");
    }

    #[test]
    fn a_click_hands_the_tag_to_the_app() {
        thread_local! {
            static GOT: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        }
        CLICKED.set(Some(|tag| GOT.with_borrow_mut(|got| got.push(tag.into()))));
        let activator: INotificationActivationCallback = Activator.into();
        let tag = HSTRING::from("new-mail/1/2");
        // SAFETY: a valid string and no input.
        unsafe { activator.Activate(PCWSTR::null(), &tag, &[]) }.unwrap();
        assert_eq!(GOT.take(), ["new-mail/1/2"]);
    }
}
