//! Whether the app had a window when Sparkle relaunched it into an update, for the
//! relaunch to open as it was. Nobody opens the relaunched app (no Apple Event of the
//! Dock's or the login's), which, with the login item on, would otherwise be taken for
//! the login's launch and open with no window.
//!
//! Kept in the app's user defaults from Sparkle's `updaterWillRelaunchApplication:` to
//! the next launch, which takes it out. Only a recent one counts: a relaunch that never
//! came leaves one behind, which a later launch mustn't follow.

use std::time::{SystemTime, UNIX_EPOCH};

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use objc2_foundation::{NSString, NSUserDefaults, ns_string};

/// How long after Sparkle relaunches the app the next launch is taken for the relaunch.
const FRESH_SECS: f64 = 120.0;

fn at_key() -> &'static NSString {
    ns_string!("CatmailUpdateRelaunchedAt")
}

fn window_key() -> &'static NSString {
    ns_string!("CatmailUpdateRelaunchedWithWindow")
}

/// Sparkle is about to relaunch the app: whether it has a window now (it is a regular
/// app, with a Dock icon, while it has one; an accessory one while it runs on without).
pub fn relaunching(mtm: MainThreadMarker) {
    let window = NSApplication::sharedApplication(mtm).activationPolicy()
        == NSApplicationActivationPolicy::Regular;
    let defaults = NSUserDefaults::standardUserDefaults();
    defaults.setDouble_forKey(now(), at_key());
    defaults.setBool_forKey(window, window_key());
    tracing::info!(window, "relaunching into the update");
}

/// Once, at launch: `Some(window)` if this is Sparkle's relaunch, `window` saying
/// whether the app had one.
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

/// Whether a relaunch at `at` (0 for none) is the one this launch is, at `now`.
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
