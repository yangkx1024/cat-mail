//! The themes on offer: the built-in ones, and the files in the themes folder (GPUI Kit
//! theme JSON, which is also what importing a terminal color scheme writes there). A
//! re-imported theme replaces the old one under the same name.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::derive::theme_set_json;
use super::{ImportError, ImportedTheme, ThemeConfig, ThemeSet, builtin_themes, import};
use crate::fs::write_atomically;
use crate::i18n::Text;

#[derive(Debug, Clone, PartialEq)]
pub struct ThemeEntry {
    pub config: Arc<ThemeConfig>,
    /// The file it came from, for an imported theme.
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

/// Every theme on offer: the built-in ones, then the imported ones.
#[derive(Debug, Clone, Default)]
pub struct Themes {
    entries: Vec<ThemeEntry>,
}

impl Themes {
    /// The built-in themes, and those in `dir` (the themes folder). A file can't take over
    /// a built-in theme's name.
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

    /// The theme the settings name, or `fallback` (a built-in one) if it is gone.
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

    /// Writes the imported themes into `dir` (the themes folder) and offers them. A name
    /// taken by a built-in theme gets "(imported)" added; one taken by an imported theme
    /// is replaced. Returns the names they are offered under.
    pub fn install(&mut self, dir: &Path, themes: Vec<ImportedTheme>) -> Result<Vec<String>, Text> {
        let mut names = Vec::new();
        for imported in themes {
            let mut config = imported.config;
            if self.find(&config.name).is_some_and(|e| !e.is_imported()) {
                config.name = format!("{} (imported)", config.name);
            }
            // A theme replaced keeps its file, and the other themes in that file stay.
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

    /// A file in `dir` for a new theme, named after it and nobody else's: names that
    /// differ may still make the same file name (`A/B`, `A-B`).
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

/// The GPUI Kit theme files in `dir`, each theme with the file it is in. Files that
/// don't parse are skipped: one bad file shouldn't keep the app from starting.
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

/// Longest file stem a numbered theme file keeps of its name, so the number always
/// fits: `safe_filename` shortens long names, and would cut it off.
const NUMBERED_STEM_BYTES: usize = 150;

/// The file in `dir` for a theme with this name, valid on every platform; with `n`, the
/// `n`th one for that name.
fn theme_file(dir: &Path, name: &str, n: Option<u32>) -> PathBuf {
    // One name, not a folder and a file.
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
    /// What the confirmation asks.
    pub fn title(&self) -> Text {
        match self.themes.as_slice() {
            [theme] => Text::key("settings.appearance.import_one_title").arg("name", theme.name()),
            themes => Text::key("settings.appearance.import_many_title").arg("count", themes.len()),
        }
    }

    /// Under the title: the file, and what it is.
    pub fn about(&self) -> String {
        let format = self.themes.first().map(|t| t.format.label());
        format!("{} · {}", self.file_name, format.unwrap_or_default())
    }

    /// The appearance the one theme it holds is for, which importing it switches to; none
    /// for several.
    pub fn single(&self) -> Option<bool> {
        match self.themes.as_slice() {
            [theme] => Some(theme.is_dark()),
            _ => None,
        }
    }
}

/// When a file couldn't be imported, the title of what says so.
pub fn import_title(file_name: &str) -> Text {
    Text::key("settings.appearance.import_failed_title").arg("name", file_name)
}

/// Why [`read_import`] couldn't read or parse a color scheme file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadImportError {
    Read(String),
    TooLarge(u64),
    Import(ImportError),
}

impl ReadImportError {
    pub fn message(&self) -> Text {
        match self {
            ReadImportError::Read(error) => {
                Text::key("theme.import.read_failed").arg("error", error)
            }
            ReadImportError::TooLarge(mib) => Text::key("theme.import.too_large").arg("mib", mib),
            ReadImportError::Import(error) => error.message(),
        }
    }
}

/// The largest file [`read_import`] reads. Theme files that hold dozens of themes stay
/// in the hundreds of KiB; parsing makes copies, so a file picked by mistake shouldn't be
/// read whole.
const MAX_IMPORT_SIZE: u64 = 4 * 1024 * 1024;

/// Reads and parses a color scheme file; not for the UI thread.
pub fn read_import(path: &Path) -> Result<ImportCandidate, ReadImportError> {
    use std::io::Read as _;
    let file_name = file_name(path);
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_IMPORT_SIZE + 1).read_to_end(&mut bytes))
        .map_err(|e| ReadImportError::Read(e.to_string()))?;
    if bytes.len() as u64 > MAX_IMPORT_SIZE {
        return Err(ReadImportError::TooLarge(MAX_IMPORT_SIZE / (1024 * 1024)));
    }
    let contents =
        String::from_utf8(bytes).map_err(|_| ReadImportError::Import(ImportError::Unrecognized))?;
    let themes = import(&file_name, &contents).map_err(ReadImportError::Import)?;
    Ok(ImportCandidate { file_name, themes })
}

/// The name of the file at `path`, for showing.
pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// What importing a GPUI Kit theme file holding `configs` gives.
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
        // Nor by a file put in the folder by hand.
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
        assert_eq!(e, ReadImportError::TooLarge(4));
        assert_eq!(e.message().key_of(), Some("theme.import.too_large"));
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
