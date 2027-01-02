//! Overlay horizontal scrollbar for a web view wider than its pane
//! (`catmail_frontend::html::Sideways`).
//!
//! Because the web view matches its page's full height, the page's built-in horizontal
//! scrollbar sits at the bottom of the message. This bar pins to the bottom of the
//! enclosing scroll pane instead, matching native scroll indicator visibility, fading, and
//! drag behavior.

use std::time::Duration;

use catmail_frontend::html;
use nsh_core::element::ElementRef;
use nsh_core::prelude::*;
use nsh_core::time::{Instant, now};

/// Delay after the last scroll (ms) and fade-out duration matching native scroll indicators.
const HOLD: u64 = 700;
const FADE: f32 = 300.0;

/// Scrollbar thumb thickness matching native scroll indicators (thicker on macOS).
#[cfg(target_os = "macos")]
const THICK: f32 = 6.0;
#[cfg(not(target_os = "macos"))]
const THICK: f32 = nsh_core::scroll::INDICATOR_THICK.0;

/// Padding between the scrollbar thumb and pane edges.
const EDGE: f32 = 2.0;

/// Hit-target height along the bottom edge, wider than the visible thumb for easier grabbing.
const GRAB: f32 = 12.0;

/// Horizontal hover reveal margin around the thumb on Linux, matching native scrollbars.
#[cfg(not(target_os = "macos"))]
const SLOP: f32 = 4.0;

/// State and overlay bar ([`Self::around`]) for a single web view's horizontal scroll.
#[derive(Clone, Copy)]
pub struct Sideways {
    /// Target web view scrolled via injected JS.
    pub(super) web: ElementRef,
    /// Latest horizontal scroll metrics reported by the page.
    at: Signal<html::Sideways>,
    /// Available horizontal track width in points.
    rail: Signal<f32>,
    /// True while scrolling or briefly afterward.
    active: Signal<bool>,
    over: Signal<bool>,
    /// Enclosing pane height for bottom-edge hit testing on Linux.
    #[cfg(not(target_os = "macos"))]
    height: Stored<f32>,
    /// Starting scroll offset while dragging the thumb.
    drag: Signal<Option<f32>>,
    /// Deadline to hide the bar; updated on each scroll while a single timer runs.
    hides_at: Stored<Option<Instant>>,
    opacity: AnimatedValue,
}

impl Sideways {
    pub fn new() -> Self {
        Self {
            web: element_ref(),
            at: signal(html::Sideways::default()),
            rail: signal(0.0),
            active: signal(false),
            over: signal(false),
            #[cfg(not(target_os = "macos"))]
            height: stored(0.0),
            drag: signal(None),
            hides_at: stored(None),
            opacity: animated_value(0.0),
        }
    }

    /// Updates horizontal metrics from the page and reveals the bar when scroll offset
    /// changes. Preserves the local drag offset so lagging page reports do not pull the
    /// thumb backward.
    pub(super) fn said(self, now: html::Sideways) {
        let before = self.at.get_untracked();
        let mut now = now;
        if self.drag.get_untracked().is_some() {
            now.offset = before.offset;
        }
        self.at.set(now);
        if before.content > 0.0 && before.offset != now.offset {
            self.show();
        }
    }

    /// Reveals the horizontal bar when the enclosing pane scrolls vertically.
    fn scrolled(self) {
        if self.at.with_untracked(|s| s.scrolls()) {
            self.show();
        }
    }

    /// Reveals the bar on hover when matching platform scroll-indicator behavior.
    fn hovered(self, e: &MouseEvent) {
        if e.pressed_button.is_none()
            && self.at.with_untracked(|s| s.scrolls())
            && self.reveals(e.position)
        {
            self.show();
        }
    }

    /// Reveals anywhere over the pane on macOS unless `AppleShowScrollBars` is set to
    /// `WhenScrolling`.
    #[cfg(target_os = "macos")]
    fn reveals(self, _at: Point<Points>) -> bool {
        use objc2_foundation::{NSUserDefaults, ns_string};
        !NSUserDefaults::standardUserDefaults()
            .stringForKey(ns_string!("AppleShowScrollBars"))
            .is_some_and(|setting| setting.isEqualToString(ns_string!("WhenScrolling")))
    }

    /// Reveals on Linux only when the pointer hovers near the bottom thumb.
    #[cfg(not(target_os = "macos"))]
    fn reveals(self, at: Point<Points>) -> bool {
        let Some((start, len)) = self
            .at
            .with_untracked(|s| s.thumb(self.rail.get_untracked()))
        else {
            return false;
        };
        let x = at.x.0 - EDGE;
        at.y.0 >= self.height.get() - GRAB && (start - SLOP..=start + len + SLOP).contains(&x)
    }

    /// Shows the bar and resets its auto-hide timer to [`HOLD`] ms from now.
    fn show(self) {
        self.active.set(true);
        let hold = Duration::from_millis(HOLD);
        if self.hides_at.replace(Some(now() + hold)).is_none() {
            self.hide_after(hold);
        }
    }

    fn hide_after(self, delay: Duration) {
        set_timeout(delay, move || {
            let Some(at) = self.hides_at.get() else {
                return;
            };
            let left = at.saturating_duration_since(now());
            if left.is_zero() {
                self.hides_at.replace(None);
                self.active.set(false);
            } else {
                self.hide_after(left);
            }
        });
    }

    /// Scrolls the web page to `offset` and updates the thumb position immediately.
    fn scroll_to(self, offset: f32) {
        let at = self.at.get_untracked();
        if at.offset == offset {
            return;
        }
        self.web.inject_java_script(html::scroll_sideways(offset));
        self.at.set(html::Sideways { offset, ..at });
    }

    /// Handles a pointer press at `x`: starts dragging if on the thumb, or jumps the thumb
    /// center to `x` first if on the track.
    fn press(self, x: f32) {
        let (at, rail) = (self.at.get_untracked(), self.rail.get_untracked());
        let Some((start, len)) = at.thumb(rail) else {
            return;
        };
        let x = x - EDGE;
        let from = if (start..start + len).contains(&x) {
            at.here()
        } else {
            let to = at.pressed(rail, x);
            self.scroll_to(to);
            to
        };
        self.drag.set(Some(from));
    }

    /// Updates horizontal scroll position from a thumb drag delta of `by` points.
    fn drag_by(self, by: f32) {
        let Some(from) = self.drag.get_untracked() else {
            return;
        };
        let to = self
            .at
            .get_untracked()
            .dragged(self.rail.get_untracked(), from, by);
        self.scroll_to(to);
    }

    fn release(self) {
        if self.drag.get_untracked().is_some() {
            self.drag.set(None);
            self.show();
        }
    }

    /// Wraps `pane` (containing the web view) with the pinned bottom scrollbar overlay.
    pub fn around(self, pane: Scroll) -> impl IntoElement {
        let around = view()
            .flex_1()
            .min_h(px(0.0))
            .on_mouse_move(move |e: &MouseEvent| self.hovered(e));
        #[cfg(not(target_os = "macos"))]
        let around = around.on_layout(move |frame: &Bounds<Points>| {
            self.height.replace(frame.size.height.0);
        });
        around
            .child(pane.on_scroll(move |_: &ScrollEvent| self.scrolled()))
            .child(self.bar())
    }

    /// Builds the overlay bar positioned at the bottom of the enclosing container.
    fn bar(self) -> impl IntoElement {
        let shown = computed(move || {
            self.at.with(|s| s.scrolls())
                && (self.active.get() || self.over.get() || self.drag.get().is_some())
        });
        // The bar starts hidden, so only one that was shown fades out: a fade from nothing to
        // nothing would still run its frames for as long, each time a web view is built.
        let was = stored(false);
        effect(move || {
            let now = shown.get();
            if now {
                self.opacity.set(1.0);
            } else if was.get() {
                drop(self.opacity.timing(0.0, FADE, Easing::Linear));
            }
            was.replace(now);
        });
        let thumb = move || {
            self.at
                .with(|s| s.thumb(self.rail.get()))
                .unwrap_or_default()
        };
        // Match nsh's native scroll indicator colors.
        let color = || AdaptiveColor {
            light: hsla(0.0, 0.0, 0.0, 0.45),
            dark: hsla(0.0, 0.0, 1.0, 0.55),
        };
        let rail = view()
            .flex_1()
            .flex_row()
            .items_end()
            .pointer_events(PointerEvents::None)
            .on_layout(move |frame: &Bounds<Points>| self.rail.set(frame.size.width.0))
            .child(
                view()
                    .flex_shrink_0()
                    .h(px(THICK))
                    .rounded(px(THICK / 2.0))
                    .bg(color)
                    .w(move || px(thumb().1))
                    .translate_x(move || px(thumb().0)),
            );
        view()
            .absolute()
            .left(px(0.0))
            .right(px(0.0))
            .bottom(px(0.0))
            .h(px(GRAB))
            .z_index(1)
            .flex_row()
            .pl(px(EDGE))
            // Leave room at the trailing edge for the vertical scroll indicator.
            .pr(px(EDGE + THICK + EDGE))
            .pb(px(EDGE))
            .overflow_hidden()
            .bind_opacity(&self.opacity)
            // Pass pointer events through to the page while hidden.
            .pointer_events(move || {
                if shown.get() {
                    PointerEvents::Auto
                } else {
                    PointerEvents::None
                }
            })
            .on_mouse_enter(move |_: &MouseEvent| self.over.set(true))
            .on_mouse_leave(move |_: &MouseEvent| {
                self.over.set(false);
                self.show();
            })
            .claim_touches(TouchClaim::on_start().ask(|request: &ClaimRequest| request.claim()))
            // Prevent the enclosing vertical scroll pane from stealing horizontal thumb drags.
            .keep_touches(true)
            .on_responder_grant(move |e: &ResponderEvent| self.press(e.location.x.0))
            .on_responder_move(move |e: &ResponderEvent| self.drag_by(e.gesture.delta.x.0))
            .on_responder_release(move |_: &ResponderEvent| self.release())
            .on_responder_terminate(move |_: &ResponderEvent| self.release())
            .child(rail)
    }
}
