//! Sparkle `SPUUpdaterDelegate` forwarding feed overrides and update events to the app log.
//!
//! Sparkle logs only to `os_log` (which expires after a few days and requires manual
//! export), so this delegate records update checks, downloads, and user choices in
//! catmail's log file. Post-quit installation logs from `Autoupdate` remain in `os_log`.
//! Sparkle probes methods via `respondsToSelector:`, so no protocol declaration is needed.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{DefinedClass as _, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSObject, NSString, ns_string};

use super::version;

/// `SUError` codes for "no update found" (already logged) and cancelled installation.
const NO_UPDATE: isize = 1001;
const INSTALLATION_CANCELED: isize = 4007;

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "CatmailUpdaterDelegate"]
    #[ivars = Option<Retained<NSString>>]
    pub struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    impl Delegate {
        /// Returns the `CATMAIL_UPDATE_FEED` override URL, or `nil` to read `SUFeedURL`.
        #[unsafe(method_id(feedURLStringForUpdater:))]
        fn feed(&self, _updater: &AnyObject) -> Option<Retained<NSString>> {
            self.ivars().clone()
        }

        #[unsafe(method(updater:didFinishLoadingAppcast:))]
        fn read_feed(&self, _updater: &AnyObject, appcast: &AnyObject) {
            // SAFETY: `SUAppcast.items` is always a valid `NSArray`.
            let items: Retained<NSArray> = unsafe { msg_send![appcast, items] };
            tracing::info!(items = items.count(), "read the update feed");
        }

        /// Logs the update candidate (a delta package if applicable, otherwise the full archive).
        #[unsafe(method(updater:didFindValidUpdate:))]
        fn found(&self, _updater: &AnyObject, item: &AnyObject) {
            tracing::info!(version = %version(item), delta = is_delta(item), "an update is out");
        }

        #[unsafe(method(updaterDidNotFindUpdate:error:))]
        fn found_none(&self, _updater: &AnyObject, error: &NSError) {
            let info = error.userInfo();
            let latest = latest_in_feed(&info).map(|item| version(&item).to_string());
            tracing::info!(reason = no_update_reason(&info), latest, "no update");
        }

        #[unsafe(method(updater:userDidMakeChoice:forUpdate:state:))]
        fn chose(&self, _updater: &AnyObject, choice: isize, item: &AnyObject, _state: &AnyObject) {
            // Maps `SPUUserUpdateChoice` enum values.
            let choice = match choice {
                0 => "skip",
                1 => "install",
                2 => "later",
                _ => "unknown",
            };
            tracing::info!(%choice, version = %version(item), "the user chose");
        }

        /// Logs each download start; Sparkle retries with the full archive if a delta fails.
        #[unsafe(method(updater:willDownloadUpdate:withRequest:))]
        fn downloading(&self, _updater: &AnyObject, item: &AnyObject, _request: &AnyObject) {
            tracing::info!(version = %version(item), delta = is_delta(item), "downloading the update");
        }

        /// Logs full-archive download failures (delta failures fall back silently).
        #[unsafe(method(updater:failedToDownloadUpdate:error:))]
        fn download_failed(&self, _updater: &AnyObject, item: &AnyObject, error: &NSError) {
            tracing::warn!(
                version = %version(item),
                domain = %error.domain(),
                code = error.code(),
                error = %error.localizedDescription(),
                "couldn't download the update"
            );
        }

        #[unsafe(method(updater:willInstallUpdate:))]
        fn installing(&self, _updater: &AnyObject, item: &AnyObject) {
            tracing::info!(version = %version(item), "installing the update");
        }

        /// Records whether a window was open before Sparkle relaunches the app.
        #[unsafe(method(updaterWillRelaunchApplication:))]
        fn relaunching(&self, _updater: &AnyObject) {
            super::relaunch::relaunching(self.mtm());
        }

        /// Logs update aborts, suppressing `NO_UPDATE` because `found_none` already logged it.
        #[unsafe(method(updater:didAbortWithError:))]
        fn aborted(&self, _updater: &AnyObject, error: &NSError) {
            match error.code() {
                NO_UPDATE => {}
                INSTALLATION_CANCELED => tracing::info!(
                    error = %error.localizedDescription(),
                    "installing the update called off"
                ),
                code => tracing::warn!(
                    domain = %error.domain(),
                    code,
                    error = %error.localizedDescription(),
                    "updating stopped"
                ),
            }
        }

        #[unsafe(method(updater:didFinishUpdateCycleForUpdateCheck:error:))]
        fn finished(&self, _updater: &AnyObject, check: isize, error: Option<&NSError>) {
            // Maps `SPUUpdateCheck` enum values.
            let check = match check {
                0 => "user",
                1 => "background",
                2 => "information",
                _ => "unknown",
            };
            let code = error.map(|error| error.code());
            tracing::info!(check, code, "update cycle finished");
        }
    }
);

impl Delegate {
    /// Creates a delegate overriding the feed URL with `feed` when `Some`.
    pub fn new(mtm: MainThreadMarker, feed: Option<&str>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(feed.map(NSString::from_str));
        // SAFETY: `NSObject`'s `init` called on an allocated subclass with initialized ivars.
        unsafe { msg_send![super(this), init] }
    }
}

/// Reports whether an `SUAppcastItem` is a binary delta update.
fn is_delta(item: &AnyObject) -> bool {
    // SAFETY: `SUAppcastItem.isDeltaUpdate` returns a `BOOL`.
    unsafe { msg_send![item, isDeltaUpdate] }
}

/// Maps Sparkle's `SPUNoUpdateFoundReason` in `error.userInfo` to a log string.
fn no_update_reason(info: &NSDictionary<NSString, AnyObject>) -> &'static str {
    let reason = info.objectForKey(ns_string!("SUNoUpdateFoundReason"));
    // SAFETY: Sparkle stores `SUNoUpdateFoundReason` as an `NSNumber`.
    let reason: Option<i32> = reason.map(|reason| unsafe { msg_send![&*reason, intValue] });
    match reason {
        Some(1) => "on the latest version",
        Some(2) => "newer than the latest version",
        Some(3) => "macOS too old",
        Some(4) => "macOS too new",
        Some(5) => "hardware not supported",
        _ => "unknown",
    }
}

/// Returns the newest `SUAppcastItem` in the feed (even if incompatible with this Mac).
fn latest_in_feed(info: &NSDictionary<NSString, AnyObject>) -> Option<Retained<AnyObject>> {
    info.objectForKey(ns_string!("SULatestAppcastItemFound"))
}
