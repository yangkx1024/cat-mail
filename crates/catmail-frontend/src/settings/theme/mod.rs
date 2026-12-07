//! Built-in themes, terminal color scheme import, and theme file storage.
//!
//! Every theme starts as a [`TerminalPalette`] (background, foreground, 16 ANSI colors)
//! and passes through the same derivation rules so imported schemes from Alacritty, kitty,
//! Ghostty, and others look as cohesive as built-in themes. Themes are stored in the GPUI
//! Kit theme JSON format (and imported files in that format are kept unmodified); the GUI
//! maps those color keys onto nsh (shadcn) tokens.

mod builtin;
mod derive;
mod import;
mod palette;
mod swatch;
mod themes;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub use builtin::builtin_themes;
use import::{ImportError, import};
pub use import::{ImportedTheme, ThemeFormat};
pub use palette::{Rgb, TerminalPalette};
pub use swatch::{Rgba, Swatch};
pub use themes::{ImportCandidate, ThemeEntry, Themes, file_name, import_title, read_import};

/// Default built-in theme names.
pub const DEFAULT_LIGHT: &str = "catmail Light";
pub const DEFAULT_DARK: &str = "catmail Dark";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    Light,
    Dark,
}

impl ThemeMode {
    pub fn is_dark(self) -> bool {
        self == ThemeMode::Dark
    }
}

/// Single theme entry in the GPUI Kit theme JSON format: name, light/dark mode, and color
/// keys (`background`, `primary.background`, `list.active.background`). Extra properties
/// (fonts, radius, syntax colors) are preserved for the GUI.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeConfig {
    pub name: String,
    pub mode: ThemeMode,
    /// Color values in GPUI Kit theme JSON syntax (`#rrggbb`, `#rrggbbaa`, or named
    /// colors).
    pub colors: Map<String, Value>,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

impl ThemeConfig {
    pub fn is_dark(&self) -> bool {
        self.mode.is_dark()
    }

    pub fn color(&self, key: &str) -> Option<&str> {
        self.colors.get(key).and_then(Value::as_str)
    }
}

/// Top-level GPUI Kit theme JSON container holding one or more themes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeSet {
    pub name: String,
    pub themes: Vec<ThemeConfig>,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}
