//! macOS login-item management via `SMAppService.mainApp` and launch Apple Event inspection.

use std::path::Path;

use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::AnyClass;
use objc2_foundation::{NSAppleEventDescriptor, NSAppleEventManager, NSBundle};
use objc2_service_management::{SMAppService, SMAppServiceStatus};

use super::{Error, State};

/// Converts a 4-byte Apple Event code into its big-endian integer value.
const fn code(chars: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*chars)
}

/// Apple Event ID for `kAEOpenApplication`.
const OPEN_APPLICATION: u32 = code(b"oapp");
/// Apple Event parameter `keyAEPropData` indicating why the app opened.
const PROP_DATA: u32 = code(b"prdt");
/// Apple Event descriptor `keyAELaunchedAsLogInItem`.
const LAUNCHED_AS_LOGIN_ITEM: u32 = code(b"lgit");
/// Apple Event attribute `keySenderPIDAttr`.
const SENDER_PID: u32 = code(b"spid");

pub fn available(_config: Option<&Path>) -> bool {
    has_login_item()
}

fn has_login_item() -> bool {
    // `SMAppService` requires macOS 13+; checking the class avoids panicking on the macOS 12 deployment target.
    AnyClass::get(c"SMAppService").is_some() && NSBundle::mainBundle().bundleIdentifier().is_some()
}

fn service() -> Option<Retained<SMAppService>> {
    // SAFETY: `has_login_item()` verifies `SMAppService` exists; `mainAppService` returns a fresh retained handle.
    has_login_item().then(|| unsafe { SMAppService::mainAppService() })
}

fn state_of(service: &SMAppService) -> State {
    // SAFETY: Reading `status` is thread-safe on `SMAppService`.
    match unsafe { service.status() } {
        SMAppServiceStatus::Enabled => State::On,
        SMAppServiceStatus::RequiresApproval => State::NeedsApproval,
        _ => State::Off,
    }
}

pub fn state(_config: Option<&Path>) -> State {
    now()
}

fn now() -> State {
    service().map_or(State::Off, |service| state_of(&service))
}

pub fn set(_config: Option<&Path>, on: bool) -> (State, Result<(), Error>) {
    let Some(service) = service() else {
        return (State::Off, Err(Error("This app has no login item.".into())));
    };
    // SAFETY: `service` holds a valid `SMAppService` instance for the main app.
    let done = unsafe {
        if on {
            service.registerAndReturnError()
        } else {
            service.unregisterAndReturnError()
        }
    };
    let state = state_of(&service);
    if state == State::NeedsApproval {
        // SAFETY: `service` exists, which guarantees `SMAppService` is available; opens System Settings.
        unsafe { SMAppService::openSystemSettingsLoginItems() };
    }
    let done = match done {
        Ok(()) => Ok(()),
        // Ignore redundant register/unregister errors when the login item is already in the requested state.
        Err(_) if state == if on { State::On } else { State::Off } => Ok(()),
        Err(e) => {
            let why = e.localizedDescription().to_string();
            tracing::warn!(on, error = why, "couldn't change the login item");
            Err(Error(why))
        }
    };
    (state, done)
}

/// Reports whether the system launched this process as a login item.
///
/// Modern `SMAppService.mainApp` launches are started by `launchd` without a sender event,
/// so an unsolicited launch while the login item is enabled counts as a login launch. Shell
/// launches share that behavior when the login item is enabled; launching the app again
/// reveals the main window.
pub fn launched_at_login() -> bool {
    let opened = opened_as_login_item();
    let at_login = opened.unwrap_or_else(|| now() == State::On);
    // Log the event details to help distinguish real login launches during debugging.
    tracing::info!(?opened, at_login, "launched");
    at_login
}

/// Checks whether another process opened the app and whether it did so as a login item.
///
/// Returns `None` when AppKit sends itself an empty `kAEOpenApplication` event (indicating a
/// `launchd` or shell launch) rather than an external launch from Finder, Dock, or `open`.
fn opened_as_login_item() -> Option<bool> {
    let event = NSAppleEventManager::sharedAppleEventManager().currentAppleEvent()?;
    type Descriptor = Option<Retained<NSAppleEventDescriptor>>;
    // SAFETY: Method signatures match CoreServices descriptors (`u32` event IDs and `NSAppleEventDescriptor` results).
    let (id, why, sender): (u32, Descriptor, Descriptor) = unsafe {
        (
            msg_send![&*event, eventID],
            msg_send![&*event, paramDescriptorForKeyword: PROP_DATA],
            msg_send![&*event, attributeDescriptorForKeyword: SENDER_PID],
        )
    };
    let opening = id == OPEN_APPLICATION;
    let as_login_item = why.is_some_and(|why| why.enumCodeValue() == LAUNCHED_AS_LOGIN_ITEM);
    let own = sender.is_some_and(|pid| u32::try_from(pid.int32Value()) == Ok(std::process::id()));
    if opening && own && !as_login_item {
        None
    } else {
        Some(opening && as_login_item)
    }
}
