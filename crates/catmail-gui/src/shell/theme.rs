//! Theme translation from GPUI Kit theme JSON files to nsh shadcn CSS tokens, plus
//! derived app colors.
//!
//! Themes in `catmail_frontend::settings::theme` (built-in or user-imported) use the GPUI
//! Kit theme JSON format. [`css_vars`] maps their keys into a shadcn `cssVars` payload
//! (`AppView::set_theme_overrides`) for light and dark appearances, adding custom app
//! tokens for colors not covered by shadcn.

use catmail_frontend::settings::theme::ThemeConfig;
use nsh_base::theme;
use nsh_core::Color;
use nsh_core::prelude::*;
use serde_json::{Map, Value, json};

/// Mapping of `(shadcn_or_app_token, gpui_kit_json_key)`.
const TOKENS: &[(&str, &str)] = &[
    ("background", "background"),
    ("foreground", "foreground"),
    ("card", "background"),
    ("card-foreground", "foreground"),
    ("popover", "popover.background"),
    ("popover-foreground", "popover.foreground"),
    ("primary", "primary.background"),
    ("primary-foreground", "primary.foreground"),
    ("secondary", "secondary.background"),
    ("secondary-foreground", "secondary.foreground"),
    ("muted", "muted.background"),
    ("muted-foreground", "muted.foreground"),
    ("accent", "accent.background"),
    ("accent-foreground", "accent.foreground"),
    ("destructive", "danger.background"),
    ("border", "border"),
    ("input", "input.border"),
    ("ring", "ring"),
    ("chart-1", "chart.1"),
    ("chart-2", "chart.2"),
    ("chart-3", "chart.3"),
    ("chart-4", "chart.4"),
    ("chart-5", "chart.5"),
    ("sidebar", "sidebar.background"),
    ("sidebar-foreground", "sidebar.foreground"),
    ("sidebar-primary", "sidebar.primary.background"),
    ("sidebar-primary-foreground", "sidebar.primary.foreground"),
    ("sidebar-accent", "sidebar.accent.background"),
    ("sidebar-accent-foreground", "sidebar.accent.foreground"),
    ("sidebar-border", "sidebar.border"),
    ("sidebar-ring", "ring"),
    // Custom app tokens (`selection` is also read by nsh components).
    ("selection", "selection.background"),
    ("list-active", "list.active.background"),
    ("list-hover", "list.hover.background"),
    ("warning", "warning.background"),
    ("success", "success.background"),
    ("info", "info.background"),
    ("link", "link"),
    ("red", "base.red"),
    ("green", "base.green"),
    ("yellow", "base.yellow"),
    ("blue", "base.blue"),
    ("magenta", "base.magenta"),
    ("cyan", "base.cyan"),
];

/// Serializes `light` and `dark` GPUI Kit theme JSON configs into a shadcn `cssVars` JSON
/// string. Unparseable values (such as GPUI Kit palette aliases like `blue-500` in custom
/// files) are skipped so nsh keeps its default value for those tokens.
pub fn css_vars(light: &ThemeConfig, dark: &ThemeConfig) -> String {
    let vars = |theme: &ThemeConfig| {
        TOKENS
            .iter()
            .filter_map(|&(token, key)| {
                let value = theme.color(key)?;
                Color::parse(value)
                    .is_some()
                    .then(|| (token.to_owned(), json!(value)))
            })
            .collect::<Map<String, Value>>()
    };
    json!({ "cssVars": { "light": vars(light), "dark": vars(dark) } }).to_string()
}

/// Returns a custom app token color, or `fallback` if the active theme omits it.
fn token(name: &str, fallback: impl FnOnce() -> AdaptiveColor) -> AdaptiveColor {
    theme().color(name).unwrap_or_else(fallback)
}

/// Mixes `hue` lightly over the background so foreground text stays readable. Dark
/// backgrounds require a higher mix ratio for equal contrast.
pub fn tint(hue: AdaptiveColor) -> AdaptiveColor {
    let background = theme().background;
    AdaptiveColor {
        light: background.light.mix_oklab(hue.light, 1.0 - 0.16),
        dark: background.dark.mix_oklab(hue.dark, 1.0 - 0.24),
    }
}

pub fn flag() -> AdaptiveColor {
    warning()
}

/// Color for warnings that need attention (such as unconfirmed deliveries).
pub fn warning() -> AdaptiveColor {
    token("warning", || theme().destructive)
}

pub fn warning_badge() -> AdaptiveColor {
    tint(warning())
}

/// Text on `destructive`. Themes have no foreground for their danger color (those made from a
/// terminal palette have only the red), and it isn't always dark: a dark theme's is often a light
/// red. So, in each appearance, whichever of the theme's background and foreground has the
/// higher contrast on it, or black or white when neither is readable (a mid-tone red, as Nord's).
pub fn destructive_foreground() -> AdaptiveColor {
    let theme = theme();
    readable_on(theme.destructive, theme.background, theme.foreground)
}

/// WCAG AA contrast for body-size text.
const READABLE: f32 = 4.5;

fn readable_on(
    fill: AdaptiveColor,
    background: AdaptiveColor,
    foreground: AdaptiveColor,
) -> AdaptiveColor {
    let on = |fill: Hsla, background: Hsla, foreground: Hsla| {
        let better = |a: Hsla, b: Hsla| match fill.contrast_ratio(a) >= fill.contrast_ratio(b) {
            true => a,
            false => b,
        };
        let theirs = better(background, foreground);
        match fill.contrast_ratio(theirs) >= READABLE {
            true => theirs,
            // One of the two always reaches it.
            false => better(Hsla::black(), Hsla::white()),
        }
    };
    AdaptiveColor {
        light: on(fill.light, background.light, foreground.light),
        dark: on(fill.dark, background.dark, foreground.dark),
    }
}

pub fn danger_badge() -> AdaptiveColor {
    tint(theme().destructive)
}

pub fn list_active() -> AdaptiveColor {
    token("list-active", || theme().accent)
}

pub fn list_hover() -> AdaptiveColor {
    token("list-hover", || theme().accent)
}

/// Color for links in messages.
pub fn link() -> AdaptiveColor {
    token("link", || theme().primary)
}

/// Maximum alpha nsh renders for selectable text over its tint color (iOS-style, across
/// Linux and macOS).
const SELECTION_TINT_STRENGTH: f32 = 0.3;

/// Selection highlight color shared by app text and the message reader. Clamps alpha to
/// [`SELECTION_TINT_STRENGTH`] so both match nsh's selectable text limit.
pub fn selection() -> AdaptiveColor {
    theme().selection().map(highlight)
}

fn highlight(selection: Hsla) -> Hsla {
    selection.alpha(selection.a.min(SELECTION_TINT_STRENGTH))
}

/// Computes the tint passed to nsh so the rendered selection matches [`selection`].
fn selection_tint() -> Hsla {
    tint_for(color(selection()))
}

fn tint_for(highlight: Hsla) -> Hsla {
    highlight.alpha(highlight.a / SELECTION_TINT_STRENGTH)
}

/// Enables text selection styled with [`selection`] instead of nsh's default system blue.
pub trait SelectableText {
    fn selectable_text(self) -> Self;
}

impl SelectableText for Text {
    fn selectable_text(self) -> Self {
        self.selectable(true).selection_color(selection_tint)
    }
}

/// Returns a deterministic tinted color from the theme's six accent hues for a sender's
/// avatar, seeded by `seed`.
pub fn avatar(seed: &str) -> AdaptiveColor {
    const HUES: [&str; 6] = ["red", "green", "yellow", "blue", "magenta", "cyan"];
    let hue = HUES[catmail_frontend::mailbox::list::avatar_hue(seed)];
    tint(token(hue, || theme().primary))
}

#[cfg(test)]
mod tests {
    use super::*;
    use catmail_frontend::settings::theme::{DEFAULT_DARK, DEFAULT_LIGHT, Themes};

    #[test]
    fn selectable_texts_show_the_themes_selection() {
        // Compare quantized 8-bit alpha values.
        let alpha = |c: Hsla| (c.a * 255.0).round();
        let close = |a: Hsla, b: Hsla| alpha(a) == alpha(b) && a.h == b.h && a.l == b.l;
        // Built-in 30% alpha selection renders unchanged.
        let theme_own = Hsla::from(Color::rgba(0xbc, 0xff, 0xff, 0x4d));
        let shown = highlight(theme_own);
        assert!(close(shown, theme_own));
        let drawn = tint_for(shown).opacity(SELECTION_TINT_STRENGTH);
        assert!(close(drawn, shown), "{drawn:?}");
        // Opaque selection is capped at nsh's maximum selection alpha.
        let opaque = Hsla::from(Color::rgba(0x26, 0x4f, 0x78, 0xff));
        let shown = highlight(opaque);
        assert!((shown.a - SELECTION_TINT_STRENGTH).abs() < 1e-6);
        assert!((tint_for(shown).a - 1.0).abs() < 1e-6);
    }

    #[test]
    fn the_builtin_themes_set_every_token() {
        let themes = Themes::load(None);
        let (light, dark) = (
            themes.find(DEFAULT_LIGHT).unwrap(),
            themes.find(DEFAULT_DARK).unwrap(),
        );
        let file = css_vars(&light.config, &dark.config);
        let tokens = nsh_base::theme_overrides(&file).unwrap();
        for (token, _) in TOKENS {
            let color = tokens.color(token).unwrap_or_else(|| panic!("{token}"));
            assert_ne!(color.light, color.dark, "{token}");
        }
    }

    #[test]
    fn text_on_every_builtin_danger_color_is_readable() {
        for theme in Themes::load(None).entries() {
            let tokens =
                nsh_base::theme_overrides(&css_vars(&theme.config, &theme.config)).unwrap();
            let color = |token: &str| tokens.color(token).unwrap().light;
            let danger = color("destructive");
            let text = readable_on(
                danger.into(),
                color("background").into(),
                color("foreground").into(),
            );
            let ratio = danger.contrast_ratio(text.light);
            assert!(ratio >= READABLE, "{}: {ratio}", theme.name());
        }
    }

    #[test]
    fn colors_nsh_cant_read_are_left_out() {
        let mut theme = Themes::load(None)
            .find(DEFAULT_LIGHT)
            .unwrap()
            .config
            .clone();
        let theme = std::sync::Arc::make_mut(&mut theme);
        theme.colors.insert("background".into(), json!("blue-500"));
        let file: Value = serde_json::from_str(&css_vars(theme, theme)).unwrap();
        assert!(file["cssVars"]["light"].get("background").is_none());
        assert!(file["cssVars"]["light"].get("foreground").is_some());
    }
}
