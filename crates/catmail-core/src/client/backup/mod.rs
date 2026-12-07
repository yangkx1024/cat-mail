//! Backup archive creation and restoration (see `docs/architecture/backup.md`).
//!
//! Each backup is a gzipped tar archive containing `manifest.json` first, followed by
//! config-directory files, the SQLite database, and referenced blobs. Restores stream the
//! archive once from start to finish. Passphrase-protected backups wrap the archive in an
//! `age` stream and include `secrets.json` for stored passwords.
//!
//! Archive entry names are matched against an explicit allowlist rather than joined to
//! filesystem paths; unrecognized entries are skipped.

mod age;
mod job;
mod restore;
mod write;

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;

use catmail_types::{BackupManifest, BackupScope, BlobHash};
use flate2::read::GzDecoder;
use secrecy::SecretString;
use serde::Deserialize;

pub use job::{Job, Progress};
pub use restore::{StagedRestore, check};
pub(crate) use restore::{Staging, stage, swap_in};
pub(crate) use write::back_up;

use crate::{Error, Result};

/// Archive format version written by this build; newer versions are rejected.
pub const FORMAT: u32 = 1;

/// Filename extension for catmail backup files.
pub const EXTENSION: &str = "catmailbackup";

/// Returns a timestamped default backup filename in local time, such as
/// `catmail-2026-12-06-093015.catmailbackup`.
pub fn file_name() -> String {
    let now = jiff::ZonedDateTime::now().strftime("%Y-%m-%d-%H%M%S");
    format!("catmail-{now}.{EXTENSION}")
}

const MANIFEST: &str = "manifest.json";
const SECRETS: &str = "secrets.json";
const DATABASE: &str = "catmail.db";
const CONFIG: &str = "config/";
const BLOBS: &str = "blobs/";

/// Config-directory files included in backups across all frontends (checked by
/// [`carries_config`]).
///
/// Uses an explicit allowlist rather than copying the whole config directory because on
/// macOS the config directory is also the data directory.
const CONFIG_FILES: [&str; 2] = ["settings.json", "mcp-tokens.json"];
const THEMES: &str = "themes/";
const THEME_EXTENSION: &str = ".json";

/// Maximum size accepted for manifest or config entries.
const SMALL_FILE: u64 = 8 << 20;

/// Options controlling backup creation.
#[derive(Debug, Clone, Default)]
pub struct BackupOptions {
    /// Frontend config directory whose settings and themes should be included (`None` backs
    /// up only the data directory).
    pub config_dir: Option<std::path::PathBuf>,
    /// Overwrite an existing file at `dest` (for save dialogs that already confirmed);
    /// when `false`, fails with [`Error::AlreadyExists`].
    pub replace: bool,
    /// Optional passphrase to encrypt the archive and export account/identity passwords
    /// (OAuth tokens are never exported). Cannot be recovered if forgotten.
    pub passphrase: Option<SecretString>,
    /// Which data-directory contents to include (metadata only vs. cached mail and blobs).
    pub scope: BackupScope,
}

/// Returns `true` if a backup includes the config-directory relative path `name` (such as
/// `settings.json` or `themes/Nord.json`).
pub fn carries_config(name: &str) -> bool {
    if CONFIG_FILES.contains(&name) {
        return true;
    }
    let Some(theme) = name.strip_prefix(THEMES) else {
        return false;
    };
    // Accept only single-level, non-hidden JSON filenames safe across all filesystems.
    theme.len() > THEME_EXTENSION.len()
        && theme.ends_with(THEME_EXTENSION)
        && !theme.starts_with('.')
        && !theme
            .chars()
            .any(|c| matches!(c, '/' | '\\' | ':') || c.is_control())
}

/// Known entry types inside a backup archive.
#[derive(Debug, PartialEq, Eq)]
enum Entry {
    Manifest,
    /// Stored passwords keyed by their database `secret_key` names.
    Secrets,
    Database,
    /// Config-directory file relative to the config directory.
    Config(String),
    Blob(BlobHash),
}

impl Entry {
    /// Parses a known entry path, returning `None` to skip unknown entries (such as those
    /// added by future versions).
    fn named(name: &[u8]) -> Option<Self> {
        let name = std::str::from_utf8(name).ok()?;
        match name {
            MANIFEST => Some(Self::Manifest),
            SECRETS => Some(Self::Secrets),
            DATABASE => Some(Self::Database),
            _ => {
                if let Some(file) = name.strip_prefix(CONFIG) {
                    return carries_config(file).then(|| Self::Config(file.to_owned()));
                }
                BlobHash::parse(name.strip_prefix(BLOBS)?).map(Self::Blob)
            }
        }
    }
}

/// Reads and returns the manifest from the first entry of `file` without scanning the
/// rest of the archive (use [`check`] for full verification).
///
/// Encrypted backups ([`is_encrypted`]) require `key` from [`unlock`], failing with
/// [`Error::PassphraseNeeded`] if omitted. Blocks until complete.
pub fn inspect(file: &Path, key: Option<&Key>) -> Result<BackupManifest> {
    // Throwaway job since only the manifest entry is read.
    let mut archive = open(file, key, &Job::new())?.archive;
    let mut entries = archive.entries().map_err(damaged)?;
    let first = entries.next().ok_or_else(not_a_backup)?.map_err(damaged)?;
    manifest(first)
}

/// Returns `true` if `file` starts with an `age` encryption header (requiring [`unlock`]);
/// does not verify whether the file is a valid backup.
pub fn is_encrypted(file: &Path) -> Result<bool> {
    let mut file = BufReader::new(File::open(file)?);
    Ok(file.fill_buf()?.starts_with(age::MAGIC))
}

/// File key unlocked from an encrypted backup via [`unlock`].
///
/// Bound to the specific archive file it was derived from and rejected if the file is
/// replaced afterward.
#[derive(Clone)]
pub struct Key(age::FileKey);

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(..)")
    }
}

/// Derives a decryption [`Key`] for an encrypted backup `file` ([`is_encrypted`]) using
/// `passphrase` (~1s and ~256 MiB for scrypt).
///
/// Fails with [`Error::WrongPassphrase`] if `passphrase` is incorrect, or
/// [`Error::Backup`] if the file is unencrypted or not passphrase-protected. Blocks.
pub fn unlock(file: &Path, passphrase: &SecretString) -> Result<Key> {
    let mut file = BufReader::new(File::open(file)?);
    if !file.fill_buf()?.starts_with(age::MAGIC) {
        return Err(Error::Backup(
            "this file is not encrypted: it takes no passphrase".into(),
        ));
    }
    age::unlock(file, passphrase).map(Key)
}

/// Opened backup archive stream ready to iterate entries.
struct Opened {
    /// Archive entries in stream order.
    archive: tar::Archive<GzDecoder<Box<dyn Read>>>,
    /// True if wrapped in an `age` stream sealed with a passphrase.
    encrypted: bool,
}

/// Opens `path` for reading, attaching byte progress tracking to `job`.
fn open(path: &Path, key: Option<&Key>, job: &Job) -> Result<Opened> {
    let file = File::open(path)?;
    job.begin(file.metadata()?.len());
    let mut file = BufReader::new(job.reading(file));
    let start = file.fill_buf()?;
    let encrypted = start.starts_with(age::MAGIC);
    let contents: Box<dyn Read> = if encrypted {
        let key = key.ok_or(Error::PassphraseNeeded)?;
        Box::new(age::Reader::new(file, &key.0)?)
    } else {
        // Check gzip magic bytes upfront so invalid files fail before streaming.
        if !start.starts_with(&[0x1f, 0x8b]) {
            return Err(not_a_backup());
        }
        Box::new(file)
    };
    Ok(Opened {
        archive: tar::Archive::new(GzDecoder::new(contents)),
        encrypted,
    })
}

/// Parses and validates the backup manifest from the archive's first entry, rejecting
/// backups written by newer format or schema versions.
fn manifest(mut entry: tar::Entry<'_, impl Read>) -> Result<BackupManifest> {
    if Entry::named(&entry.path_bytes()) != Some(Entry::Manifest) {
        return Err(not_a_backup());
    }
    let json = small(&mut entry)?;
    // Check version numbers before deserializing fields that older builds may not know.
    #[derive(Deserialize)]
    struct Versions {
        format: u32,
        schema: u32,
    }
    let versions: Versions = serde_json::from_slice(&json).map_err(|_| not_a_backup())?;
    let known = catmail_store::SCHEMA_VERSION;
    if versions.format > FORMAT || versions.schema > known {
        return Err(Error::Backup(format!(
            "the backup is from a newer catmail (format {}, schema {}; this one reads \
             format {FORMAT}, schema {known}); update catmail to restore it",
            versions.format, versions.schema
        )));
    }
    serde_json::from_slice(&json)
        .map_err(|e| Error::Backup(format!("the backup is damaged: its manifest: {e}")))
}

/// Reads an entry expected to fit within [`SMALL_FILE`].
fn small(entry: &mut impl Read) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let read = entry.take(SMALL_FILE + 1).read_to_end(&mut bytes);
    read.map_err(damaged)?;
    if bytes.len() as u64 > SMALL_FILE {
        return Err(Error::Backup(
            "the backup is damaged: a file in it is far too large".into(),
        ));
    }
    Ok(bytes)
}

fn not_a_backup() -> Error {
    Error::Backup("this file is not a catmail backup".into())
}

/// Maps an I/O read failure into a damaged-backup error.
fn damaged(e: io::Error) -> Error {
    Error::Backup(format!("the backup is damaged or cut short: {e}"))
}

/// Flushes directory metadata on Unix so renames persist across power loss.
fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_listed_config_files_are_carried() {
        for name in ["settings.json", "mcp-tokens.json", "themes/Nord.json"] {
            assert!(carries_config(name), "{name}");
        }
        for name in [
            "settings.json.bad",
            "gui.sock",
            "catmail.db",
            "themes/",
            "themes/.json",
            "themes/.hidden.json",
            "themes/a/b.json",
            "themes/..\\b.json",
            "themes/C:b.json",
            "themes/Nord.toml",
            "../settings.json",
            "themes/../settings.json",
        ] {
            assert!(!carries_config(name), "{name}");
        }
    }

    #[test]
    fn an_entry_is_one_a_backup_has_or_nothing() {
        let hash = "ab".repeat(32);
        assert_eq!(Entry::named(b"manifest.json"), Some(Entry::Manifest));
        assert_eq!(Entry::named(b"catmail.db"), Some(Entry::Database));
        assert_eq!(Entry::named(b"secrets.json"), Some(Entry::Secrets));
        assert_eq!(
            Entry::named(b"config/settings.json"),
            Some(Entry::Config("settings.json".into()))
        );
        assert_eq!(
            Entry::named(format!("blobs/{hash}").as_bytes()),
            Some(Entry::Blob(BlobHash::parse(&hash).unwrap()))
        );
        for name in [
            "blobs/../catmail.db",
            "blobs/ab/cd",
            "config/../catmail.db",
            "/etc/passwd",
            "./catmail.db",
            "catmail.db-wal",
            "config/secrets.json",
        ] {
            assert_eq!(Entry::named(name.as_bytes()), None, "{name}");
        }
        assert_eq!(Entry::named(&[0xff, 0xfe]), None);
    }
}
