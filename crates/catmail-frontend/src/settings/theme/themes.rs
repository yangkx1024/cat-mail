//! Manages the available theme catalog: built-in themes and imported GPUI Kit theme
//! JSON files in the themes directory. Re-importing a theme replaces the existing entry
//! with the same name.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::derive::theme_set_json;
use super::{ImportError, ImportedTheme, ThemeConfig, ThemeSet, builtin_themes, import};
use crate::fs::write_atomically;
use crate::i18n::Text;

#[derive(Debug, Clone, PartialEq)]
pub struct ThemeEntry {
    pub config: Arc<ThemeConfig>,
    /// Source file path for imported themes.
    pub path: Option<PathBuf>,
}

impl ThemeEntry {
    pub fn name(&self) -> &str {
        &self.config.name
    }

    pub fn is_dark(&self) -> bool {
        self.config.is_dark()
    }

    pub fn is_imported(&self) -> bool {
        self.path.is_some()
    }
}

/// Catalog of built-in and imported themes.
#[derive(Debug, Clone, Default)]
pub struct Themes {
    entries: Vec<ThemeEntry>,
}

impl Themes {
    /// Loads built-in themes and JSON theme files from `dir`, preventing imported files
    /// from shadowing built-in names.
    pub fn load(dir: Option<&Path>) -> Self {
        let mut themes = Themes::default();
        for config in builtin_themes() {
            themes.add(config, None);
        }
        for (config, path) in dir.map(read_themes_dir).unwrap_or_default() {
            if themes
                .find(&config.name)
                .is_none_or(ThemeEntry::is_imported)
            {
                themes.add(config, Some(path));
            }
        }
        themes
    }

    pub fn entries(&self) -> &[ThemeEntry] {
        &self.entries
    }

    pub fn find(&self, name: &str) -> Option<&ThemeEntry> {
        self.entries.iter().find(|e| e.name() == name)
    }

    /// Returns the theme named `name`, or falls back to `fallback` if missing.
    pub fn pick(&self, name: &str, fallback: &str) -> Option<&ThemeEntry> {
        self.find(name).or_else(|| self.find(fallback))
    }

    fn add(&mut self, config: ThemeConfig, path: Option<PathBuf>) {
        let entry = ThemeEntry {
            config: Arc::new(config),
            path,
        };
        match self.entries.iter_mut().find(|e| e.name() == entry.name()) {
            Some(old) => *old = entry,
            None => self.entries.push(entry),
        }
    }

    /// Writes `themes` as GPUI Kit theme JSON files into `dir` and registers them.
    /// Appends `"(imported)"` when a name collides with a built-in theme, and replaces
    /// existing imported themes in place. Returns the installed theme names.
    pub fn install(&mut self, dir: &Path, themes: Vec<ImportedTheme>) -> Result<Vec<String>, Text> {
        let mut names = Vec::new();
        for imported in themes {
            let mut config = imported.config;
            if self.find(&config.name).is_some_and(|e| !e.is_imported()) {
                config.name = format!("{} (imported)", config.name);
            }
            // Replacing a theme reuses its file and preserves any other themes in that file.
            let path = match self.find(&config.name).and_then(|e| e.path.clone()) {
                Some(path) => path,
                None => self.free_file(dir, &config.name),
            };
            let mut in_file: Vec<ThemeConfig> = self
                .entries
                .iter()
                .filter(|e| e.path.as_ref() == Some(&path) && e.name() != config.name)
                .map(|e| (*e.config).clone())
                .collect();
            in_file.push(config.clone());
            write_atomically(&path, theme_set_json(&in_file).as_bytes())
                .map_err(|e| Text::key("theme.import.save_failed").arg("error", e.to_string()))?;
            names.push(config.name.clone());
            self.add(config, Some(path));
        }
        Ok(names)
    }

    /// Finds an unused filename in `dir` for a new theme, handling collisions from
    /// sanitized names like `A/B` and `A-B`.
    fn free_file(&self, dir: &Path, name: &str) -> PathBuf {
        let taken = |path: &PathBuf| {
            path.exists() || self.entries.iter().any(|e| e.path.as_ref() == Some(path))
        };
        std::iter::once(theme_file(dir, name, None))
            .chain((2..).map(|n| theme_file(dir, name, Some(n))))
            .find(|path| !taken(path))
            .expect("some number is free")
    }
}

/// Reads all `.json` GPUI Kit theme files in `dir`, skipping malformed files so one bad
/// file cannot prevent startup.
fn read_themes_dir(dir: &Path) -> Vec<(ThemeConfig, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    paths.sort();
    let mut themes = Vec::new();
    for path in paths {
        let parsed = std::fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| {
                serde_json::from_slice::<ThemeSet>(&bytes).map_err(|e| e.to_string())
            });
        match parsed {
            Ok(set) => themes.extend(set.themes.into_iter().map(|t| (t, path.clone()))),
            Err(e) => tracing::warn!(path = %path.display(), error = %e, "ignoring theme file"),
        }
    }
    themes
}

/// Maximum byte length kept from a theme name before appending a numeric suffix so
/// `safe_filename` truncation never drops the suffix.
const NUMBERED_STEM_BYTES: usize = 150;

/// Builds a cross-platform filename in `dir` for `name`, with an optional collision
/// suffix `n`.
fn theme_file(dir: &Path, name: &str, n: Option<u32>) -> PathBuf {
    // Keep a single flat filename without path separators.
    let name = name.replace(['/', '\\'], "-");
    let mut stem = catmail_core::safe_filename(Some(&name), "theme");
    if let Some(n) = n {
        let cut = stem.floor_char_boundary(NUMBERED_STEM_BYTES);
        stem.truncate(cut);
        stem = format!("{} {n}", stem.trim_end());
    }
    dir.join(format!("{stem}.json"))
}

#[derive(Debug, Clone)]
pub struct ImportCandidate {
    pub file_name: String,
    pub themes: Vec<ImportedTheme>,
}

impl ImportCandidate {
    /// Returns the confirmation dialog title for importing these themes.
    pub fn title(&self) -> Text {
        match self.themes.as_slice() {
            [theme] => Text::key("settings.appearance.import_one_title").arg("name", theme.name()),
            themes => Text::key("settings.appearance.import_many_title").arg("count", themes.len()),
        }
    }

    /// Returns the subtitle showing filename and detected format.
    pub fn about(&self) -> String {
        let format = self.themes.first().map(|t| t.format.label());
        format!("{} · {}", self.file_name, format.unwrap_or_default())
    }

    /// Returns `Some(is_dark)` for single-theme imports so the app switches appearance to
    /// match, or `None` for multi-theme files.
    pub fn single(&self) -> Option<bool> {
        match self.themes.as_slice() {
            [theme] => Some(theme.is_dark()),
            _ => None,
        }
    }
}

/// Returns the error dialog title when importing `file_name` fails.
pub fn import_title(file_name: &str) -> Text {
    Text::key("settings.appearance.import_failed_title").arg("name", file_name)
}

/// Maximum file size read by [`read_import`]. Multi-theme files stay in the hundreds of
/// KiB; capping size prevents accidental reads of huge unrelated files.
const MAX_IMPORT_SIZE: u64 = 4 * 1024 * 1024;

/// Reads and parses a color scheme file from disk. Blocks on I/O; call off the UI thread.
pub fn read_import(path: &Path) -> Result<ImportCandidate, Text> {
    use std::io::Read as _;
    let file_name = file_name(path);
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_IMPORT_SIZE + 1).read_to_end(&mut bytes))
        .map_err(|e| Text::key("theme.import.read_failed").arg("error", e.to_string()))?;
    if bytes.len() as u64 > MAX_IMPORT_SIZE {
        let mib = MAX_IMPORT_SIZE / (1024 * 1024);
        return Err(Text::key("theme.import.too_large").arg("mib", mib));
    }
    let contents = String::from_utf8(bytes).map_err(|_| ImportError::Unrecognized.message())?;
    let themes = import(&file_name, &contents).map_err(|e| e.message())?;
    Ok(ImportCandidate { file_name, themes })
}

/// Extracts the display filename from `path`.
pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_backup_carries_the_theme_files() {
        // Backup config inclusion is defined in catmail-core.
        let dir = Path::new(crate::settings::THEMES_DIR);
        for theme in ["Catppuccin Mocha", "a/b\\c:d", ".hidden", &"x".repeat(400)] {
            for n in [None, Some(2)] {
                let file = theme_file(dir, theme, n);
                let name = file.to_str().unwrap().replace('\\', "/");
                assert!(catmail_core::backup::carries_config(&name), "{name}");
            }
        }
    }

    #[test]
    fn theme_files_have_portable_names() {
        let dir = Path::new("themes");
        let name = |theme| {
            theme_file(dir, theme, None)
                .strip_prefix(dir)
                .unwrap()
                .to_owned()
        };
        assert_eq!(name("Catppuccin Mocha"), Path::new("Catppuccin Mocha.json"));
        assert_eq!(name("a/b\\c:d"), Path::new("a-b-c_d.json"));
        assert_eq!(name("暗夜 主题"), Path::new("暗夜 主题.json"));
        assert_eq!(name(" .. "), Path::new("theme.json"));
        assert_eq!(name("CON"), Path::new("_CON.json"));
    }

    /// Imports `configs` serialized as a GPUI Kit theme JSON file.
    fn imported(configs: &[ThemeConfig]) -> Vec<ImportedTheme> {
        import("themes.json", &theme_set_json(configs)).unwrap()
    }

    fn named(name: &str, n: usize) -> ThemeConfig {
        let mut config = builtin_themes().remove(n);
        config.name = name.to_owned();
        config
    }

    #[test]
    fn themes_whose_names_make_the_same_file_name_keep_their_own_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut themes = Themes::default();
        themes
            .install(dir.path(), imported(&[named("A/B", 0)]))
            .unwrap();
        themes
            .install(dir.path(), imported(&[named("A-B", 1)]))
            .unwrap();
        let mut read: Vec<_> = read_themes_dir(dir.path())
            .into_iter()
            .map(|(config, _)| config.name)
            .collect();
        read.sort();
        assert_eq!(read, ["A-B", "A/B"]);
    }

    #[test]
    fn long_names_with_the_same_start_get_numbered_files() {
        let dir = tempfile::tempdir().unwrap();
        let long = "長".repeat(100);
        let mut themes = Themes::default();
        for (n, ending) in ["A", "B", "C"].into_iter().enumerate() {
            let name = format!("{long}{ending}");
            themes
                .install(dir.path(), imported(&[named(&name, n)]))
                .unwrap();
        }
        assert_eq!(read_themes_dir(dir.path()).len(), 3);
    }

    #[test]
    fn reimporting_a_theme_keeps_the_others_in_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pair.json");
        let (x, y) = (named("X", 0), named("Y", 1));
        write_atomically(&path, theme_set_json(&[x, y.clone()]).as_bytes()).unwrap();
        let mut themes = Themes::load(Some(dir.path()));

        let new_x = named("X", 2);
        themes
            .install(dir.path(), imported(std::slice::from_ref(&new_x)))
            .unwrap();
        let read = read_themes_dir(dir.path());
        assert_eq!(read.len(), 2, "one file, both themes");
        assert!(read.iter().all(|(_, p)| *p == path));
        let find = |name: &str| read.iter().find(|(c, _)| c.name == name).unwrap().0.clone();
        assert_eq!(find("X").colors, new_x.colors);
        assert_eq!(find("Y").colors, y.colors);
    }

    #[test]
    fn a_builtin_name_is_not_taken_over() {
        let dir = tempfile::tempdir().unwrap();
        let mut themes = Themes::load(Some(dir.path()));
        let builtin = builtin_themes().remove(0);
        let names = themes
            .install(dir.path(), imported(std::slice::from_ref(&builtin)))
            .unwrap();
        assert_eq!(names, [format!("{} (imported)", builtin.name)]);
        assert!(!themes.find(&builtin.name).unwrap().is_imported());
        // Manually placed files in the themes directory also cannot shadow built-in themes.
        let again = Themes::load(Some(dir.path()));
        assert!(!again.find(&builtin.name).unwrap().is_imported());
    }

    #[test]
    fn oversized_files_are_not_imported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("huge.json");
        std::fs::write(&path, vec![b' '; MAX_IMPORT_SIZE as usize + 1]).unwrap();
        let Err(e) = read_import(&path) else {
            panic!("imported an oversized file");
        };
        assert_eq!(e, Text::key("theme.import.too_large").arg("mib", 4u64));
    }

    #[test]
    fn written_themes_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let config = builtin_themes().remove(0);
        let path = dir.path().join("x.json");
        write_atomically(
            &path,
            theme_set_json(std::slice::from_ref(&config)).as_bytes(),
        )
        .unwrap();
        std::fs::write(dir.path().join("broken.json"), "{").unwrap();
        std::fs::write(dir.path().join("notes.txt"), "not a theme").unwrap();
        let read = read_themes_dir(dir.path());
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].0.name, config.name);
        assert_eq!(read[0].1, path);
    }
}
