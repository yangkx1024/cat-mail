//! Detects system sleep automatically so background work can catch up via
//! [`Engine::resume`], even when the frontend does not receive OS wake events (for
//! example, `catmail watch`). Runs for the lifetime of the engine because pooled
//! connections also go stale across sleep.
//!
//! On Linux and macOS, the wall clock advances during sleep while the monotonic clock
//! (`Instant`) pauses. Checking both clocks periodically detects when the wall clock jumps
//! much farther than `Instant`. We treat the detection time (up to [`CHECK_EVERY`] after
//! wake) as the wake time so any work started during the gap is safely retried. On
//! platforms where `Instant` includes sleep time (such as Windows), this detector stays
//! silent.

use std::sync::Weak;
use std::time::{Duration, Instant, SystemTime};

use crate::engine::Engine;
use crate::task::Closing;

/// Polling interval for comparing clocks, which bounds the delay to detect a wake.
pub(crate) const CHECK_EVERY: Duration = Duration::from_secs(30);

/// Minimum wall-clock jump beyond `Instant` required to report a sleep. Set high enough to
/// avoid false positives from clock drift or NTP adjustments, which would unnecessarily
/// drop connections and force a full sync. Shorter sleeps go undetected, which only leaves
/// connections to reconnect on timeout and timers slightly late.
const SLEPT: Duration = Duration::from_secs(60);

/// Snapshot of both system clocks taken at the same moment.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Clocks {
    pub wall: SystemTime,
    pub mono: Instant,
}

impl Clocks {
    pub fn now() -> Self {
        Self {
            wall: SystemTime::now(),
            mono: Instant::now(),
        }
    }

    /// Returns whether the system slept between `self` and `later`. Backward wall-clock
    /// jumps return `false`.
    fn slept_until(self, later: Clocks) -> bool {
        let wall = later.wall.duration_since(self.wall).unwrap_or_default();
        wall.saturating_sub(later.mono - self.mono) > SLEPT
    }
}

/// Compares clocks at `every` intervals while the engine lives, calling
/// [`Engine::resume`] after any sleep the frontend has not already reported.
pub(crate) async fn run(
    engine: Weak<Engine>,
    every: Duration,
    mut now: impl FnMut() -> Clocks,
    mut closing: Closing,
) {
    let mut last = now();
    loop {
        tokio::select! {
            () = tokio::time::sleep(every) => {}
            () = closing.closed() => return,
        }
        let clocks = now();
        if last.slept_until(clocks) {
            let Some(engine) = engine.upgrade() else {
                return;
            };
            // Skip if the frontend already resumed, so we do not drop connections and
            // syncs started since waking.
            if engine.since_woke(last.mono) {
                tracing::info!("the computer slept; starting over on new connections");
                engine.resume();
            }
        }
        last = clocks;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(start: Clocks, wall: u64, mono: u64) -> Clocks {
        Clocks {
            wall: start.wall + Duration::from_secs(wall),
            mono: start.mono + Duration::from_secs(mono),
        }
    }

    #[test]
    fn only_a_wall_clock_far_ahead_is_a_sleep() {
        let start = Clocks::now();
        // Both clocks advance together while awake.
        assert!(!start.slept_until(after(start, 30, 30)));
        // Delayed check (busy runtime or stopped process): both clocks advance together.
        assert!(!start.slept_until(after(start, 600, 600)));
        // Small forward NTP adjustment.
        assert!(!start.slept_until(after(start, 35, 30)));
        // Slept for an hour.
        assert!(start.slept_until(after(start, 3630, 30)));

        // Wall clock moved backward.
        let back = Clocks {
            wall: start.wall - Duration::from_secs(3600),
            mono: start.mono + Duration::from_secs(30),
        };
        assert!(!start.slept_until(back));
    }
}
