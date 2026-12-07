//! Extracts preview card colors for Settings › Appearance, with fallbacks for unset
//! theme keys.

use super::{Rgb, ThemeConfig};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba {
    pub rgb: Rgb,
    pub alpha: u8,
}

impl Rgba {
    pub const fn opaque(rgb: Rgb) -> Self {
        Self { rgb, alpha: 255 }
    }

    /// Parses a color like [`Rgb::parse`], preserving trailing alpha (`#rrggbbaa`) used
    /// for translucent theme colors.
    pub fn parse(s: &str) -> Option<Self> {
        let (rgb, alpha) = Rgb::parse_with_alpha(s)?;
        let alpha = alpha.unwrap_or(255);
        Some(Self { rgb, alpha })
    }

    /// Scales the current alpha by `factor` (clamped to `0.0..=1.0`).
    pub fn opacity(self, factor: f32) -> Self {
        let alpha = (f32::from(self.alpha) * factor.clamp(0.0, 1.0)).round() as u8;
        Self { alpha, ..self }
    }
}

/// Preview colors for a theme card: sidebar, list surface, text, muted text, selected
/// row, and five hue chips.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Swatch {
    pub background: Rgba,
    pub foreground: Rgba,
    pub primary: Rgba,
    pub sidebar: Rgba,
    pub border: Rgba,
    pub muted: Rgba,
    pub selection: Rgba,
    /// Status and accent hues from left to right: danger, success, warning, primary, info.
    pub hues: [Rgba; 5],
}

impl Swatch {
    /// Extracts preview colors from `theme`, falling back to black-on-white and colors
    /// derived from `background`, `foreground`, and `primary.background`.
    pub fn of(theme: &ThemeConfig) -> Self {
        let color = |key: &str| theme.color(key).and_then(Rgba::parse);
        let or = |key: &str, fallback: Rgba| color(key).unwrap_or(fallback);
        let background = or("background", Rgba::opaque(Rgb::WHITE));
        let foreground = or("foreground", Rgba::opaque(Rgb::BLACK));
        let primary = or("primary.background", foreground);
        Self {
            background,
            foreground,
            primary,
            sidebar: or("sidebar.background", background),
            border: or("border", foreground.opacity(0.15)),
            muted: or("muted.foreground", foreground.opacity(0.6)),
            selection: or("list.active.background", primary.opacity(0.15)),
            hues: [
                or("danger.background", primary),
                or("success.background", primary),
                or("warning.background", primary),
                primary,
                or("info.background", primary),
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn theme(colors: serde_json::Value) -> ThemeConfig {
        ThemeConfig {
            colors: colors.as_object().unwrap().clone(),
            ..ThemeConfig::default()
        }
    }

    fn rgba(hex: &str) -> Rgba {
        Rgba::parse(hex).unwrap()
    }

    #[test]
    fn what_a_theme_leaves_out_follows_what_it_sets() {
        let swatch = Swatch::of(&theme(json!({
            "background": "#202020",
            "foreground": "#f0f0f0",
            "primary.background": "#3070ff",
            "warning.background": "#ffaa00",
            // Named colors cannot be parsed for the preview card; treated as unset.
            "danger.background": "red",
        })));
        let primary = rgba("#3070ff");
        assert_eq!(swatch.sidebar, rgba("#202020"));
        assert_eq!(swatch.border, rgba("#f0f0f026"));
        assert_eq!(swatch.muted, rgba("#f0f0f099"));
        assert_eq!(swatch.selection, rgba("#3070ff26"));
        assert_eq!(
            swatch.hues,
            [primary, primary, rgba("#ffaa00"), primary, primary]
        );
    }

    #[test]
    fn a_theme_with_no_colors_is_black_on_white() {
        let swatch = Swatch::of(&ThemeConfig::default());
        assert_eq!(swatch.background, Rgba::opaque(Rgb::WHITE));
        assert_eq!(swatch.foreground, Rgba::opaque(Rgb::BLACK));
        assert_eq!(swatch.primary, swatch.foreground);
    }

    #[test]
    fn colors_keep_their_opacity() {
        assert_eq!(rgba("#10203080").alpha, 0x80);
        assert_eq!(rgba("#102030").alpha, 255);
        assert_eq!(rgba("#10203080").rgb, Rgb::new(0x10, 0x20, 0x30));
        assert_eq!(rgba("#102030").opacity(0.5).alpha, 128);
        assert_eq!(rgba("0x10203080").alpha, 0x80);
    }
}
