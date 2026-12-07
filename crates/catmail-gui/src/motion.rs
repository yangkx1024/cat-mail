//! Shared motion tokens and layout transitions. Every transition resolves immediately when
//! reduced motion is enabled.

use std::time::Duration;

use nsh_base::{CollapsibleElement, collapsible};
use nsh_core::element::{LayoutAnimation, LayoutCurve, LayoutTransition};
use nsh_core::prelude::*;

use crate::icons::{Icon, icon};
use crate::shell::Window;

/// Standard transition duration for sliding rows and rotating chevrons.
const BASE_MS: f32 = 240.0;
/// Exit duration, faster than entrance.
const FAST_MS: f32 = 180.0;
/// Total duration to await [`GLIDE`], including a one-frame buffer.
const GLIDE_OVER_MS: f32 = BASE_MS + 20.0;

/// Layout animation that fades in added elements and eases updated elements between frames.
const GLIDE: LayoutAnimation = LayoutAnimation {
    create: Some(LayoutTransition::new(LayoutCurve::EaseOut, BASE_MS)),
    update: Some(LayoutTransition::new(LayoutCurve::EaseInEaseOut, BASE_MS)),
    delete: None,
};

/// Invokes `act` whenever `on` changes value, skipping the initial value.
fn on_toggle(on: impl Fn() -> bool + 'static, act: impl Fn() + 'static) {
    let was = stored(untracked(&on));
    effect(move || {
        let now = on();
        if was.replace(now) != now {
            untracked(&act);
        }
    });
}

/// Suppresses [`glide_rows`] animations while `true` ([`still_rows`]).
#[derive(Clone, Copy, Default, PartialEq)]
struct RowsStill(bool);

/// Suppresses [`glide_rows`] animations while `still` is true.
///
/// Used when a list changes shape simultaneously with a compensating scroll adjustment
/// (`list::follow_selection`). Because nsh does not shift layout animations alongside scroll
/// offsets, animating those rows would leave the list scrolled past its start. Adjacent
/// commits and pane transitions ([`glide_when`]) continue to animate normally.
pub fn still_rows(w: Window, still: bool) {
    w.local::<RowsStill>().set(RowsStill(still));
}

/// Animates list row additions, removals, and reorderings in the current commit unless
/// reduced motion or [`still_rows`] is active. Later [`glide_when`] calls in the same turn
/// override this animation because nsh applies the last animation requested per commit.
pub fn glide_rows(w: Window) {
    if reduce_motion() || w.local::<RowsStill>().get_untracked().0 {
        return;
    }
    animate_layout(LayoutAnimation {
        delete: Some(LayoutTransition::new(LayoutCurve::EaseIn, FAST_MS)),
        ..GLIDE
    });
}

/// Animates the entire layout commit whenever `on` toggles (for example, opening or closing
/// the reader pane while `list::follow_selection` keeps the list aligned).
pub fn glide_when(on: impl Fn() -> bool + 'static) {
    on_toggle(on, || {
        if reduce_motion() {
            return;
        }
        animate_layout(GLIDE);
        meter_frames("glide", GLIDE_OVER_MS);
    });
}

/// Waits until a [`glide_when`] animation finishes, returning immediately if reduced motion
/// is enabled.
pub async fn glide_over() {
    if !reduce_motion() {
        timer(Duration::from_millis(GLIDE_OVER_MS as u64)).await;
    }
}

/// When `CATMAIL_GUI_FRAMES` is set, logs frame timings over `ms` milliseconds to the
/// `catmail_gui` log and stderr (first-frame latency, frame gaps, and missed frames).
fn meter_frames(what: &'static str, ms: f32) {
    if std::env::var_os("CATMAIL_GUI_FRAMES").is_none() {
        return;
    }
    let asked = nsh_core::time::now();
    let until = asked + Duration::from_millis(ms as u64);
    spawn(async move {
        let mut frames = Vec::new();
        loop {
            let at = next_frame().await;
            frames.push(at);
            if at >= until {
                break;
            }
        }
        let gaps: Vec<f64> = frames
            .windows(2)
            .map(|w| (w[1] - w[0]).as_secs_f64() * 1000.0)
            .collect();
        let first_ms = (frames[0] - asked).as_secs_f64() * 1000.0;
        let Some(stats) = FrameStats::of(gaps) else {
            return;
        };
        let FrameStats {
            fps,
            p50,
            p95,
            max,
            missed,
        } = stats;
        let summary = format!(
            "{} frames, first {first_ms:.1} ms, {fps:.1} fps, \
             gap p50 {p50:.1} / p95 {p95:.1} / max {max:.1} ms, {missed} missed",
            frames.len(),
        );
        tracing::info!(what, "animation frames: {summary}");
        eprintln!("[frames] {what}: {summary}");
    });
}

/// Summary statistics of frame intervals during an animation.
#[derive(Debug, PartialEq)]
struct FrameStats {
    fps: f64,
    p50: f64,
    p95: f64,
    max: f64,
    /// Estimated missed frames (`n - 1` per gap of `n` median display periods). Uses the
    /// median period rather than the minimum so an early frame after a late one does not
    /// make normal frames look missed.
    missed: u32,
}

impl FrameStats {
    fn of(mut gaps: Vec<f64>) -> Option<Self> {
        if gaps.is_empty() {
            return None;
        }
        gaps.sort_by(f64::total_cmp);
        let at = |q: f64| gaps[((gaps.len() - 1) as f64 * q).round() as usize];
        let period = at(0.5).max(1.0);
        let missed = gaps
            .iter()
            .filter(|g| **g > period * 1.5)
            .map(|g| (g / period).round() as u32 - 1)
            .sum();
        Some(Self {
            fps: gaps.len() as f64 * 1000.0 / gaps.iter().sum::<f64>(),
            p50: at(0.5),
            p95: at(0.95),
            max: gaps[gaps.len() - 1],
            missed,
        })
    }
}

/// Builds a collapsible container that animates its clipped height open and closed.
pub fn fold(open: impl Fn() -> bool + 'static) -> CollapsibleElement {
    collapsible().open(open).reveal(true)
}

/// Renders a chevron that points right when `open` is false and rotates downward when true.
pub fn chevron(open: impl Fn() -> bool + 'static, size: f32) -> Svg {
    icon(|| Icon::ChevronRight, size)
        .rotate(move || deg(if open() { 90.0 } else { 0.0 }))
        .transition_transform()
        .duration(BASE_MS)
        .ease_in_out()
}

#[cfg(test)]
mod tests {
    use super::FrameStats;

    #[test]
    fn frame_stats_count_the_frames_a_long_gap_missed() {
        // At 60 Hz: one gap of three periods misses two frames.
        let s = FrameStats::of(vec![16.7, 16.7, 50.1, 16.7]).unwrap();
        assert_eq!(s.missed, 2);
        assert_eq!(s.max, 50.1);
        assert_eq!(s.p50, 16.7);
        assert!((s.fps - 4.0 * 1000.0 / 100.2).abs() < 1e-9);
    }

    #[test]
    fn frame_stats_take_an_early_frame_for_no_period() {
        // An 11 ms frame following a late 22 ms frame must not count normal gaps as missed.
        let s = FrameStats::of(vec![16.6, 22.2, 11.0, 16.6, 16.7, 16.6]).unwrap();
        assert_eq!(s.missed, 0);
    }

    #[test]
    fn frame_stats_of_no_gaps_is_nothing() {
        assert_eq!(FrameStats::of(vec![]), None);
    }
}
