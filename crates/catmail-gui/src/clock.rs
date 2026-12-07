//! System clock and calendar tracking for formatting message dates in the user's locale
//! and time zone.

use std::time::Duration;

use crate::shell::Window;
use catmail_frontend::format::{self, Calendar, Clock, Hours};
use nsh_core::prelude::*;

/// Returns the user's time zone and 12/24-hour clock setting. Subscribes to system
/// locale changes so displayed times update when settings or time zones change.
pub fn clock(w: Window) -> Clock {
    clocks(w).clock.get()
}

/// Returns today's date in the user's time zone. Subscribes to date rollovers and time zone
/// changes.
pub fn calendar(w: Window) -> Calendar {
    clocks(w).calendar.get()
}

/// Per-window cached clock and calendar memos, initialized lazily to avoid repeated locale
/// and tzdb lookups.
#[derive(Clone, Copy)]
struct Clocks {
    clock: Memo<Clock>,
    calendar: Memo<Calendar>,
}

#[derive(Clone, Copy, Default)]
struct Shared(Option<Clocks>);

/// Maximum interval between calendar checks. Timers pause during system sleep, which can
/// skip past midnight without firing.
const DAY_CHECK: Duration = Duration::from_secs(10 * 60);

fn clocks(w: Window) -> Clocks {
    if let Some(clocks) = w.local::<Shared>().with_untracked(|s| s.0) {
        return clocks;
    }
    // Bind memos to the window scope rather than the first caller's reactive scope.
    let clocks = w.run(|| {
        let clock = computed(|| {
            let settings = locale_settings();
            let hours = if settings.hour_cycle.twelve_hour() {
                Hours::Twelve
            } else {
                Hours::TwentyFour
            };
            Clock {
                zone: format::zone(settings.time_zone.as_str()),
                hours,
            }
        });
        let checked = signal(0u64);
        let calendar = computed(move || {
            checked.get();
            clock.with(|c| Calendar::now(&c.zone))
        });
        spawn(async move {
            loop {
                let zone = clock.with_untracked(|c| c.zone.clone());
                let wait = format::until_tomorrow(&zone).map_or(DAY_CHECK, |d| d.min(DAY_CHECK));
                timer(wait).await;
                checked.update(|n| *n += 1);
            }
        });
        Clocks { clock, calendar }
    });
    w.local::<Shared>().set(Shared(Some(clocks)));
    clocks
}
