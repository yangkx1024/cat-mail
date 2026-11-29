//! The tray on Linux: nsh paints the template in the desktop's appearance (the settings
//! portal's `color-scheme`) only as the tray is set, and doesn't follow it, so the tray is
//! set again as it changes (longbridge/nsh#3685). Also once nsh has read it: until the
//! portal answers, nsh takes GTK's own setting for it, which on many desktops isn't the
//! portal's, and a slow portal (one started for a login's launch) may answer after the
//! first count has set the tray.

use std::cell::{Cell, RefCell};

use nsh_core::prelude::*;
use nsh_platform_linux::gtk4::{gio, glib, prelude::*};

use crate::shell;

thread_local! {
    /// The engine thread's: counts the changes, for the tray to be set again.
    static CHANGES: Cell<Option<Signal<u32>>> = const { Cell::new(None) };
    /// The main thread's: the settings portal, followed for as long as the app runs.
    static PORTAL: RefCell<Option<gio::DBusProxy>> = const { RefCell::new(None) };
}

/// A signal that changes as the desktop's appearance does. In the app's root, once. nsh
/// reads the appearance itself as it paints: only the change matters here.
pub fn appearance_changes() -> Signal<u32> {
    let changes = signal(0);
    CHANGES.set(Some(changes));
    drop(run_on_main_thread(follow_portal));
    changes
}

/// Hears the settings portal's `color-scheme` change, which the panel and nsh's painting
/// follow: the app's own appearance (Settings) can differ. Reads it too, once: nsh asked
/// at launch, before this, and the portal answers in order, so by this answer nsh has
/// its own. On the main thread.
fn follow_portal() {
    gio::DBusProxy::for_bus(
        gio::BusType::Session,
        gio::DBusProxyFlags::DO_NOT_LOAD_PROPERTIES,
        None,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Settings",
        gio::Cancellable::NONE,
        |proxy| {
            let proxy = match proxy {
                Ok(proxy) => proxy,
                Err(e) => return tracing::info!(error = %e, "no settings portal"),
            };
            proxy.connect_g_signal(|_, _, signal, params| {
                if signal == "SettingChanged"
                    && let Some((namespace, key, _)) =
                        params.get::<(String, String, glib::Variant)>()
                    && namespace == "org.freedesktop.appearance"
                    && key == "color-scheme"
                {
                    changed();
                }
            });
            proxy.call(
                "ReadOne",
                Some(&("org.freedesktop.appearance", "color-scheme").to_variant()),
                gio::DBusCallFlags::NONE,
                1000,
                gio::Cancellable::NONE,
                |reply| match reply {
                    Ok(_) => changed(),
                    Err(e) => tracing::info!(error = %e, "the portal has no color scheme"),
                },
            );
            PORTAL.with_borrow_mut(|portal| *portal = Some(proxy));
        },
    );
}

/// The appearance changed, or nsh has read it: the tray is set again. From the main
/// thread.
fn changed() {
    shell::in_app(|| {
        if let Some(changes) = CHANGES.get() {
            changes.update(|n| *n = n.wrapping_add(1));
        }
    });
}
