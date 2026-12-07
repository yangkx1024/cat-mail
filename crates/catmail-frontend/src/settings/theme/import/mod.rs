//! Imports terminal color schemes and GPUI Kit theme JSON files.
//!
//! Detects format from file content first because scheme files use varied extensions
//! (Ghostty files have none); the file extension only breaks ties. All formats except
//! GPUI Kit theme JSON produce a [`TerminalPalette`], which `derive` converts into a
//! [`ThemeConfig`].

mod lines;
mod structured;

use std::collections::HashMap;
use std::path::Path;

use serde_json::Value;

use super::derive;
use super::palette::{Rgb, TerminalPalette};
use super::{ThemeConfig, ThemeSet};
use crate::i18n::Text;
use lines::{base16, foot, ghostty, is_base16_key, kitty, xresource_name, xresources};
use structured::{iterm2, json, strip_json_comments, toml_scheme};

/// Source format detected during import, displayed in the confirmation dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeFormat {
    Alacritty,
    Kitty,
    Ghostty,
    WezTerm,
    WindowsTerminal,
    ITerm2,
    Foot,
    Xresources,
    Base16,
    Base24,
    GpuiKit,
}

impl ThemeFormat {
    pub fn label(self) -> &'static str {
        match self {
            Self::Alacritty => "Alacritty",
            Self::Kitty => "kitty",
            Self::Ghostty => "Ghostty",
            Self::WezTerm => "WezTerm",
            Self::WindowsTerminal => "Windows Terminal",
            Self::ITerm2 => "iTerm2",
            Self::Foot => "foot",
            Self::Xresources => "Xresources",
            Self::Base16 => "base16",
            Self::Base24 => "base24",
            Self::GpuiKit => "GPUI Kit",
        }
    }
}

/// Theme parsed from an import file, ready to install into the themes directory.
#[derive(Debug, Clone)]
pub struct ImportedTheme {
    pub format: ThemeFormat,
    /// Source terminal palette, or `None` for GPUI Kit theme JSON files imported directly.
    pub palette: Option<TerminalPalette>,
    pub config: ThemeConfig,
}

impl ImportedTheme {
    pub fn name(&self) -> &str {
        &self.config.name
    }

    pub fn is_dark(&self) -> bool {
        self.config.is_dark()
    }
}

/// User-facing reason an import file failed to parse.
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum ImportError {
    #[error("This isn't a color scheme catmail can read.")]
    Unrecognized,
    #[error("No background and foreground colors were found in it.")]
    NoColors,
    #[error("It has no background color.")]
    MissingBackground,
    #[error("It has no foreground color.")]
    MissingForeground,
    /// ANSI slots (0–7) missing both normal and bright definitions.
    #[error("It doesn't set ANSI colors {0:?}.")]
    MissingAnsi(Vec<usize>),
    #[error("“{0}” isn't a color.")]
    BadColor(String),
    #[error("It isn't valid {format}: {detail}.")]
    Syntax {
        format: &'static str,
        detail: String,
    },
    #[error("It contains no themes.")]
    Empty,
}

impl ImportError {
    pub fn message(&self) -> Text {
        match self {
            ImportError::Unrecognized => Text::key("theme.import.unrecognized"),
            ImportError::NoColors => Text::key("theme.import.no_colors"),
            ImportError::MissingBackground => Text::key("theme.import.missing_background"),
            ImportError::MissingForeground => Text::key("theme.import.missing_foreground"),
            ImportError::MissingAnsi(colors) => {
                let colors = colors.iter().map(|&n| {
                    Text::key("theme.import.ansi_color")
                        .arg("n", n)
                        .arg("name", Text::key(ANSI_COLOR_KEYS[n]))
                });
                Text::key("theme.import.missing_ansi").arg("colors", Text::list(colors))
            }
            ImportError::BadColor(value) => Text::key("theme.import.bad_color").arg("value", value),
            ImportError::Syntax { format, detail } => Text::key("theme.import.syntax")
                .arg("format", format)
                .arg("detail", detail),
            ImportError::Empty => Text::key("theme.import.empty"),
        }
    }
}

type Result<T> = std::result::Result<T, ImportError>;

/// Parses all themes in a file (usually one, or multiple for Windows Terminal settings
/// and GPUI Kit theme JSON sets).
pub fn import(file_name: &str, contents: &str) -> Result<Vec<ImportedTheme>> {
    let contents = contents.strip_prefix('\u{feff}').unwrap_or(contents);
    let stem = display_name(file_name);
    let extension = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let trimmed = contents.trim_start();

    let palettes = if trimmed.starts_with('<') {
        vec![(iterm2(contents, &stem)?, ThemeFormat::ITerm2)]
    } else if strip_json_comments(trimmed).trim_start().starts_with('{') {
        // Windows Terminal settings files often start with a comment.
        return json(contents);
    } else if looks_like_toml(contents) {
        vec![toml_scheme(contents, &stem)?]
    } else if let Some(format) = sniff_text(contents, &extension) {
        let palette = match format {
            ThemeFormat::Kitty => kitty(contents, &stem)?,
            ThemeFormat::Ghostty => ghostty(contents, &stem)?,
            ThemeFormat::Foot => foot(contents, &stem)?,
            ThemeFormat::Xresources => xresources(contents, &stem)?,
            ThemeFormat::Base16 | ThemeFormat::Base24 => base16(contents, &stem)?,
            ThemeFormat::Alacritty
            | ThemeFormat::WezTerm
            | ThemeFormat::WindowsTerminal
            | ThemeFormat::ITerm2
            | ThemeFormat::GpuiKit => unreachable!("not sniffed"),
        };
        vec![(palette, format)]
    } else if let Ok((palette, format)) = toml_scheme(contents, &stem) {
        vec![(palette, format)]
    } else if contents.trim().is_empty() {
        return Err(ImportError::NoColors);
    } else {
        return Err(ImportError::Unrecognized);
    };
    Ok(palettes
        .into_iter()
        .map(|(palette, format)| from_palette(palette, format))
        .collect())
}

fn from_palette(palette: TerminalPalette, format: ThemeFormat) -> ImportedTheme {
    ImportedTheme {
        format,
        config: derive::theme_config(&palette),
        palette: Some(palette),
    }
}

/// Returns non-empty, non-comment lines for format detection.
fn significant_lines(contents: &str) -> Vec<&str> {
    contents
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with('!'))
        .collect()
}

/// Returns `true` for Alacritty or WezTerm TOML tables, excluding foot INI files (which
/// use bare hex).
fn looks_like_toml(contents: &str) -> bool {
    let lines = significant_lines(contents);
    let any = |f: &dyn Fn(&str) -> bool| lines.iter().any(|l| f(l));
    any(&|l| l.starts_with("[colors.") || l.starts_with("[metadata]"))
        || any(&|l| l.starts_with("[colors]")) && any(&|l| l.starts_with("ansi"))
}

/// Sniffs non-TOML line-based scheme formats from their syntax.
fn sniff_text(contents: &str, extension: &str) -> Option<ThemeFormat> {
    let lines = significant_lines(contents);
    let any = |f: &dyn Fn(&str) -> bool| lines.iter().any(|l| f(l));
    if any(&|l| l.starts_with("[colors")) {
        return Some(ThemeFormat::Foot);
    }
    if any(&|l| key_of(l, ':').is_some_and(|k| is_base16_key(k.trim_matches('"')))) {
        let base24 = any(&|l| key_of(l, ':').is_some_and(|k| k.starts_with("base1")));
        return Some(if base24 {
            ThemeFormat::Base24
        } else {
            ThemeFormat::Base16
        });
    }
    if any(&|l| {
        let key = l.split(':').next().unwrap_or("");
        l.contains(':') && (key.contains('*') || key.contains('.')) && xresource_name(key).is_some()
    }) {
        return Some(ThemeFormat::Xresources);
    }
    let ghostty_like = any(&|l| {
        key_of(l, '=')
            .is_some_and(|k| matches!(k, "palette" | "background" | "foreground" | "cursor-color"))
    });
    let kitty_like = any(&|l| {
        let key = l.split_whitespace().next().unwrap_or("");
        !l.contains('=')
            && (key == "background" || key == "foreground" || ansi_index(key, "color").is_some())
    });
    match (ghostty_like, kitty_like) {
        (true, false) => Some(ThemeFormat::Ghostty),
        (false, true) => Some(ThemeFormat::Kitty),
        (true, true) if extension == "conf" => Some(ThemeFormat::Kitty),
        (true, true) => Some(ThemeFormat::Ghostty),
        (false, false) => None,
    }
}

/// Extracts a whitespace-free key before `separator`.
fn key_of(line: &str, separator: char) -> Option<&str> {
    let (key, _) = line.split_once(separator)?;
    let key = key.trim();
    (!key.is_empty() && !key.contains(char::is_whitespace)).then_some(key)
}

/// Parses an ANSI color index `0..16` after `prefix`.
fn ansi_index(key: &str, prefix: &str) -> Option<usize> {
    let n: usize = key.strip_prefix(prefix)?.parse().ok()?;
    (n < 16).then_some(n)
}

/// Derives a display name from `file_name` (e.g. `tokyo_night.conf` → `"Tokyo Night"`),
/// preserving names that already contain capitals.
fn display_name(file_name: &str) -> String {
    let path = Path::new(file_name);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(file_name)
        .trim();
    if stem.chars().any(char::is_uppercase) {
        return stem.to_owned();
    }
    stem.split(['-', '_', ' '])
        .filter(|w| !w.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().chain(chars).collect::<String>())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Accumulates parsed palette slots and fills missing normal/bright pairs in
/// [`Slots::finish`].
#[derive(Default)]
struct Slots {
    background: Option<Rgb>,
    foreground: Option<Rgb>,
    ansi: [Option<Rgb>; 16],
    cursor: Option<Rgb>,
    selection_background: Option<Rgb>,
}

impl Slots {
    fn finish(self, name: String) -> Result<TerminalPalette> {
        let (background, foreground) = match (self.background, self.foreground) {
            (Some(bg), Some(fg)) => (bg, fg),
            (None, None) => return Err(ImportError::NoColors),
            (None, Some(_)) => return Err(ImportError::MissingBackground),
            (Some(_), None) => return Err(ImportError::MissingForeground),
        };
        let mut ansi = self.ansi;
        // Fill missing normal/bright slots when a scheme defines only one set.
        for n in 0..8 {
            ansi[n] = ansi[n].or(ansi[n + 8]);
            ansi[n + 8] = ansi[n + 8].or(ansi[n]);
        }
        let missing: Vec<usize> = (0..8).filter(|&n| ansi[n].is_none()).collect();
        if !missing.is_empty() {
            return Err(ImportError::MissingAnsi(missing));
        }
        Ok(TerminalPalette {
            name,
            background,
            foreground,
            ansi: ansi.map(|c| c.expect("filled above")),
            cursor: self.cursor,
            selection_background: self.selection_background,
        })
    }
}

/// ANSI color names in slot order (0–7).
const ANSI_NAMES: [&str; 8] = [
    "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
];

/// Translation keys for ANSI color names in slot order (0–7).
const ANSI_COLOR_KEYS: [&str; 8] = [
    "theme.color.black",
    "theme.color.red",
    "theme.color.green",
    "theme.color.yellow",
    "theme.color.blue",
    "theme.color.magenta",
    "theme.color.cyan",
    "theme.color.white",
];

fn color(value: &str) -> Result<Rgb> {
    let value = value.trim().trim_matches(['"', '\'']);
    Rgb::parse(value).ok_or_else(|| ImportError::BadColor(value.to_owned()))
}

/// Parses optional colors (`cursor`, `selection`), ignoring non-color keywords such as
/// `CellForeground` or `none`.
fn optional_color(value: &str) -> Option<Rgb> {
    Rgb::parse(value.trim().trim_matches(['"', '\'']))
}

#[cfg(test)]
mod tests;
