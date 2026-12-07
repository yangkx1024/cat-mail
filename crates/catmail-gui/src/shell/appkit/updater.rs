//! macOS auto-updater powered by Sparkle 2.
//!
//! - Dynamically loads `Sparkle.framework` from `Contents/Frameworks` (bundled by
//!   `packaging/macos/build-dmg.sh`) so unbundled `cargo run` builds work without Sparkle.
//! - Polls `SUFeedURL` from `Info.plist` (or `CATMAIL_UPDATE_FEED` for testing) and exposes
//!   "Check for Updates…" in the app menu.
//! - Triggers graceful quit on install (`applicationShouldTerminate:`) so composers save
//!   first; cancelling quit defers installation until the app exits.
//! - Posts gentle update notifications while windowless ([`reminders`]) and forwards
//!   Sparkle diagnostics to the app log ([`delegate`]). See `docs/architecture/packaging.md`.

mod delegate;
mod relaunch;
mod reminders;

use std::cell::Cell;

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{MainThreadMarker, msg_send};
use objc2_foundation::{NSBundle, NSString, ns_string};

use self::delegate::Delegate;
pub use self::relaunch::relaunched;
pub use self::reminders::came_back;
use self::reminders::{REMINDER, Reminders};

/// Environment variable overriding the bundle's `SUFeedURL` for testing updates.
const FEED_VAR: &str = "CATMAIL_UPDATE_FEED";

thread_local! {
    /// Singleton updater controller leaked for the lifetime of the process.
    static STARTED: Cell<Option<&'static Updater>> = const { Cell::new(None) };
}

/// Running Sparkle updater instance backing the "Check for Updates…" menu item.
/// Kept alive for the entire process because Sparkle requires it.
pub struct Updater {
    /// Underlying `SPUStandardUpdaterController`.
    controller: Retained<AnyObject>,
    /// Retained here because Sparkle holds weak references to its delegates.
    _delegate: Retained<Delegate>,
    _reminders: Retained<Reminders>,
}

impl Updater {
    /// Returns the `SPUStandardUpdaterController` target for `checkForUpdates:` and
    /// `validateMenuItem:`.
    pub fn controller(&self) -> &AnyObject {
        &self.controller
    }
}

/// Presents the pending update dialog or initiates a manual check on the main thread.
pub fn show() {
    if let Some(updater) = STARTED.get() {
        // SAFETY: `checkForUpdates:` accepts a nullable sender object.
        let () = unsafe { msg_send![updater.controller(), checkForUpdates: None::<&AnyObject>] };
    }
}

/// Handles a click on notification `id` if it is our update reminder, scheduling [`show`]
/// on the main thread. Callable from any thread.
pub fn pressed(id: &str) -> bool {
    let reminder = id == REMINDER;
    if reminder {
        super::invoke(show);
    }
    reminder
}

/// Returns the human-readable `displayVersionString` of an `SUAppcastItem`.
fn version(item: &AnyObject) -> Retained<NSString> {
    // SAFETY: `SUAppcastItem.displayVersionString` is non-null.
    unsafe { msg_send![item, displayVersionString] }
}

/// Loads `Sparkle.framework` and starts the updater if bundled with an update feed.
/// Leaks the returned [`Updater`] so the menu item target remains valid forever.
pub fn start(mtm: MainThreadMarker) -> Option<&'static Updater> {
    let main = NSBundle::mainBundle();
    main.bundleIdentifier()?;
    let feed = std::env::var(FEED_VAR).ok().filter(|feed| !feed.is_empty());
    if feed.is_none()
        && main
            .objectForInfoDictionaryKey(ns_string!("SUFeedURL"))
            .is_none()
    {
        tracing::warn!("the bundle names no update feed; no updates");
        return None;
    }
    let path = format!("{}/Sparkle.framework", main.privateFrameworksPath()?);
    let Some(sparkle) = NSBundle::bundleWithPath(&NSString::from_str(&path)) else {
        tracing::warn!(path, "the bundle has no Sparkle; no updates");
        return None;
    };
    // SAFETY: Loads the bundle's own code-signed framework on the main thread.
    if let Err(e) = unsafe { sparkle.loadAndReturnError() } {
        let error = e.localizedDescription().to_string();
        tracing::warn!(path, error, "couldn't load Sparkle; no updates");
        return None;
    }
    let Some(class) = AnyClass::get(c"SPUStandardUpdaterController") else {
        tracing::warn!(
            path,
            "Sparkle has no SPUStandardUpdaterController; no updates"
        );
        return None;
    };
    let delegate = Delegate::new(mtm, feed.as_deref());
    let reminders = Reminders::new(mtm);
    // SAFETY: Calls Sparkle's designated initializer on the main thread with matching types.
    // `Updater` retains both delegates and is leaked for the life of the process.
    let controller: Option<Retained<AnyObject>> = unsafe {
        msg_send![
            msg_send![class, alloc],
            initWithStartingUpdater: true,
            updaterDelegate: &*delegate,
            userDriverDelegate: &*reminders,
        ]
    };
    let Some(controller) = controller else {
        tracing::warn!("Sparkle's updater didn't start; no updates");
        return None;
    };
    // Log the active feed explicitly because leaving `CATMAIL_UPDATE_FEED` set is a common mistake.
    match &feed {
        Some(feed) => tracing::info!(feed, "updater started, on {FEED_VAR}'s feed"),
        None => tracing::info!("updater started"),
    }
    let updater: &'static Updater = Box::leak(Box::new(Updater {
        controller,
        _delegate: delegate,
        _reminders: reminders,
    }));
    STARTED.set(Some(updater));
    Some(updater)
}
