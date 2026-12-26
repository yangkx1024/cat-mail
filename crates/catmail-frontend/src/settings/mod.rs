//! User preferences and settings submodels for the desktop app.
//!
//! Preferences live in `settings.json` inside the config directory (alongside imported
//! themes) rather than the engine database because they belong to the frontend.
//!
//! Submodules:
//! - [`theme`]: built-in themes, terminal color scheme import, and theme files
//! - [`backup`]: backup and restore dialogs
//! - [`mcp`]: embedded MCP server host and Settings › Agents helpers
//! - [`sidebar`]: smart folders shown as virtual sidebar folders
//! - [`templates`]: saved message templates
//! - [`watched`]: thread-safe observable state for UI views

pub mod backup;
pub mod mcp;
pub mod sidebar;
pub mod templates;
pub mod theme;
pub mod watched;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::i18n::{Language, Text};
use sidebar::SidebarSettings;
pub use templates::MailTemplate;
use theme::{DEFAULT_DARK, DEFAULT_LIGHT};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    pub const ALL: [Appearance; 3] = [Appearance::System, Appearance::Light, Appearance::Dark];

    pub fn label(self) -> Text {
        Text::key(match self {
            Appearance::System => "settings.appearance.system",
            Appearance::Light => "settings.appearance.light",
            Appearance::Dark => "settings.appearance.dark",
        })
    }
}

/// Text sizes offered, with their translation keys. A size is what text set at
/// [`DEFAULT_TEXT_SIZE`] pixels comes out at; [`Settings::font_scale`] makes it the scale
/// every text is drawn at.
pub const TEXT_SIZES: [(f32, &str); 5] = [
    (14., "settings.appearance.text_size.smaller"),
    (15., "settings.appearance.text_size.small"),
    (16., "settings.appearance.text_size.default"),
    (17., "settings.appearance.text_size.large"),
    (18., "settings.appearance.text_size.larger"),
];

/// Returns the name of an offered text size, or "Custom" for any other size.
pub fn text_size_label(size: f32) -> Text {
    let key = TEXT_SIZES
        .iter()
        .find(|(offered, _)| *offered == size)
        .map_or("settings.appearance.text_size.custom", |(_, key)| *key);
    Text::key(key)
}

/// Text size of "Default", which follows the system's text size.
pub const DEFAULT_TEXT_SIZE: f32 = 16.;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub language: Language,
    pub appearance: Appearance,
    /// Theme names registered in [`theme::Themes`].
    pub light_theme: String,
    pub dark_theme: String,
    /// One of [`TEXT_SIZES`], unless the file was edited by hand.
    pub text_size: f32,
    /// Marks a message read (and syncs via `pending_ops`) when opened.
    pub mark_read_on_open: bool,
    /// Keeps the reading pane open beside the list even when nothing is selected.
    pub always_show_reading_pane: bool,
    /// Lists a conversation's messages in a folder as one row.
    pub group_conversations: bool,
    /// Keeps the app syncing and sending in the background after the last window closes.
    pub keep_running: bool,
    /// Shows a system notification for new INBOX mail while the main window is unfocused.
    pub notify_new_mail: bool,
    /// Embedded MCP server configuration.
    pub mcp: McpSettings,
    /// Sidebar preferences, including saved smart folders.
    pub sidebar: SidebarSettings,
    /// Saved message templates ([`templates`]).
    #[serde(deserialize_with = "templates::numbered")]
    pub templates: Vec<MailTemplate>,
}

/// Settings for the app-hosted MCP server ([`mcp`]); `catmail serve` uses CLI flags
/// instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpSettings {
    pub enabled: bool,
    /// Localhost port on `127.0.0.1`.
    pub port: u16,
}

impl Default for McpSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            port: catmail_mcp::DEFAULT_PORT,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::System,
            appearance: Appearance::System,
            light_theme: DEFAULT_LIGHT.into(),
            dark_theme: DEFAULT_DARK.into(),
            text_size: DEFAULT_TEXT_SIZE,
            mark_read_on_open: true,
            always_show_reading_pane: false,
            group_conversations: true,
            keep_running: true,
            notify_new_mail: true,
            mcp: McpSettings::default(),
            sidebar: SidebarSettings::default(),
            templates: Vec::new(),
        }
    }
}

impl Settings {
    /// Returns the next text size up (`step` 1) or down (-1), within the offered sizes.
    pub fn stepped_text_size(&self, step: isize) -> f32 {
        let current = TEXT_SIZES
            .iter()
            .position(|(size, _)| *size >= self.text_size)
            .unwrap_or(TEXT_SIZES.len() - 1);
        let next = current
            .saturating_add_signed(step)
            .min(TEXT_SIZES.len() - 1);
        TEXT_SIZES[next].0
    }

    /// Returns the scale text is drawn at in place of the system's text size, or `None`
    /// at the default size, where the system's applies. A size outside the offered ones
    /// (a hand-edited file) is held to their range.
    pub fn font_scale(&self) -> Option<f32> {
        let (smallest, largest) = (TEXT_SIZES[0].0, TEXT_SIZES[TEXT_SIZES.len() - 1].0);
        let size = self.text_size.clamp(smallest, largest);
        (size != DEFAULT_TEXT_SIZE).then_some(size / DEFAULT_TEXT_SIZE)
    }
}

/// Returns the help text under "Remote images" in Settings › Reading, showing cache size
/// when measured.
pub fn image_cache_help(size: Option<u64>) -> Text {
    match size {
        Some(size) => {
            let formatted = crate::format::size(size);
            Text::key("settings.reading.image_cache_help_size").arg("size", formatted)
        }
        None => Text::key("settings.reading.image_cache_help"),
    }
}

/// Filename in the config directory; also included in backups (verified against
/// `catmail_core::backup::carries_config`).
const FILE_NAME: &str = "settings.json";
/// Subdirectory beside `settings.json` for imported theme `.json` files (also included in
/// backups).
pub(crate) const THEMES_DIR: &str = "themes";

/// Manages atomic reads and serialized writes to `settings.json`.
///
/// Writes run on background threads. Holding the write lock and draining the latest
/// `pending` value ensures an older, delayed write never overwrites newer settings.
///
/// Preserves unknown fields from newer app versions using the object snapshot read at
/// [`load`](Self::load). If any fields fail to parse, `load` backs up the file to
/// `settings.json.bad` before overwriting; unreadable files disable saving for this run.
pub struct SettingsFile {
    dir: PathBuf,
    /// Latest queued settings waiting to be written.
    pending: Mutex<Option<Settings>>,
    writing: Mutex<()>,
    /// Disables writes for this run if reading or backing up the file failed.
    read_only: AtomicBool,
    /// Last JSON object read by `load`, used to preserve unknown keys during writes.
    read: Mutex<Map<String, Value>>,
}

impl SettingsFile {
    pub fn new(config_dir: PathBuf) -> Self {
        Self {
            dir: config_dir,
            pending: Mutex::default(),
            writing: Mutex::default(),
            read_only: AtomicBool::new(false),
            read: Mutex::default(),
        }
    }

    /// Returns the config directory shared by frontend files (such as MCP tokens).
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn themes_dir(&self) -> PathBuf {
        self.dir.join(THEMES_DIR)
    }

    /// Loads settings from `settings.json`, returning defaults for missing files or
    /// unparseable values.
    ///
    /// Falls back per-field so one bad preference does not discard valid ones. Copies
    /// partially invalid files to `settings.json.bad` before allowing writes; disables
    /// saving if reading or backing up fails.
    pub fn load(&self) -> Settings {
        let path = self.path();
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Settings::default(),
            Err(e) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %e,
                    "couldn't read settings; not saving them this run",
                );
                self.read_only.store(true, Ordering::Relaxed);
                return Settings::default();
            }
        };
        let (settings, dropped, read) = parse(&bytes);
        *self.read.lock().unwrap_or_else(PoisonError::into_inner) = read;
        if !dropped.is_empty() {
            let bad = self.dir.join("settings.json.bad");
            tracing::warn!(
                path = %path.display(),
                ?dropped,
                copy = %bad.display(),
                "ignoring settings that don't parse",
            );
            if let Err(e) = crate::fs::write_atomically(&bad, &bytes) {
                tracing::warn!(
                    copy = %bad.display(),
                    error = %e,
                    "couldn't copy settings aside; not saving them this run",
                );
                self.read_only.store(true, Ordering::Relaxed);
            }
        }
        settings
    }

    /// Queues `settings` to be written by [`write_pending`](Self::write_pending).
    pub fn queue(&self, settings: Settings) {
        *self.pending.lock().unwrap_or_else(PoisonError::into_inner) = Some(settings);
    }

    /// Writes the latest queued settings to disk. Blocks on I/O; call off the UI thread.
    pub fn write_pending(&self) {
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let pending = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(settings) = pending
            && !self.read_only.load(Ordering::Relaxed)
            && let Err(e) = self.save(&settings)
        {
            tracing::warn!(dir = %self.dir.display(), error = %e, "couldn't save settings");
        }
    }

    /// Waits for any active write to finish, then disables saving for the rest of the run
    /// (used when a staged backup replaces settings on next launch).
    pub fn stop_saving(&self) {
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        self.read_only.store(true, Ordering::Relaxed);
    }

    fn path(&self) -> PathBuf {
        self.dir.join(FILE_NAME)
    }

    fn save(&self, settings: &Settings) -> std::io::Result<()> {
        let mut file = Value::Object(
            self.read
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        );
        merge(&mut file, serde_json::to_value(settings)?);
        crate::fs::write_atomically(&self.path(), &serde_json::to_vec_pretty(&file)?)
    }
}

/// Parses JSON bytes into [`Settings`], returning [JSON pointer](https://www.rfc-editor.org/rfc/rfc6901)
/// paths for invalid fields (`""` if the root is not an object) and the parsed JSON map.
fn parse(bytes: &[u8]) -> (Settings, Vec<String>, Map<String, Value>) {
    let Ok(Value::Object(entries)) = serde_json::from_slice::<Value>(bytes) else {
        return (Settings::default(), vec![String::new()], Map::new());
    };
    if let Ok(settings) = Settings::deserialize(&entries) {
        return (settings, Vec::new(), entries);
    }
    let read = entries.clone();
    // Start from an empty object so omitted fields use `#[serde(default)]` rather than
    // type defaults.
    let mut kept = Value::Object(Map::new());
    let mut dropped = Vec::new();
    keep_parsing(&mut kept, "", entries, &mut dropped);
    let settings = Settings::deserialize(&kept).expect("only what parses is kept");
    (settings, dropped, read)
}

/// Recursively inserts entries from `entries` into `kept` at `at`, keeping valid values
/// and recording invalid JSON pointers in `dropped`.
fn keep_parsing(
    kept: &mut Value,
    at: &str,
    entries: Map<String, Value>,
    dropped: &mut Vec<String>,
) {
    fn object<'a>(kept: &'a mut Value, at: &str) -> &'a mut Map<String, Value> {
        kept.pointer_mut(at)
            .and_then(Value::as_object_mut)
            .expect("an object kept before its entries")
    }
    let parses = |kept: &Value| Settings::deserialize(kept).is_ok();
    for (key, value) in entries {
        let pointer = format!("{at}/{}", key.replace('~', "~0").replace('/', "~1"));
        object(kept, at).insert(key.clone(), value);
        if parses(kept) {
            continue;
        }
        if let Some(Value::Object(inner)) = object(kept, at).remove(&key) {
            object(kept, at).insert(key.clone(), Value::Object(Map::new()));
            if parses(kept) {
                keep_parsing(kept, &pointer, inner, dropped);
                continue;
            }
            object(kept, at).remove(&key);
        }
        dropped.push(pointer);
    }
}

/// Recursively merges `from` into `into`, preserving keys present only in `into`.
fn merge(into: &mut Value, from: Value) {
    match (into, from) {
        (Value::Object(into), Value::Object(from)) => {
            for (key, value) in from {
                merge(into.entry(key).or_insert(Value::Null), value);
            }
        }
        (into, from) => *into = from,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_backup_carries_the_settings_file() {
        // The core backup list is shared with the CLI.
        assert!(catmail_core::backup::carries_config(FILE_NAME));
    }

    #[test]
    fn a_late_write_does_not_put_older_settings_back() {
        let dir = tempfile::tempdir().unwrap();
        let file = SettingsFile::new(dir.path().to_path_buf());
        let themed = |dark_theme: &str| Settings {
            dark_theme: dark_theme.into(),
            ..Settings::default()
        };
        // Simulate an earlier write finishing after a newer setting is queued.
        file.queue(themed("Nord"));
        file.queue(themed("Dracula"));
        file.write_pending();
        file.write_pending();
        assert_eq!(file.load().dark_theme, "Dracula");
    }

    #[test]
    fn saves_and_loads() {
        let dir = tempfile::tempdir().unwrap();
        let file = SettingsFile::new(dir.path().to_path_buf());
        let settings = Settings {
            language: Language::Fixed(crate::i18n::Locale::ZhHant),
            appearance: Appearance::Dark,
            dark_theme: "Nord".into(),
            text_size: 18.,
            mark_read_on_open: false,
            always_show_reading_pane: true,
            mcp: McpSettings {
                enabled: true,
                port: 9000,
            },
            ..Settings::default()
        };
        file.save(&settings).unwrap();
        assert_eq!(file.load(), settings);
    }

    #[test]
    fn missing_or_broken_files_give_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let file = SettingsFile::new(dir.path().to_path_buf());
        assert_eq!(file.load(), Settings::default());
        for broken in ["{not json", "", "[]"] {
            std::fs::write(file.path(), broken).unwrap();
            assert_eq!(file.load(), Settings::default());
        }
        // Newer fields keep their defaults when loading an older settings file.
        std::fs::write(file.path(), r#"{"appearance":"light"}"#).unwrap();
        let loaded = file.load();
        assert_eq!(loaded.appearance, Appearance::Light);
        assert!(loaded.mark_read_on_open);
        assert!(!loaded.always_show_reading_pane);
        assert!(loaded.keep_running);
        assert_eq!(loaded.mcp, McpSettings::default());
        std::fs::write(file.path(), r#"{"mcp":{"enabled":true}}"#).unwrap();
        let loaded = file.load().mcp;
        assert!(loaded.enabled);
        assert_eq!(loaded.port, catmail_mcp::DEFAULT_PORT);
    }

    #[test]
    fn a_value_that_does_not_parse_leaves_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let file = SettingsFile::new(dir.path().to_path_buf());
        let text = r#"{
            "appearance": "auto",
            "dark_theme": "Nord",
            "keep_running": null,
            "notify_new_mail": false,
            "mcp": {"enabled": true, "port": 70000},
            "added_later": 1
        }"#;
        std::fs::write(file.path(), text).unwrap();
        let loaded = file.load();
        // Invalid fields fall back to struct defaults (`keep_running` stays true), not
        // type defaults.
        assert_eq!(
            loaded,
            Settings {
                dark_theme: "Nord".into(),
                notify_new_mail: false,
                mcp: McpSettings {
                    enabled: true,
                    ..McpSettings::default()
                },
                ..Settings::default()
            }
        );
        // Keep a backup of the invalid file before overwriting.
        let bad = dir.path().join("settings.json.bad");
        assert_eq!(std::fs::read_to_string(&bad).unwrap(), text);
        file.queue(loaded.clone());
        file.write_pending();
        assert_eq!(file.load(), loaded);
        assert_eq!(std::fs::read_to_string(&bad).unwrap(), text);
    }

    #[test]
    fn dropped_values_are_named() {
        let (_, dropped, _) =
            parse(br#"{"appearance":"auto","mcp":{"port":-1},"keep_running":false}"#);
        assert_eq!(dropped, ["/appearance", "/mcp/port"]);
        let (_, dropped, _) = parse(br#"{"mcp":7}"#);
        assert_eq!(dropped, ["/mcp"]);
        assert_eq!(parse(b"{not json").1, [""]);
        assert!(parse(br#"{"mcp":{"enabled":true}}"#).1.is_empty());
    }

    #[test]
    fn a_save_keeps_what_the_app_does_not_know() {
        let dir = tempfile::tempdir().unwrap();
        let file = SettingsFile::new(dir.path().to_path_buf());
        // Simulate top-level and nested keys from a newer app version.
        std::fs::write(
            file.path(),
            r#"{"dark_theme":"Nord","added_later":[1],"mcp":{"port":9000,"host":"::1"}}"#,
        )
        .unwrap();
        let mut settings = file.load();
        settings.dark_theme = "Dracula".into();
        settings.mcp.enabled = true;
        file.queue(settings.clone());
        file.write_pending();
        let written: Value = serde_json::from_slice(&std::fs::read(file.path()).unwrap()).unwrap();
        assert_eq!(written["added_later"], serde_json::json!([1]));
        assert_eq!(
            written["mcp"],
            serde_json::json!({"enabled": true, "port": 9000, "host": "::1"})
        );
        assert_eq!(file.load(), settings);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_be_read_is_not_written_over() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let file = SettingsFile::new(dir.path().to_path_buf());
        std::fs::write(file.path(), r#"{"dark_theme":"Nord"}"#).unwrap();
        let mode = |mode| std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(file.path(), mode(0o000)).unwrap();
        if std::fs::read(file.path()).is_ok() {
            return; // Root can still read `000` files.
        }
        assert_eq!(file.load(), Settings::default());
        file.queue(Settings::default());
        file.write_pending();
        std::fs::set_permissions(file.path(), mode(0o600)).unwrap();
        assert_eq!(file.load().dark_theme, "Nord");
    }

    #[test]
    fn smart_folders_are_added_updated_and_removed() {
        let mut settings = Settings::default();
        let id = settings.sidebar.add_smart(sidebar::SmartFolder {
            name: "Reports".into(),
            query: "report".into(),
            has_attachments: true,
            ..sidebar::SmartFolder::default()
        });
        assert_eq!(id, 1);
        assert_eq!(settings.sidebar.smart(id).unwrap().name, "Reports");
        assert!(settings.sidebar.update_smart(
            id,
            sidebar::SmartFolder {
                name: "Recent".into(),
                within_days: Some(7),
                ..sidebar::SmartFolder::default()
            }
        ));
        let updated = settings.sidebar.smart(id).unwrap();
        assert_eq!(updated.name, "Recent");
        assert_eq!(updated.within_days, Some(7));
        assert_eq!(updated.summary().sketch(), "[smart.filter.days]");
        assert!(settings.sidebar.remove_smart(id));
        assert!(!settings.sidebar.remove_smart(id));
        assert!(settings.sidebar.smart_folders.is_empty());
    }

    #[test]
    fn text_size_steps_stay_in_range() {
        let at = |text_size| Settings {
            text_size,
            ..Settings::default()
        };
        assert_eq!(at(16.).stepped_text_size(1), 17.);
        assert_eq!(at(16.).stepped_text_size(-1), 15.);
        assert_eq!(at(18.).stepped_text_size(1), 18.);
        assert_eq!(at(14.).stepped_text_size(-1), 14.);
        // A size from a hand-edited file snaps to the offered ones.
        assert_eq!(at(15.5).stepped_text_size(0), 16.);
    }

    #[test]
    fn the_default_text_size_follows_the_system_and_the_others_scale_it() {
        let at = |text_size| Settings {
            text_size,
            ..Settings::default()
        };
        assert_eq!(at(16.).font_scale(), None);
        assert_eq!(at(18.).font_scale(), Some(1.125));
        assert_eq!(at(14.).font_scale(), Some(0.875));
        // A hand-edited size stays within the offered range.
        assert_eq!(at(64.).font_scale(), Some(1.125));
        assert_eq!(at(-3.).font_scale(), Some(0.875));
    }
}
