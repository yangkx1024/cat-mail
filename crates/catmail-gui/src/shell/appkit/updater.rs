//! Updates, from Sparkle 2: the framework the bundle carries in `Contents/Frameworks`
//! (`packaging/macos/build-dmg.sh` puts it there), loaded at run time rather than linked,
//! so a binary run on its own (`cargo run`) needs none, and has no updater.
//!
//! Sparkle reads the feed `SUFeedURL` names (Info.plist) on its own schedule, asks the
//! user before its first automatic check, and shows its own windows; "Check for Updates…"
//! in the app menu checks now. Installing quits the app as the Dock's Quit does (a quit
//! Apple Event, then `applicationShouldTerminate:`), so the composers save first, and a
//! quit called off leaves the update to be installed once the app quits.
//! `CATMAIL_UPDATE_FEED` names another feed, for trying an update out. While the app runs
//! without a window, an update a scheduled check finds is a notification first
//! ([`reminders`]). What Sparkle does goes in the app's log ([`delegate`]). See
//! docs/architecture/packaging.md.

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

/// The feed to read instead of the bundle's, for trying an update out.
const FEED_VAR: &str = "CATMAIL_UPDATE_FEED";

thread_local! {
    /// The updater, once started.
    static STARTED: Cell<Option<&'static Updater>> = const { Cell::new(None) };
}

/// Sparkle's updater, running: the target of "Check for Updates…". Kept for the whole
/// process, as Sparkle expects of it.
pub struct Updater {
    /// An `SPUStandardUpdaterController`.
    controller: Retained<AnyObject>,
    /// Kept here, as the one below: Sparkle holds its delegates weakly.
    _delegate: Retained<Delegate>,
    _reminders: Retained<Reminders>,
}

impl Updater {
    /// What "Check for Updates…" sends `checkForUpdates:` to. It also answers
    /// `validateMenuItem:`: the item is off while a check is under way.
    pub fn controller(&self) -> &AnyObject {
        &self.controller
    }
}

/// Shows the update found, in front, or checks for one if there is none: what clicking
/// the reminder does. On the main thread.
pub fn show() {
    if let Some(updater) = STARTED.get() {
        // SAFETY: the controller's action, which takes a sender, here none.
        let () = unsafe { msg_send![updater.controller(), checkForUpdates: None::<&AnyObject>] };
    }
}

/// Whether the notification called `id` is the update's reminder: if so, a press of it
/// shows the update, on the main thread. From any thread.
pub fn pressed(id: &str) -> bool {
    let reminder = id == REMINDER;
    if reminder {
        super::invoke(show);
    }
    reminder
}

/// An `SUAppcastItem`'s version for people.
fn version(item: &AnyObject) -> Retained<NSString> {
    // SAFETY: SUAppcastItem's, never nil.
    unsafe { msg_send![item, displayVersionString] }
}

/// Starts Sparkle's updater, if the app is bundled with Sparkle and a feed: else there is
/// nothing to update, and no menu item to show. Never dropped: the menu item doesn't
/// retain its target.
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
    // SAFETY: the bundle's own framework, signed with it, loaded on the main thread.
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
    // SAFETY: Sparkle's initializer, with the types it declares (a BOOL, the updater's
    // delegate and the user driver's), on the main thread. The delegates live as long as
    // the controller: both are kept in `Updater`, which is leaked.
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
    // Which feed, in the log: one from the variable is easy to leave set by mistake.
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
