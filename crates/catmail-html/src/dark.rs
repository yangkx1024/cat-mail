//! Recolors light-mode message HTML for dark-mode readers (similar to Gmail and
//! Outlook).
//!
//! Colors are shifted in OKLab to preserve hue and saturation so brand colors remain
//! recognizable. Lightness is inverted between the reader's background (target for
//! white) and foreground (target for black), clamped by role: backgrounds only darken
//! and text only lightens, leaving dark headers with white text unchanged. Borders and
//! lines invert in either direction to maintain contrast against surrounding surfaces.
//!
//! Because dark-mode palettes span a narrower lightness range than pure white and
//! black, text uses a shorter inversion range (`TEXT_RANGE`) toward the foreground so
//! medium gray text remains legible.

use color::{AlphaColor, Oklab, Srgb};

pub(crate) type Color = AlphaColor<Srgb>;

/// Fraction of the lightness span over which text colors are inverted.
const TEXT_RANGE: f32 = 0.6;

/// Reader theme colors used as targets when recoloring message HTML for dark mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DarkPalette {
    /// Page background sRGB color (target for white).
    pub background: [u8; 3],
    /// Text sRGB color (target for black).
    pub foreground: [u8; 3],
}

/// CSS color usage role that governs how lightness adjusts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    /// Text and text decorations: only lightened.
    Text,
    /// Backgrounds and shadows: only darkened.
    Surface,
    /// Borders, outlines, and unclassified colors: always inverted.
    Line,
}

impl Role {
    /// Returns the color role for a CSS property, or `None` for properties without
    /// colors (so keyword values like `font-family: Tomato` are not recolored).
    pub(crate) fn of(property: &str) -> Option<Self> {
        let property = property.to_ascii_lowercase();
        let role = match property.as_str() {
            "color"
            | "-webkit-text-fill-color"
            | "-webkit-text-stroke"
            | "-webkit-text-stroke-color"
            | "text-decoration"
            | "text-decoration-color"
            | "text-emphasis"
            | "text-emphasis-color"
            | "caret-color" => Role::Text,
            "background" | "background-color" | "background-image" | "box-shadow"
            | "text-shadow" => Role::Surface,
            "outline" | "outline-color" | "column-rule" | "column-rule-color" => Role::Line,
            p if p.starts_with("border") => Role::Line,
            _ => return None,
        };
        Some(role)
    }
}

impl DarkPalette {
    pub(crate) fn recolor(&self, color: Color, role: Role) -> Color {
        let [l, a, b, alpha] = color.convert::<Oklab>().components;
        let [background, foreground] =
            [self.background, self.foreground].map(|[r, g, b]| oklab(r, g, b));
        // Map white to background and black to foreground, tinting grays while preserving
        // chroma.
        let t = match role {
            Role::Text => l * TEXT_RANGE,
            Role::Surface | Role::Line => l,
        };
        let [inverted, tint_a, tint_b] =
            [0, 1, 2].map(|i| foreground[i] + t * (background[i] - foreground[i]));
        let moved = match role {
            Role::Text => inverted > l,
            Role::Surface => inverted < l,
            Role::Line => true,
        };
        if !moved {
            return color;
        }
        in_gamut(inverted.clamp(0.0, 1.0), a + tint_a, b + tint_b, alpha)
    }

    /// Recolors a legacy HTML color attribute (`bgcolor`, `<font color>`) as `#rrggbb`,
    /// or returns `None` if invalid.
    pub(crate) fn recolor_attribute(&self, value: &str, role: Role) -> Option<String> {
        Some(format!(
            "#{}",
            hex(self.recolor(legacy_color(value)?, role))
        ))
    }
}

/// Parses a CSS color value, returning `None` for invalid values or fully transparent
/// colors.
pub(crate) fn parse(css: &str) -> Option<Color> {
    let color = color::parse_color(css).ok()?.to_alpha_color::<Srgb>();
    (color.components[3] > 0.0).then_some(color)
}

/// Formats `color` as lowercase hex (`rrggbb`, or `rrggbbaa` when translucent).
pub(crate) fn hex(color: Color) -> String {
    let rgba = color.to_rgba8();
    let (r, g, b, a) = (rgba.r, rgba.g, rgba.b, rgba.a);
    if a == 255 {
        format!("{r:02x}{g:02x}{b:02x}")
    } else {
        format!("{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}

/// Parses a legacy color attribute (color name or hex with or without `#`). Unusual
/// HTML legacy parsing quirks are ignored and left unchanged.
fn legacy_color(value: &str) -> Option<Color> {
    let value = value.trim();
    let bare_hex = matches!(value.len(), 3 | 6) && value.bytes().all(|b| b.is_ascii_hexdigit());
    if bare_hex {
        parse(&format!("#{value}"))
    } else {
        parse(value)
    }
}

fn oklab(r: u8, g: u8, b: u8) -> [f32; 3] {
    let [l, a, b, _] = Color::from_rgba8(r, g, b, 255)
        .convert::<Oklab>()
        .components;
    [l, a, b]
}

/// Converts OKLab back to sRGB, reducing chroma via binary search if needed so pastel
/// colors do not clip to an unintended hue.
fn in_gamut(l: f32, a: f32, b: f32, alpha: f32) -> Color {
    let scaled = |k: f32| AlphaColor::<Oklab>::new([l, a * k, b * k, alpha]).convert::<Srgb>();
    let fits = |k: f32| {
        let [r, g, b, _] = scaled(k).components;
        [r, g, b].iter().all(|c| (-1e-4..=1.0 + 1e-4).contains(c))
    };
    if fits(1.0) {
        return scaled(1.0);
    }
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..16 {
        let mid = (lo + hi) / 2.0;
        if fits(mid) { lo = mid } else { hi = mid }
    }
    scaled(lo)
}

#[cfg(test)]
pub(crate) const TEST_PALETTE: DarkPalette = DarkPalette {
    background: [0x20; 3],
    foreground: [0xe0; 3],
};

#[cfg(test)]
mod tests {
    use super::*;

    const PALETTE: DarkPalette = DarkPalette {
        background: [0x1e, 0x1f, 0x24],
        foreground: [0xe0, 0xe2, 0xe8],
    };

    fn opaque([r, g, b]: [u8; 3]) -> Color {
        Color::from_rgba8(r, g, b, 255)
    }

    fn rgb(color: Color) -> [u8; 3] {
        let rgba = color.to_rgba8();
        [rgba.r, rgba.g, rgba.b]
    }

    fn moved(color: [u8; 3], role: Role) -> [u8; 3] {
        rgb(PALETTE.recolor(opaque(color), role))
    }

    fn close(a: [u8; 3], b: [u8; 3]) -> bool {
        a.iter().zip(b).all(|(&x, y)| x.abs_diff(y) <= 1)
    }

    fn lightness([r, g, b]: [u8; 3]) -> f32 {
        oklab(r, g, b)[0]
    }

    #[test]
    fn white_and_black_go_to_the_readers_colors() {
        for role in [Role::Surface, Role::Line] {
            assert!(close(moved([255; 3], role), PALETTE.background), "{role:?}");
        }
        for role in [Role::Text, Role::Line] {
            assert!(close(moved([0; 3], role), PALETTE.foreground), "{role:?}");
        }
    }

    #[test]
    fn backgrounds_only_darken_and_text_only_lightens() {
        // Dark headers and white text remain unchanged.
        assert_eq!(moved([0x22, 0x33, 0x44], Role::Surface), [0x22, 0x33, 0x44]);
        assert_eq!(moved([255; 3], Role::Text), [255; 3]);
        assert_eq!(moved([0xaa; 3], Role::Text), [0xaa; 3]);
        // Light backgrounds darken and dark text lightens.
        for rgb in [[0xf5; 3], [0xff, 0xf3, 0xcd], [0xff, 0x66, 0x00], [0x88; 3]] {
            let after = moved(rgb, Role::Surface);
            assert!(lightness(after) < lightness(rgb), "{rgb:?} → {after:?}");
            assert!(lightness(after) < 0.55, "{rgb:?} → {after:?}");
        }
        for rgb in [[0x33; 3], [0x1a, 0x0d, 0xab], [0x66; 3]] {
            let after = moved(rgb, Role::Text);
            assert!(lightness(after) > 0.6, "{rgb:?} → {after:?}");
        }
        // Light borders become faint lines on the dark page; dark borders become strong
        // lines.
        let faint = lightness(moved([0xe5; 3], Role::Line));
        let page = lightness(PALETTE.background);
        assert!(faint > page && faint < page + 0.1, "{faint}");
        assert!(lightness(moved([0x33; 3], Role::Line)) > 0.6);
    }

    #[test]
    fn a_color_keeps_its_hue_and_alpha() {
        let hue = |[r, g, b]: [u8; 3]| {
            let [_, a, b] = oklab(r, g, b);
            b.atan2(a).to_degrees()
        };
        for rgb in [[0xff, 0x66, 0x00], [0xff, 0xeb, 0x3b], [0x1a, 0x73, 0xe8]] {
            for role in [Role::Text, Role::Surface, Role::Line] {
                let after = moved(rgb, role);
                if after != rgb {
                    let turned = (hue(after) - hue(rgb)).abs();
                    assert!(turned < 12.0, "{rgb:?} as {role:?} → {after:?}: {turned}°");
                }
            }
        }
        let shadow = PALETTE.recolor(opaque([0xff; 3]).with_alpha(0.25), Role::Surface);
        assert_eq!(shadow.components[3], 0.25);
    }

    #[test]
    fn reads_legacy_color_attributes() {
        let read = |value: &str| legacy_color(value).map(rgb);
        assert_eq!(read(" #FFF "), Some([255; 3]));
        assert_eq!(read("ffffff"), Some([255; 3]));
        assert_eq!(read("White"), Some([255; 3]));
        assert_eq!(read("#12345"), None);
        assert_eq!(read("transparent"), None);
        let white = PALETTE.recolor_attribute("#ffffff", Role::Surface).unwrap();
        assert!(close(read(&white).unwrap(), PALETTE.background), "{white}");
        assert_eq!(PALETTE.recolor_attribute("none", Role::Surface), None);
    }

    #[test]
    fn properties_take_the_role_of_their_colors() {
        assert_eq!(Role::of("COLOR"), Some(Role::Text));
        assert_eq!(Role::of("background"), Some(Role::Surface));
        assert_eq!(Role::of("border-bottom-color"), Some(Role::Line));
        // Custom property definitions are not recolored directly; values recolor at use
        // sites.
        assert_eq!(Role::of("--brand"), None);
        assert_eq!(Role::of("font-family"), None);
    }
}
