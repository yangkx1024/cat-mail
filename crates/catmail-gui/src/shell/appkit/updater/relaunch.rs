//! Preserves window visibility across Sparkle update relaunches.
//!
//! Sparkle relaunches the app without a user or login Apple Event. When the login item is
//! enabled, that lack of Apple Event would misclassify the relaunch as a login launch and
//! hide the window. This module saves the current window state in `NSUserDefaults` during
//! `updaterWillRelaunchApplication:` and consumes it once on the next launch if recent.

use std::time::{SystemTime, UNIX_EPOCH};

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use objc2_foundation::{NSString, NSUserDefaults, ns_string};

/// Maximum age in seconds for a recorded relaunch marker to still apply on startup.
const FRESH_SECS: f64 = 120.0;

fn at_key() -> &'static NSString {
    ns_string!("CatmailUpdateRelaunchedAt")
}

fn window_key() -> &'static NSString {
    ns_string!("CatmailUpdateRelaunchedWithWindow")
}

/// Records whether the app currently has a visible window (`Regular` vs `Accessory`
/// activation policy) right before Sparkle relaunches it.
pub fn relaunching(mtm: MainThreadMarker) {
    let window = NSApplication::sharedApplication(mtm).activationPolicy()
        == NSApplicationActivationPolicy::Regular;
    let defaults = NSUserDefaults::standardUserDefaults();
    defaults.setDouble_forKey(now(), at_key());
    defaults.setBool_forKey(window, window_key());
    tracing::info!(window, "relaunching into the update");
}

/// Consumes the relaunch marker once at startup, returning `Some(had_window)` if this
/// launch occurred shortly after [`relaunching`].
pub fn relaunched() -> Option<bool> {
    let defaults = NSUserDefaults::standardUserDefaults();
    let at = defaults.doubleForKey(at_key());
    let window = defaults.boolForKey(window_key());
    defaults.removeObjectForKey(at_key());
    defaults.removeObjectForKey(window_key());
    let relaunched = recent(at, now()).then_some(window);
    if let Some(window) = relaunched {
        tracing::info!(window, "relaunched into the update");
    }
    relaunched
}

/// Reports whether a relaunch timestamp `at` (`0.0` if absent) falls within [`FRESH_SECS`]
/// before `now`.
fn recent(at: f64, now: f64) -> bool {
    at > 0.0 && (0.0..FRESH_SECS).contains(&(now - at))
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_recent_relaunch_is_this_launch() {
        let now = 1_000_000.0;
        assert!(recent(now - 1.0, now));
        assert!(!recent(0.0, now), "none was");
        assert!(!recent(now - FRESH_SECS - 1.0, now), "one that never came");
        assert!(!recent(now + 5.0, now), "the clock went back");
    }
}
