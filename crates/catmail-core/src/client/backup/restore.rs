//! Restoring a backup, in two steps. Staging reads the file into `<data>/restore/` and
//! checks it there: it can fail at any point with nothing changed, and the engine may be
//! running meanwhile. Swapping in puts what was staged in the live files' place, a few
//! renames under the data directory's lock before the database is opened; each looks at
//! what is there first, so one interrupted is finished by the next.

use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;

use catmail_store::{BlobStore, SecretUses, Store, private_file_options, schema_version_of};
use catmail_types::{BackupManifest, Restored};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use super::{DATABASE, Entry, damaged, manifest, not_a_backup, open, small, sync_dir};
use crate::engine::secrets::SecretStore;
use crate::engine::storage::new_secret_key;
use crate::{Config, Error, Result};

/// Marks a staged restore as whole, and says what goes with the data it replaces.
const READY: &str = "ready";
const STAGED_BLOBS: &str = "blobs";

/// The error an outbox entry held back by a restore shows.
const WITHHELD: &str = "restored from a backup: the computer the backup was made on may have \
                        sent this since";

/// What a staged restore leaves for the swap.
#[derive(Serialize, Deserialize, Default)]
struct Ready {
    /// Keyring entries the replaced database names and the restored one doesn't.
    forget: Vec<String>,
}

/// A backup read and checked, in the data directory's place or about to be. The files
/// of the config directory it carried are the caller's to put back
/// ([`write_config`](Self::write_config)): the engine doesn't know that directory.
#[derive(Debug)]
pub struct StagedRestore {
    pub restored: Restored,
    /// By their names in the config directory.
    config: Vec<(String, Vec<u8>)>,
}

impl StagedRestore {
    /// Whether the backup carried any of the config directory's files.
    pub fn has_config(&self) -> bool {
        !self.config.is_empty()
    }

    /// Puts the config directory's files the backup carried back in `dir`, each replaced
    /// whole. What the backup didn't carry stays as it is. Blocks.
    ///
    /// A frontend that keeps writing those files (its settings) stops before this, and
    /// starts over on them after.
    pub fn write_config(&self, dir: &Path) -> Result<()> {
        for (name, contents) in &self.config {
            let path = name
                .split('/')
                .fold(dir.to_path_buf(), |path, part| path.join(part));
            let parent = path.parent().unwrap_or(dir);
            fs::create_dir_all(parent)?;
            let mut file = NamedTempFile::new_in(parent)?;
            file.write_all(contents)?;
            file.as_file().sync_all()?;
            file.persist(&path).map_err(|e| e.error)?;
            sync_dir(parent)?;
        }
        Ok(())
    }
}

/// Reads the whole of the backup `file` and checks it as restoring it would, changing
/// nothing: the copy made for that is deleted again. Blocks.
pub fn check(file: &Path) -> Result<Restored> {
    let dir = tempfile::tempdir()?;
    Ok(stage(file, &dir.path().join("restore"), None)?.restored)
}

/// Stages the backup `file` in `dir`, replacing what was staged there before. `local` is
/// the keyring entries the database to be replaced names and where it sends their
/// secrets, if it could be read. Blocks. On failure nothing is left in `dir`.
pub(crate) fn stage(file: &Path, dir: &Path, local: Option<SecretUses>) -> Result<StagedRestore> {
    remove_dir(dir)?;
    catmail_store::create_private_dir(dir)?;
    let staged = read(file, dir, local);
    if staged.is_err()
        && let Err(e) = remove_dir(dir)
    {
        tracing::warn!(error = %e, "couldn't delete what was read of the backup");
    }
    staged
}

fn read(file: &Path, dir: &Path, local: Option<SecretUses>) -> Result<StagedRestore> {
    let database = dir.join(DATABASE);
    let blobs = BlobStore::open(dir.join(STAGED_BLOBS))?;
    let mut archive = open(file)?;
    let mut found: Option<BackupManifest> = None;
    let mut has_database = false;
    let mut config = Vec::new();
    for entry in archive.entries().map_err(damaged)? {
        let mut entry = entry.map_err(damaged)?;
        if found.is_none() {
            found = Some(manifest(entry)?);
            continue;
        }
        if !entry.header().entry_type().is_file() {
            continue; // a directory, a link: nothing a backup has
        }
        match Entry::named(&entry.path_bytes()) {
            Some(Entry::Manifest) | None => {}
            Some(Entry::Database) => {
                // Never over one already read: `create_new`.
                let mut options = private_file_options();
                options.create_new(true).write(true);
                let mut file = options.open(&database).map_err(|e| match e.kind() {
                    io::ErrorKind::AlreadyExists => {
                        Error::Backup("the backup is damaged: it has two databases".into())
                    }
                    _ => e.into(),
                })?;
                copy(&mut entry, &mut file)?;
                file.sync_all()?;
                has_database = true;
            }
            Some(Entry::Config(name)) => {
                let contents = small(&mut entry)?;
                config.retain(|(other, _)| *other != name);
                config.push((name, contents));
            }
            Some(Entry::Blob(hash)) => {
                let stored = blobs.put(&mut entry).map_err(reading)?;
                if stored != hash {
                    return Err(Error::Backup(format!(
                        "the backup is damaged: the file {hash} in it isn't what it was"
                    )));
                }
            }
        }
    }
    // To the end of the compressed stream, which is where its checksum is: the entries
    // end before it.
    let mut rest = archive.into_inner();
    io::copy(&mut rest, &mut io::sink()).map_err(damaged)?;
    let manifest = found.ok_or_else(not_a_backup)?;
    if !has_database {
        return Err(Error::Backup(
            "the backup is damaged: it has no database".into(),
        ));
    }

    // Before it is opened, which makes a database of a file that is none yet (an empty
    // one) and migrates it: it is the one the backup says it holds, or the backup isn't
    // what catmail wrote.
    let schema = schema_version_of(&database).map_err(unusable)?;
    if schema == 0 || schema != manifest.schema {
        return Err(Error::Backup(format!(
            "the backup is damaged: its database is at schema {schema}, not {} as it says",
            manifest.schema
        )));
    }
    // Migrates it to this catmail's schema. A staged file under the caller's lock on the
    // data directory, not the live database.
    let store = Store::open(&database).map_err(unusable)?;
    store.check().map_err(unusable)?;
    let withheld = store.write(|db| db.outbox().withhold(WITHHELD))?;
    // A keyring entry is kept only for the logins this computer stored it for: the
    // file names the entries and the servers both, and isn't to be believed on where a
    // secret kept here goes.
    let (renamed, changed) = store.write(|db| db.unbind_secrets(local.as_ref(), new_secret_key))?;
    if changed > 0 {
        tracing::warn!(
            changed,
            "the backup sends logins kept on this computer elsewhere than they were stored \
             for; they are asked for again"
        );
    } else if renamed > 0 {
        tracing::info!(
            renamed,
            "logins not kept on this computer are asked for again"
        );
    }
    let (new_keys, referenced) = store.read(|db| Ok((db.secret_keys()?, db.blob_references()?)))?;
    // The WAL into the file: only the file moves.
    store.close()?;
    let missing = referenced
        .iter()
        .filter(|hash| !blobs.path(hash).is_file())
        .count();
    if missing > 0 {
        tracing::warn!(missing, "the backup lacks files its rows refer to");
    }

    // Only what the database being replaced names: other data directories share the
    // keyring, and their entries aren't this one's to delete on a file's word.
    let local = local.unwrap_or_default();
    let mut forget: Vec<String> = local
        .keys()
        .filter(|key| !new_keys.contains(*key))
        .map(str::to_owned)
        .collect();
    forget.sort();
    let ready = serde_json::to_vec(&Ready { forget }).map_err(io::Error::other)?;
    let mut marker = NamedTempFile::new_in(dir)?;
    marker.write_all(&ready)?;
    marker.as_file().sync_all()?;
    marker.persist(dir.join(READY)).map_err(|e| e.error)?;
    sync_dir(dir)?;
    Ok(StagedRestore {
        restored: Restored {
            manifest,
            withheld: withheld as u64,
            missing_blobs: missing as u64,
        },
        config,
    })
}

/// Copies an entry out, telling a file that can't be read (damaged) from a disk that
/// can't be written.
fn copy(from: &mut impl Read, to: &mut impl Write) -> Result<()> {
    let mut buf = vec![0; 64 << 10];
    loop {
        let n = match from.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(damaged(e)),
        };
        to.write_all(&buf[..n])?;
    }
}

/// A failure of something that both read the file and wrote to disk: the file's, by what
/// the decoders say of bad input.
fn reading(e: io::Error) -> Error {
    use io::ErrorKind as K;
    match e.kind() {
        K::UnexpectedEof | K::InvalidData | K::InvalidInput => damaged(e),
        _ => e.into(),
    }
}

/// The database in the backup can't be used: from a later catmail than its manifest
/// says, or not sound.
fn unusable(e: catmail_store::Error) -> Error {
    Error::Backup(format!("the backup's database can't be used: {e}"))
}

fn remove_dir(dir: &Path) -> io::Result<()> {
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn remove_file(file: &Path) -> io::Result<()> {
    match fs::remove_file(file) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Puts a staged restore in the live files' place, if one is ready: the database, the
/// blobs. Returns whether it did. For under the data directory's lock, before the
/// database is opened. A restore staged and given up on (no marker) is deleted.
///
/// Each step looks at what is there, so that after a crash the next call goes on where
/// this one stopped; nothing is written down of how far it got.
pub(crate) fn swap_in(config: &Config, secrets: &dyn SecretStore) -> Result<bool> {
    let dir = config.restore_dir();
    let data = config.data_dir();
    let ready = match fs::read(dir.join(READY)) {
        Ok(ready) => ready,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            remove_dir(&dir)?;
            return Ok(false);
        }
        Err(e) => return Err(e.into()),
    };
    // Written whole or not at all; one that can't be read only costs keyring entries
    // nothing names.
    let ready: Ready = serde_json::from_slice(&ready).unwrap_or_default();

    let staged = dir.join(DATABASE);
    if staged.is_file() {
        // The old database's WAL beside the new one would be taken for its own.
        let live = config.db_path();
        for suffix in ["-wal", "-shm", ""] {
            let mut file = live.as_os_str().to_owned();
            file.push(suffix);
            remove_file(Path::new(&file))?;
        }
        fs::rename(&staged, &live)?;
        sync_dir(data)?;
    }

    let live = config.blob_dir();
    let replaced = data.join("blobs.replaced");
    let staged = dir.join(STAGED_BLOBS);
    if staged.is_dir() {
        if live.is_dir() {
            remove_dir(&replaced)?;
            fs::rename(&live, &replaced)?;
        }
        fs::rename(&staged, &live)?;
        sync_dir(data)?;
    }
    remove_dir(&replaced)?;

    for key in &ready.forget {
        if let Err(e) = secrets.delete(key) {
            tracing::warn!(error = %e, "failed to delete a password the restore left unused");
        }
    }
    remove_dir(&dir)?;
    tracing::info!("the data directory was restored from a backup");
    Ok(true)
}

#[cfg(test)]
mod tests {
    use secrecy::ExposeSecret;

    use super::*;
    use crate::MemorySecrets;

    /// A data directory with live files, and a restore staged beside them.
    struct Dir {
        dir: tempfile::TempDir,
        config: Config,
        secrets: MemorySecrets,
    }

    fn write(path: &Path, contents: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn staged() -> Dir {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        write(&data.join("catmail.db"), "old");
        write(&data.join("catmail.db-wal"), "old wal");
        write(&data.join("catmail.db-shm"), "old shm");
        write(&data.join("blobs/aa/old"), "old blob");
        write(&data.join("remote-images/kept"), "an image");
        write(&data.join("restore/catmail.db"), "new");
        write(&data.join("restore/blobs/bb/new"), "new blob");
        write(&data.join("restore/blobs/tmp/half"), "");
        let ready = Ready {
            forget: vec!["account:gone".into()],
        };
        write(
            &data.join("restore/ready"),
            &serde_json::to_string(&ready).unwrap(),
        );
        let secrets = MemorySecrets::default();
        secrets.set("account:gone", &"x".into()).unwrap();
        secrets.set("account:kept", &"y".into()).unwrap();
        Dir {
            config: Config::with_data_dir(data),
            dir,
            secrets,
        }
    }

    impl Dir {
        fn path(&self, name: &str) -> std::path::PathBuf {
            self.dir.path().join(name)
        }

        fn read(&self, name: &str) -> Option<String> {
            fs::read_to_string(self.path(name)).ok()
        }

        /// The restored files are the live ones, and nothing of the swap is left.
        fn assert_swapped(&self) {
            assert_eq!(self.read("catmail.db").as_deref(), Some("new"));
            assert_eq!(self.read("catmail.db-wal"), None, "the old one's");
            assert_eq!(self.read("catmail.db-shm"), None);
            assert_eq!(self.read("blobs/bb/new").as_deref(), Some("new blob"));
            assert_eq!(self.read("blobs/aa/old"), None);
            assert!(!self.path("restore").exists());
            assert!(!self.path("blobs.replaced").exists());
            assert_eq!(self.read("remote-images/kept").as_deref(), Some("an image"));
            assert!(self.secrets.get("account:gone").unwrap().is_none());
            let kept = self.secrets.get("account:kept").unwrap().unwrap();
            assert_eq!(kept.expose_secret(), "y");
        }
    }

    #[test]
    fn a_staged_restore_takes_the_live_files_place() {
        let dir = staged();
        assert!(swap_in(&dir.config, &dir.secrets).unwrap());
        dir.assert_swapped();
        // Nothing staged any more: the next opening finds nothing to do.
        assert!(!swap_in(&dir.config, &dir.secrets).unwrap());
        dir.assert_swapped();
    }

    #[test]
    fn a_swap_interrupted_at_any_step_is_finished_by_the_next() {
        // After each thing `swap_in` does, as a crash right then leaves the directory.
        type Step = (&'static str, fn(&Dir));
        let steps: [Step; 8] = [
            ("the WAL deleted", |d| {
                fs::remove_file(d.path("catmail.db-wal")).unwrap();
            }),
            ("the old database deleted", |d| {
                for file in ["catmail.db-wal", "catmail.db-shm", "catmail.db"] {
                    fs::remove_file(d.path(file)).unwrap();
                }
            }),
            ("the database moved", |d| {
                for file in ["catmail.db-wal", "catmail.db-shm"] {
                    fs::remove_file(d.path(file)).unwrap();
                }
                fs::rename(d.path("restore/catmail.db"), d.path("catmail.db")).unwrap();
            }),
            ("the old blobs moved aside", |d| {
                database_moved(d);
                fs::rename(d.path("blobs"), d.path("blobs.replaced")).unwrap();
            }),
            ("the blobs moved", |d| {
                database_moved(d);
                fs::rename(d.path("blobs"), d.path("blobs.replaced")).unwrap();
                fs::rename(d.path("restore/blobs"), d.path("blobs")).unwrap();
            }),
            ("half of the old blobs deleted", |d| {
                database_moved(d);
                fs::rename(d.path("blobs"), d.path("blobs.replaced")).unwrap();
                fs::rename(d.path("restore/blobs"), d.path("blobs")).unwrap();
                fs::remove_dir_all(d.path("blobs.replaced/aa")).unwrap();
            }),
            ("the old blobs deleted", |d| {
                database_moved(d);
                fs::remove_dir_all(d.path("blobs")).unwrap();
                fs::rename(d.path("restore/blobs"), d.path("blobs")).unwrap();
            }),
            ("the passwords forgotten", |d| {
                database_moved(d);
                fs::remove_dir_all(d.path("blobs")).unwrap();
                fs::rename(d.path("restore/blobs"), d.path("blobs")).unwrap();
                d.secrets.delete("account:gone").unwrap();
            }),
        ];
        fn database_moved(d: &Dir) {
            for file in ["catmail.db-wal", "catmail.db-shm"] {
                fs::remove_file(d.path(file)).unwrap();
            }
            fs::rename(d.path("restore/catmail.db"), d.path("catmail.db")).unwrap();
        }
        for (step, interrupt) in steps {
            let dir = staged();
            interrupt(&dir);
            assert!(swap_in(&dir.config, &dir.secrets).unwrap(), "after {step}");
            dir.assert_swapped();
        }
    }

    #[test]
    fn a_data_directory_with_nothing_in_it_takes_a_restore() {
        let dir = staged();
        for file in ["catmail.db", "catmail.db-wal", "catmail.db-shm"] {
            fs::remove_file(dir.path(file)).unwrap();
        }
        fs::remove_dir_all(dir.path("blobs")).unwrap();
        assert!(swap_in(&dir.config, &dir.secrets).unwrap());
        dir.assert_swapped();
    }

    #[test]
    fn a_restore_without_its_marker_was_given_up_on() {
        let dir = staged();
        fs::remove_file(dir.path("restore/ready")).unwrap();
        assert!(!swap_in(&dir.config, &dir.secrets).unwrap());
        assert!(!dir.path("restore").exists());
        assert_eq!(dir.read("catmail.db").as_deref(), Some("old"));
        assert_eq!(dir.read("blobs/aa/old").as_deref(), Some("old blob"));
        assert!(dir.secrets.get("account:gone").unwrap().is_some());
    }
}
