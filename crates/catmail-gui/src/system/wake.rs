//! System sleep/wake listener that notifies the engine immediately upon resume
//! (`MailClient::resume`) to reconnect and sync without waiting up to 30 seconds for timer
//! drift detection.
//!
//! - Linux: logind `PrepareForSleep(false)` on the system D-Bus.
//! - macOS: `NSWorkspaceDidWakeNotification`.
//! - Windows: `PBT_APMRESUMEAUTOMATIC` via power notifications.
//!
//! Runs from engine startup until shutdown. See `docs/architecture/background.md`.

use crate::engine;

fn woke() {
    // Skip resuming if the engine is already shutting down.
    if let Some(client) = engine::open() {
        client.resume();
    }
}

pub use self::platform::follow;

#[cfg(target_os = "linux")]
mod platform {
    use std::cell::RefCell;

    use nsh_platform_linux::gtk4::{gio, glib};

    thread_local! {
        /// Retained D-Bus subscription keeping the logind signal active for the process.
        static SUBSCRIPTION: RefCell<Option<gio::SignalSubscription>> =
            const { RefCell::new(None) };
    }

    /// Subscribes to logind wake signals on the main thread.
    pub fn follow() {
        gio::bus_get(gio::BusType::System, gio::Cancellable::NONE, |bus| {
            let bus = match bus {
                Ok(bus) => bus,
                Err(e) => return tracing::info!(error = %e, "no system bus to hear wakes on"),
            };
            let subscription = bus.subscribe_to_signal(
                Some("org.freedesktop.login1"),
                Some("org.freedesktop.login1.Manager"),
                Some("PrepareForSleep"),
                Some("/org/freedesktop/login1"),
                None,
                gio::DBusSignalFlags::NONE,
                |signal| {
                    if woke_from(signal.parameters) {
                        super::woke();
                    }
                },
            );
            SUBSCRIPTION.with_borrow_mut(|held| *held = Some(subscription));
        });
    }

    /// Returns `true` only on wake (`PrepareForSleep` emits `true` before sleep and `false`
    /// after).
    pub(super) fn woke_from(parameters: &glib::Variant) -> bool {
        parameters.get::<(bool,)>() == Some((false,))
    }
}

#[cfg(target_os = "macos")]
// AppKit notification registration requires `unsafe`.
#[allow(unsafe_code)]
mod platform {
    use std::cell::RefCell;
    use std::ptr::NonNull;

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{NSWorkspace, NSWorkspaceDidWakeNotification};
    use objc2_foundation::{NSNotification, NSObjectProtocol};

    thread_local! {
        /// Retained observer token kept alive for the lifetime of the app.
        static OBSERVER: RefCell<Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>> =
            const { RefCell::new(None) };
    }

    /// Subscribes to `NSWorkspace` wake notifications on the main thread.
    pub fn follow() {
        let block = RcBlock::new(|_: NonNull<NSNotification>| super::woke());
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        // SAFETY: Standard AppKit constant with no object filter; the block only touches the
        // `Sync` engine handle, and `queue: None` delivers on the main posting thread.
        let observer = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceDidWakeNotification),
                None,
                None,
                &block,
            )
        };
        OBSERVER.with_borrow_mut(|held| *held = Some(observer));
    }
}

#[cfg(windows)]
// Win32 power-notification registration requires `unsafe`.
#[allow(unsafe_code)]
mod platform {
    use std::ffi::c_void;

    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Power::{
        DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, PowerRegisterSuspendResumeNotification,
    };
    use windows::Win32::UI::WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC};

    /// Registers a power-resume callback once on the main thread for the process lifetime.
    pub fn follow() {
        // Leak subscription parameters so Windows can read them for the life of the process.
        let parameters = Box::leak(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
            Callback: Some(power_changed),
            Context: std::ptr::null_mut(),
        }));
        let mut subscription = std::ptr::null_mut();
        // SAFETY: `parameters` lives forever and `power_changed` only reads the `Sync`
        // engine handle from whichever thread Windows invokes it on.
        let result = unsafe {
            PowerRegisterSuspendResumeNotification(
                DEVICE_NOTIFY_CALLBACK,
                HANDLE(std::ptr::from_mut(parameters).cast()),
                &mut subscription,
            )
        };
        if result.is_err() {
            tracing::info!(error = ?result, "couldn't hear wakes");
        }
    }

    /// Handles `PBT_APMRESUMEAUTOMATIC` only; user-initiated wakes also emit
    /// `PBT_APMRESUMESUSPEND` afterward, so handling both would double-trigger.
    unsafe extern "system" fn power_changed(
        _context: *const c_void,
        kind: u32,
        _setting: *const c_void,
    ) -> u32 {
        if kind == PBT_APMRESUMEAUTOMATIC {
            super::woke();
        }
        0
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use nsh_platform_linux::gtk4::glib::prelude::*;

    use super::platform::woke_from;

    #[test]
    fn only_the_signal_after_the_sleep_is_a_wake() {
        assert!(woke_from(&(false,).to_variant()));
        assert!(!woke_from(&(true,).to_variant()));
        assert!(!woke_from(&().to_variant()));
    }
}
