//! Terminal color types: 8-bit sRGB colors and 16-color ANSI palettes.

use std::fmt;

/// 8-bit sRGB color used in terminal color schemes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const BLACK: Rgb = Rgb::new(0, 0, 0);
    pub const WHITE: Rgb = Rgb::new(0xff, 0xff, 0xff);

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Converts floating-point `0.0..=1.0` components (as used by iTerm2) to 8-bit sRGB.
    pub fn from_unit(r: f64, g: f64, b: f64) -> Self {
        let channel = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        Self::new(channel(r), channel(g), channel(b))
    }

    /// Parses `#rgb`, `#rrggbb`, `rrggbb`, `0xrrggbb`, or X11 `rgb:r/g/b` (1–4 hex digits
    /// per channel). Ignores trailing alpha (`#rrggbbaa`) because terminal schemes render
    /// opaque.
    pub fn parse(s: &str) -> Option<Self> {
        Self::parse_with_alpha(s).map(|(rgb, _)| rgb)
    }

    /// Parses a color string like [`parse`](Self::parse), also returning any trailing
    /// alpha byte.
    pub(super) fn parse_with_alpha(s: &str) -> Option<(Self, Option<u8>)> {
        let s = s.trim();
        if let Some(x11) = s.strip_prefix("rgb:") {
            let mut channels = x11.split('/').map(x11_channel);
            let rgb = Self::new(channels.next()??, channels.next()??, channels.next()??);
            return channels.next().is_none().then_some((rgb, None));
        }
        let hex = s
            .strip_prefix('#')
            .or_else(|| s.strip_prefix("0x"))
            .or_else(|| s.strip_prefix("0X"))
            .unwrap_or(s);
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
        match hex.len() {
            3 => {
                let nibble = |i: usize| u8::from_str_radix(&hex[i..=i], 16).ok().map(|n| n * 17);
                Some((Self::new(nibble(0)?, nibble(1)?, nibble(2)?), None))
            }
            6 => Some((Self::new(byte(0)?, byte(2)?, byte(4)?), None)),
            8 => Some((Self::new(byte(0)?, byte(2)?, byte(4)?), Some(byte(6)?))),
            _ => None,
        }
    }

    /// Formats the color as lowercase `#rrggbb`.
    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    /// Computes WCAG 2 relative luminance.
    pub fn luminance(self) -> f64 {
        let linear = |c: u8| {
            let v = f64::from(c) / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(self.r) + 0.7152 * linear(self.g) + 0.0722 * linear(self.b)
    }

    /// Computes the WCAG 2 contrast ratio (`1.0` to `21.0`).
    pub fn contrast(self, other: Rgb) -> f64 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// Linearly interpolates `t` of the way from `self` to `other` in gamma-encoded sRGB,
    /// matching CSS `color-mix(in srgb, …)`.
    pub fn mix(self, other: Rgb, t: f64) -> Rgb {
        let channel = |a: u8, b: u8| {
            let (a, b) = (f64::from(a), f64::from(b));
            (a + (b - a) * t).round().clamp(0.0, 255.0) as u8
        };
        Rgb::new(
            channel(self.r, other.r),
            channel(self.g, other.g),
            channel(self.b, other.b),
        )
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

/// Parses one 1–4 hex digit channel from X11 `rgb:` syntax and scales it to 8 bits.
fn x11_channel(s: &str) -> Option<u8> {
    if s.is_empty() || s.len() > 4 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(s, 16).ok()?;
    let max = (1u32 << (4 * s.len())) - 1;
    Some(((value * 255 + max / 2) / max) as u8)
}

/// Base colors provided by a terminal scheme, from which `derive` computes full UI theme
/// keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalPalette {
    pub name: String,
    pub background: Rgb,
    pub foreground: Rgb,
    /// Normal colors (black, red, green, yellow, blue, magenta, cyan, white) followed by
    /// bright variants.
    pub ansi: [Rgb; 16],
    pub cursor: Option<Rgb>,
    pub selection_background: Option<Rgb>,
}

impl TerminalPalette {
    /// Returns `true` when foreground luminance exceeds background luminance (avoiding a
    /// fixed threshold so dim light schemes still count as light).
    pub fn is_dark(&self) -> bool {
        self.background.luminance() < self.foreground.luminance()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_notations_schemes_use() {
        let c = Rgb::new(0x1f, 0x1f, 0x28);
        assert_eq!(Rgb::parse("#1F1F28"), Some(c));
        assert_eq!(Rgb::parse("1f1f28"), Some(c));
        assert_eq!(Rgb::parse("0x1f1f28"), Some(c));
        assert_eq!(Rgb::parse(" #1f1f28ff "), Some(c));
        assert_eq!(Rgb::parse("#fa0"), Some(Rgb::new(0xff, 0xaa, 0x00)));
        assert_eq!(Rgb::parse("rgb:1f/1f/28"), Some(c));
        assert_eq!(Rgb::parse("rgb:ffff/0/8080"), Some(Rgb::new(0xff, 0, 0x80)));
        for bad in [
            "",
            "#",
            "#12345",
            "#gg0000",
            "red",
            "rgb:1/2",
            "rgb:12345/0/0",
        ] {
            assert_eq!(Rgb::parse(bad), None, "{bad}");
        }
        assert_eq!(c.to_hex(), "#1f1f28");
    }

    #[test]
    fn contrast_and_mixing() {
        assert!((Rgb::BLACK.contrast(Rgb::WHITE) - 21.0).abs() < 1e-9);
        assert!((Rgb::WHITE.contrast(Rgb::WHITE) - 1.0).abs() < 1e-9);
        assert_eq!(Rgb::BLACK.mix(Rgb::WHITE, 0.5), Rgb::new(128, 128, 128));
        assert_eq!(Rgb::BLACK.mix(Rgb::WHITE, 0.0), Rgb::BLACK);
        assert_eq!(Rgb::BLACK.mix(Rgb::WHITE, 1.0), Rgb::WHITE);
    }
}
