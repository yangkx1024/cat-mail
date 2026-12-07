//! Computes horizontal scrollbar geometry for wide message bodies.
//!
//! Because the web view grows to match the full page height inside the pane's scroll view,
//! the body's native horizontal scrollbar sits at the end of the message rather than the
//! bottom of the pane. The page hides its native scrollbar (`page`) and reports scroll
//! metrics ([`FromPage::Sideways`](super::FromPage::Sideways)) so the reader can draw a
//! synced bar at the bottom of the pane.

/// Horizontal scroll metrics from `document.body` (`scrollLeft`, `clientWidth`,
/// `scrollWidth`) in points.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sideways {
    pub offset: f32,
    pub view: f32,
    pub content: f32,
}

/// Minimum thumb length in points so the thumb stays visible and grabbable on very wide
/// pages.
const MIN_THUMB: f32 = 32.0;

impl Sideways {
    pub fn range(self) -> f32 {
        (self.content - self.view).max(0.0)
    }

    /// Clamps the scroll offset to `[0, range()]`, ignoring WebKit rubber-band overscroll.
    pub fn here(self) -> f32 {
        self.offset.clamp(0.0, self.range())
    }

    /// Returns `true` when content overflows by more than 1 point, ignoring subpixel layout
    /// rounding.
    pub fn scrolls(self) -> bool {
        self.range() > 1.0
    }

    /// Returns `(start, length)` for the thumb along `rail`, or `None` when the page fits.
    pub fn thumb(self, rail: f32) -> Option<(f32, f32)> {
        if !self.scrolls() || rail <= 0.0 {
            return None;
        }
        let len = (rail * self.view / self.content).clamp(MIN_THUMB.min(rail), rail);
        Some(((rail - len) * self.here() / self.range(), len))
    }

    /// Computes the scroll offset after dragging the thumb by `by` points from `from`.
    pub fn dragged(self, rail: f32, from: f32, by: f32) -> f32 {
        let Some((_, len)) = self.thumb(rail) else {
            return 0.0;
        };
        let travel = rail - len;
        if travel <= 0.0 {
            return from;
        }
        (from + by * self.range() / travel).clamp(0.0, self.range())
    }

    /// Computes the scroll offset that centers the thumb at `at` on the rail.
    pub fn pressed(self, rail: f32, at: f32) -> f32 {
        let Some((start, len)) = self.thumb(rail) else {
            return 0.0;
        };
        self.dragged(rail, self.here(), at - len / 2.0 - start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(offset: f32) -> Sideways {
        Sideways {
            offset,
            view: 400.0,
            content: 1600.0,
        }
    }

    #[test]
    fn no_thumb_for_a_page_that_fits() {
        let fits = Sideways {
            offset: 0.0,
            view: 400.0,
            content: 400.5,
        };
        assert!(!fits.scrolls());
        assert_eq!(fits.thumb(400.0), None);
        assert_eq!(Sideways::default().thumb(400.0), None);
        assert_eq!(page(0.0).thumb(0.0), None);
    }

    #[test]
    fn the_thumb_is_as_long_as_what_shows_and_where_it_is() {
        assert_eq!(page(0.0).thumb(400.0), Some((0.0, 100.0)));
        assert_eq!(page(600.0).thumb(400.0), Some((150.0, 100.0)));
        assert_eq!(page(1200.0).thumb(400.0), Some((300.0, 100.0)));
        // Clamps WebKit rubber-band overscroll past the ends.
        assert_eq!(page(-30.0).thumb(400.0), Some((0.0, 100.0)));
        assert_eq!(page(1300.0).thumb(400.0), Some((300.0, 100.0)));
    }

    #[test]
    fn a_very_wide_page_still_has_a_thumb_to_grab() {
        let wide = Sideways {
            offset: 0.0,
            view: 400.0,
            content: 40_000.0,
        };
        assert_eq!(wide.thumb(400.0), Some((0.0, MIN_THUMB)));
        // Never longer than the rail.
        assert_eq!(wide.thumb(20.0), Some((0.0, 20.0)));
    }

    #[test]
    fn dragging_the_thumb_moves_the_page_across_its_whole_range() {
        let p = page(0.0);
        // Thumb travels 300 points across a 1200-point scroll range.
        assert_eq!(p.dragged(400.0, 0.0, 75.0), 300.0);
        assert_eq!(p.dragged(400.0, 300.0, -75.0), 0.0);
        assert_eq!(p.dragged(400.0, 0.0, 1000.0), 1200.0);
        assert_eq!(p.dragged(400.0, 600.0, -1000.0), 0.0);
    }

    #[test]
    fn a_press_beside_the_thumb_centers_it_there() {
        let p = page(0.0);
        assert_eq!(p.pressed(400.0, 200.0), 600.0);
        assert_eq!(p.pressed(400.0, 390.0), 1200.0);
        assert_eq!(page(1200.0).pressed(400.0, 10.0), 0.0);
        let fits = Sideways {
            offset: 0.0,
            view: 400.0,
            content: 400.0,
        };
        assert_eq!(fits.pressed(400.0, 200.0), 0.0);
    }
}
