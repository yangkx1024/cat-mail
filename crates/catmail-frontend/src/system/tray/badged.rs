//! The tray icon where the count is part of it (Linux, Windows): the menu bar's template
//! with a badge in its top right corner, the count cut out of the badge. One color, as
//! nsh paints a tray's SVG in the panel's text color; the badge stands apart from the
//! envelope by a gap cut around it. The digits are paths of their own, not text: nsh
//! draws the SVG with the system's fonts, and a font that isn't installed would leave the
//! badge blank.

use std::borrow::Cow;
use std::fmt::Write as _;

/// The canvas, as the menu bar's template's.
const SIDE: u32 = 512;
/// The badge's height, over half the icon's: its digits are read at a panel's 16 to 24
/// pixels.
const HEIGHT: u32 = 272;
/// What is cut around the badge, so that it doesn't run into the envelope.
const GAP: u32 = 32;
/// The icon beside a badge: smaller, in the bottom left corner, so that the badge leaves
/// more of it.
const ICON_SCALE: f64 = 0.84;
/// A glyph's box in its own units, 10 high; the stroke is drawn inside it.
const GLYPH_HEIGHT: u32 = 10;
/// Glyph units to the canvas's: digits 160 high.
const SCALE: u32 = 16;
/// Above and below the digits.
const MARGIN: u32 = (HEIGHT - GLYPH_HEIGHT * SCALE) / 2;
/// Between two glyphs, in the canvas's units.
const SPACING: u32 = 20;
/// The stroke, in glyph units.
const STROKE: &str = "1.9";

/// A glyph: its width in its units, and its outline, stroked.
type Glyph = (u32, &'static str);

const DIGITS: [Glyph; 10] = [
    (
        6,
        "M3 .9C1.3 .9.9 2.8.9 5s.4 4.1 2.1 4.1S5.1 7.2 5.1 5 4.7.9 3 .9Z",
    ),
    (6, "M1.5 2.5 3.5.9v8.2"),
    (
        6,
        "M1 2.6C1.3 1.4 2.1.9 3 .9c1.2 0 2 .8 2 2s-1 2.1-4 6.2h4.2",
    ),
    (
        6,
        "M1 .9h4L2.6 4.2c1.4-.1 2.6.8 2.6 2.4S4.1 9.1 3 9.1c-1 0-1.8-.5-2.1-1.3",
    ),
    (6, "M4.2 9.1V.9L.8 6.6h4.6"),
    (
        6,
        "M5 .9H1.4l-.3 3.7c.5-.4 1.2-.6 1.9-.6 1.3 0 2.2 1 2.2 2.5S4.2 9.1 2.9 9.1c-.9 0-1.6-.4-2-1.1",
    ),
    (
        6,
        "M4.6 1.2C4.2 1 3.7.9 3.2.9 1.7.9.9 2.8.9 5.6c0 2.2.9 3.5 2.2 3.5s2.1-1 2.1-2.4-.8-2.3-2.1-2.3c-1 0-1.8.6-2.2 1.4",
    ),
    (6, "M.9 .9h4.3L2.4 9.1"),
    (
        6,
        "M3 4.7c-1.2 0-1.9-.7-1.9-1.9S1.9.9 3 .9s1.9.7 1.9 1.9S4.2 4.7 3 4.7c-1.4 0-2.1.9-2.1 2.2S1.8 9.1 3 9.1s2.1-.8 2.1-2.2S4.4 4.7 3 4.7Z",
    ),
    (
        6,
        "M1.4 8.8c.4.2.9.3 1.4.3 1.5 0 2.3-1.9 2.3-4.7 0-2.2-.9-3.5-2.2-3.5S.8 1.9.8 3.3s.8 2.3 2.1 2.3c1 0 1.8-.6 2.2-1.4",
    ),
];

const PLUS: Glyph = (5, "M2.5 2.6v4.8M.4 5h4.2");

fn glyphs(text: &str) -> Vec<Glyph> {
    text.chars()
        .map(|c| match c.to_digit(10) {
            Some(digit) => DIGITS[digit as usize],
            None => PLUS,
        })
        .collect()
}

/// The width of `glyphs` set side by side, and of the badge around them: a circle for one
/// digit, as far from the ends as from the top and bottom for more.
fn widths(glyphs: &[Glyph]) -> (u32, u32) {
    let content = glyphs.iter().map(|(width, _)| width * SCALE).sum::<u32>()
        + (glyphs.len() as u32).saturating_sub(1) * SPACING;
    (content, (content + 2 * MARGIN).max(HEIGHT))
}

/// `icon` (a 512 × 512 template) with the badge for `unread` on it, as one SVG; the icon
/// keeps its own canvas as a nested `<svg>`. The icon alone without unread mail.
pub fn svg(icon: &'static str, unread: u32) -> Cow<'static, str> {
    let Some(text) = super::badge(unread) else {
        return Cow::Borrowed(icon);
    };
    let glyphs = glyphs(&text);
    let (content, width) = widths(&glyphs);
    let (x, radius) = (SIDE - width, HEIGHT / 2);
    let mut digits = String::new();
    let mut at = x + (width - content) / 2;
    for (glyph_width, outline) in &glyphs {
        let _ = write!(
            digits,
            r#"<path transform="translate({at} {MARGIN}) scale({SCALE})" d="{outline}"/>"#
        );
        at += glyph_width * SCALE + SPACING;
    }
    Cow::Owned(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{SIDE}" height="{SIDE}" viewBox="0 0 {SIDE} {SIDE}">
<defs>
<mask id="badge-gap" maskUnits="userSpaceOnUse" x="0" y="0" width="{SIDE}" height="{SIDE}">
<rect width="{SIDE}" height="{SIDE}" fill="#fff"/>
<rect x="{gap_x}" y="-{GAP}" width="{gap_width}" height="{gap_height}" rx="{gap_radius}" fill="#000"/>
</mask>
<mask id="badge-digits" maskUnits="userSpaceOnUse" x="0" y="0" width="{SIDE}" height="{SIDE}">
<rect width="{SIDE}" height="{SIDE}" fill="#fff"/>
<g fill="none" stroke="#000" stroke-width="{STROKE}" stroke-linecap="round" stroke-linejoin="round">{digits}</g>
</mask>
</defs>
<g mask="url(#badge-gap)"><g transform="translate(0 {shift}) scale({ICON_SCALE})">{icon}</g></g>
<rect x="{x}" y="0" width="{width}" height="{HEIGHT}" rx="{radius}" mask="url(#badge-digits)"/>
</svg>"##,
        gap_x = x - GAP,
        gap_width = width + 2 * GAP,
        gap_height = HEIGHT + 2 * GAP,
        gap_radius = radius + GAP,
        shift = f64::from(SIDE) * (1.0 - ICON_SCALE),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ICON: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="512" height="512"/>"#;

    #[test]
    fn no_unread_mail_is_the_icon_alone() {
        assert_eq!(svg(ICON, 0), ICON);
    }

    #[test]
    fn a_digit_per_path() {
        let paths = |unread| svg(ICON, unread).matches("<path").count();
        assert_eq!([paths(7), paths(42), paths(120)], [1, 2, 3]);
    }

    #[test]
    fn the_badge_widens_with_the_count_and_fits() {
        let width = |text| widths(&glyphs(text)).1;
        assert_eq!(width("7"), HEIGHT);
        assert!(HEIGHT < width("42"));
        assert!(width("42") < width("99+") && width("99+") <= SIDE);
    }
}
