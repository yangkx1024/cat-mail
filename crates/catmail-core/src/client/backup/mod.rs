//! Backing the data directory up into one file, and restoring it from one. See
//! `docs/architecture/backup.md`.
//!
//! The file is a gzipped tar: `manifest.json` first, then the files of the config
//! directory a backup carries, the database, and the blobs its rows refer to. A restore
//! reads it front to back, once. One made with a passphrase is that same file sealed
//! with it (`age`), and has the passwords too, in `secrets.json`: they are in no other.
//! One of the settings and one with the mail kept here are the same file, the second
//! with a database that has the mail in it and the files that mail refers to.
//!
//! No entry's name is ever joined to a path: a name is looked up among the ones a backup
//! may have, and anything else is skipped.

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

/// The layout of the file this catmail writes. A file with a later one is refused.
pub const FORMAT: u32 = 1;

/// What a backup file's name ends in.
pub const EXTENSION: &str = "catmailbackup";

/// What a backup made now is named where nobody says: after the day and the time of
/// day here, `catmail-2026-12-06-093015.catmailbackup`, so that a second one the same day
/// is another file.
pub fn file_name() -> String {
    let now = jiff::ZonedDateTime::now().strftime("%Y-%m-%d-%H%M%S");
    format!("catmail-{now}.{EXTENSION}")
}

const MANIFEST: &str = "manifest.json";
const SECRETS: &str = "secrets.json";
const DATABASE: &str = "catmail.db";
const CONFIG: &str = "config/";
const BLOBS: &str = "blobs/";

/// The files of the config directory a backup carries, whichever frontend makes it: the
/// settings and the MCP tokens (their hashes), and the imported themes below. Here, not
/// with the frontends that write them, since the CLI makes backups too; each of them has
/// a test that its file is on the list ([`carries_config`]). A list, not the whole
/// directory: on macOS the config directory is the data directory.
const CONFIG_FILES: [&str; 2] = ["settings.json", "mcp-tokens.json"];
const THEMES: &str = "themes/";
const THEME_EXTENSION: &str = ".json";

/// A manifest or a config file larger than this isn't one.
const SMALL_FILE: u64 = 8 << 20;

/// How to make a backup.
#[derive(Debug, Clone, Default)]
pub struct BackupOptions {
    /// The frontend's config directory, for the settings in it to go along. `None`: the
    /// data directory alone.
    pub config_dir: Option<std::path::PathBuf>,
    /// Whether a file already at the destination is replaced: for one the user picked in
    /// a save dialog, which asked. Otherwise the backup fails with
    /// [`Error::AlreadyExists`] rather than write over anything.
    pub replace: bool,
    /// With a passphrase the passwords go along (the accounts', and those of the sending
    /// addresses that have one; never a provider's sign-in), and the whole file is
    /// encrypted with it: restoring takes the same passphrase, and nothing gets a
    /// forgotten one back. Without, no password leaves the keyring.
    pub passphrase: Option<SecretString>,
    /// What of the data directory goes in it: what no server has, or the mail kept here
    /// too, which makes a file about as large as the data directory and takes as long
    /// to write.
    pub scope: BackupScope,
}

/// Whether a backup carries the config directory's file `name` (relative, with `/`):
/// `settings.json`, `themes/Nord.json`.
pub fn carries_config(name: &str) -> bool {
    if CONFIG_FILES.contains(&name) {
        return true;
    }
    let Some(theme) = name.strip_prefix(THEMES) else {
        return false;
    };
    // One file of that directory, and none the system would hide or refuse.
    theme.len() > THEME_EXTENSION.len()
        && theme.ends_with(THEME_EXTENSION)
        && !theme.starts_with('.')
        && !theme
            .chars()
            .any(|c| matches!(c, '/' | '\\' | ':') || c.is_control())
}

/// An entry of the file this catmail knows what to do with.
#[derive(Debug, PartialEq, Eq)]
enum Entry {
    Manifest,
    /// The passwords, by their keyring entries' names in the database.
    Secrets,
    Database,
    /// A file of the config directory, by its name there.
    Config(String),
    Blob(BlobHash),
}

impl Entry {
    /// `None` for a name no backup has: left alone, as a later catmail may have put it
    /// there.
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

/// What the backup `file` says is in it, from its first entry: to show before restoring
/// it. The rest of the file isn't read ([`check`] does that). An encrypted one
/// ([`is_encrypted`]) takes its key ([`unlock`]), and fails with
/// [`Error::PassphraseNeeded`] without. Blocks.
pub fn inspect(file: &Path, key: Option<&Key>) -> Result<BackupManifest> {
    // Nobody follows the reading of one entry.
    let mut archive = open(file, key, &Job::new())?.archive;
    let mut entries = archive.entries().map_err(damaged)?;
    let first = entries.next().ok_or_else(not_a_backup)?.map_err(damaged)?;
    manifest(first)
}

/// Whether `file` is encrypted with a passphrase, which reading it then takes
/// ([`unlock`]): to ask for it first. Says nothing of whether the file is a backup.
pub fn is_encrypted(file: &Path) -> Result<bool> {
    let mut file = BufReader::new(File::open(file)?);
    Ok(file.fill_buf()?.starts_with(age::MAGIC))
}

/// What reads one encrypted backup: out of the file with its passphrase ([`unlock`]),
/// once, for everything that reads the file after. It opens that file only, and not
/// one written in its place since.
#[derive(Clone)]
pub struct Key(age::FileKey);

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(..)")
    }
}

/// Opens the encrypted backup `file` ([`is_encrypted`]) with its passphrase, which takes
/// about a second and 256 MB to try: fails with [`Error::WrongPassphrase`] if it is
/// another, and with [`Error::Backup`] for a file no passphrase opens. Blocks.
pub fn unlock(file: &Path, passphrase: &SecretString) -> Result<Key> {
    let mut file = BufReader::new(File::open(file)?);
    if !file.fill_buf()?.starts_with(age::MAGIC) {
        return Err(Error::Backup(
            "this file is not encrypted: it takes no passphrase".into(),
        ));
    }
    age::unlock(file, passphrase).map(Key)
}

/// A backup file being read.
struct Opened {
    /// Its entries, in order.
    archive: tar::Archive<GzDecoder<Box<dyn Read>>>,
    /// Whether it was sealed with a passphrase: no one without it wrote what is in it.
    encrypted: bool,
}

/// Opens the backup at `path`; what is read of it from here on is `job`'s progress.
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
        // What gzip begins with. Without it the decoder says so only once read from.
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

/// Reads the manifest from the file's first entry, and refuses a backup this catmail is
/// too old for.
fn manifest(mut entry: tar::Entry<'_, impl Read>) -> Result<BackupManifest> {
    if Entry::named(&entry.path_bytes()) != Some(Entry::Manifest) {
        return Err(not_a_backup());
    }
    let json = small(&mut entry)?;
    // The versions first: the rest may hold what this catmail can't read.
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

/// The whole of an entry that is small when it is what it should be.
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

/// A failure to read the file's content: cut short, or changed since it was written.
fn damaged(e: io::Error) -> Error {
    Error::Backup(format!("the backup is damaged or cut short: {e}"))
}

/// Makes what was renamed in `dir` last: a rename is in the directory, and only reaches
/// the disk with it. Unix; elsewhere the file system keeps its own order.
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
