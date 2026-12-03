//! Sparkle's updater delegate (`SPUUpdaterDelegate`): the feed `CATMAIL_UPDATE_FEED` names,
//! and what Sparkle does, in the app's log. Sparkle logs to the system's log only (os_log,
//! which users would have to export, and which keeps a few days): a check that finds
//! nothing, a download that fails, an update the user skips are in the app's file then.
//! What `Autoupdate` does once the app has quit (installing) stays in the system's log.
//! Sparkle asks it with `respondsToSelector:`, so it needs no protocol of Sparkle's.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{DefinedClass as _, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSObject, NSString, ns_string};

use super::version;

/// `SUError`'s: no update (`didNotFindUpdate` says why), and installing called off.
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
        /// The feed to read instead of the bundle's: nil reads `SUFeedURL`. Sparkle asks
        /// before each check.
        #[unsafe(method_id(feedURLStringForUpdater:))]
        fn feed(&self, _updater: &AnyObject) -> Option<Retained<NSString>> {
            self.ivars().clone()
        }

        #[unsafe(method(updater:didFinishLoadingAppcast:))]
        fn read_feed(&self, _updater: &AnyObject, appcast: &AnyObject) {
            // SAFETY: SUAppcast's items, never nil.
            let items: Retained<NSArray> = unsafe { msg_send![appcast, items] };
            tracing::info!(items = items.count(), "read the update feed");
        }

        /// The update to install: the delta from the version running, if the feed has one
        /// that Sparkle can apply here, else the full archive.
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
            // `SPUUserUpdateChoice`.
            let choice = match choice {
                0 => "skip",
                1 => "install",
                2 => "later",
                _ => "unknown",
            };
            tracing::info!(%choice, version = %version(item), "the user chose");
        }

        /// Again with the full archive if the delta failed to download or to apply: Sparkle
        /// falls back to it on its own.
        #[unsafe(method(updater:willDownloadUpdate:withRequest:))]
        fn downloading(&self, _updater: &AnyObject, item: &AnyObject, _request: &AnyObject) {
            tracing::info!(version = %version(item), delta = is_delta(item), "downloading the update");
        }

        /// The full archive's download (a delta's failing falls back to it, unsaid).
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

        /// Also says whether the app has a window, for the relaunch to open as it was.
        #[unsafe(method(updaterWillRelaunchApplication:))]
        fn relaunching(&self, _updater: &AnyObject) {
            super::relaunch::relaunching(self.mtm());
        }

        /// The cycle ended on an error: also when there was no update (said already), or
        /// installing was called off.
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
            // `SPUUpdateCheck`.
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
    /// Reading `feed`, if not `None`, instead of the bundle's.
    pub fn new(mtm: MainThreadMarker, feed: Option<&str>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(feed.map(NSString::from_str));
        // SAFETY: NSObject's `init`, on a subclass whose ivars are set.
        unsafe { msg_send![super(this), init] }
    }
}

/// Whether an `SUAppcastItem` is a delta update.
fn is_delta(item: &AnyObject) -> bool {
    // SAFETY: SUAppcastItem's.
    unsafe { msg_send![item, isDeltaUpdate] }
}

/// Why `didNotFindUpdate` found none (`SPUNoUpdateFoundReason`), from its error's info.
fn no_update_reason(info: &NSDictionary<NSString, AnyObject>) -> &'static str {
    let reason = info.objectForKey(ns_string!("SUNoUpdateFoundReason"));
    // SAFETY: an NSNumber, as Sparkle puts it there.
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

/// The newest `SUAppcastItem` the feed has, which this Mac may not take, from
/// `didNotFindUpdate`'s error's info.
fn latest_in_feed(info: &NSDictionary<NSString, AnyObject>) -> Option<Retained<AnyObject>> {
    info.objectForKey(ns_string!("SULatestAppcastItemFound"))
}
