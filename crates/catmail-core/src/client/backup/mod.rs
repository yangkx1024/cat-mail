//! Backing the data directory up into one file, and restoring it from one. See
//! `docs/architecture/backup.md`.
//!
//! The file is a gzipped tar: `manifest.json` first, then the files of the config
//! directory a backup carries, the database, and the blobs its rows refer to. A restore
//! reads it front to back, once.
//!
//! No entry's name is ever joined to a path: a name is looked up among the ones a backup
//! may have, and anything else is skipped.

mod restore;
mod write;

use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::Path;

use catmail_types::{BackupManifest, BlobHash};
use flate2::read::GzDecoder;
use serde::Deserialize;

pub use restore::{StagedRestore, check};
pub(crate) use restore::{stage, swap_in};
pub(crate) use write::back_up;

use crate::{Error, Result};

/// The layout of the file this catmail writes. A file with a later one is refused.
pub const FORMAT: u32 = 1;

/// What a backup file is named, after its date: `catmail-2026-12-06.catmailbackup`.
pub const EXTENSION: &str = "catmailbackup";

const MANIFEST: &str = "manifest.json";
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

/// What a file encrypted with a passphrase begins with (the age format): made by a later
/// catmail, with the passwords in it.
const ENCRYPTED: &[u8] = b"age-encryption.org/";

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
/// it. The rest of the file isn't read ([`check`] does that). Blocks.
pub fn inspect(file: &Path) -> Result<BackupManifest> {
    let mut archive = open(file)?;
    let mut entries = archive.entries().map_err(damaged)?;
    let first = entries.next().ok_or_else(not_a_backup)?.map_err(damaged)?;
    manifest(first)
}

/// The file's entries, in order.
fn open(file: &Path) -> Result<tar::Archive<GzDecoder<BufReader<File>>>> {
    let mut file = File::open(file)?;
    let mut start = [0; ENCRYPTED.len()];
    let read = read_up_to(&mut file, &mut start)?;
    if start[..read] == *ENCRYPTED {
        return Err(Error::Backup(
            "the backup is encrypted with a passphrase, which this catmail can't open; \
             update catmail to restore it"
                .into(),
        ));
    }
    // What gzip begins with. Without it the decoder says so only once read from.
    if read < 2 || start[..2] != [0x1f, 0x8b] {
        return Err(not_a_backup());
    }
    io::Seek::rewind(&mut file)?;
    Ok(tar::Archive::new(GzDecoder::new(BufReader::new(file))))
}

fn read_up_to(from: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut read = 0;
    while read < buf.len() {
        match from.read(&mut buf[read..])? {
            0 => break,
            n => read += n,
        }
    }
    Ok(read)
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
            "secrets.json",
        ] {
            assert_eq!(Entry::named(name.as_bytes()), None, "{name}");
        }
        assert_eq!(Entry::named(&[0xff, 0xfe]), None);
    }
}
