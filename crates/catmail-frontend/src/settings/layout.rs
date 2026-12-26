//! Persisted mailbox pane widths.
//!
//! Kept independent of the GUI toolkit's geometry types so `catmail-frontend`
//! stays free of Native Shell dependencies. Main-window placement is kept by
//! nsh's `Window::restore_bounds`, not here.

use serde::{Deserialize, Serialize};

/// Allowed sidebar width range in points (12–24 rem).
pub const SIDEBAR_WIDTHS: (f32, f32) = (192.0, 384.0);
/// Allowed message-list width range in points (16–40 rem).
pub const LIST_WIDTHS: (f32, f32) = (256.0, 640.0);
pub const DEFAULT_SIDEBAR_WIDTH: f32 = 240.0;
pub const DEFAULT_LIST_WIDTH: f32 = 368.0;

/// User-adjusted sidebar and message-list widths in points.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PaneWidths {
    pub sidebar: f32,
    pub list: f32,
}

impl Default for PaneWidths {
    fn default() -> Self {
        Self {
            sidebar: DEFAULT_SIDEBAR_WIDTH,
            list: DEFAULT_LIST_WIDTH,
        }
    }
}

impl PaneWidths {
    /// Holds both widths within their allowed ranges, falling back to defaults for
    /// non-finite values from a hand-edited file.
    pub fn clamped(self) -> Self {
        let clamp = |value: f32, default: f32, (min, max): (f32, f32)| {
            if value.is_finite() {
                value.clamp(min, max)
            } else {
                default
            }
        };
        Self {
            sidebar: clamp(self.sidebar, DEFAULT_SIDEBAR_WIDTH, SIDEBAR_WIDTHS),
            list: clamp(self.list, DEFAULT_LIST_WIDTH, LIST_WIDTHS),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pane_widths_clamp_to_their_ranges() {
        let defaults = PaneWidths::default();
        assert_eq!(
            PaneWidths {
                sidebar: 10.0,
                list: 1000.0,
            }
            .clamped(),
            PaneWidths {
                sidebar: SIDEBAR_WIDTHS.0,
                list: LIST_WIDTHS.1,
            }
        );
        assert_eq!(
            PaneWidths {
                sidebar: f32::NAN,
                list: f32::INFINITY,
            }
            .clamped(),
            defaults
        );
        assert_eq!(defaults.clamped(), defaults);
    }

    #[test]
    fn pane_widths_default_and_accept_partial_json() {
        let defaults = PaneWidths::default();
        assert_eq!(
            serde_json::from_str::<PaneWidths>(r#"{}"#).unwrap(),
            defaults
        );
        assert_eq!(
            serde_json::from_str::<PaneWidths>(r#"{"sidebar": 300.0}"#).unwrap(),
            PaneWidths {
                sidebar: 300.0,
                ..defaults
            }
        );
    }
}
