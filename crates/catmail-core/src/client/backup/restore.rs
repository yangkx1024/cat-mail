//! Restoring a backup, in two steps. Staging reads the file into `<data>/restore/` and
//! checks it there: it can fail at any point with nothing changed, and the engine may be
//! running meanwhile. Swapping in puts what was staged in the live files' place, a few
//! renames under the data directory's lock before the database is opened; each looks at
//! what is there first, so one interrupted is finished by the next.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;

use catmail_store::{BlobStore, SecretUses, Store, private_file_options, schema_version_of};
use catmail_types::{BackupManifest, Restored};
use secrecy::SecretString;
use secrecy::zeroize::Zeroizing;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use super::{
    DATABASE, Entry, Job, Key, Opened, damaged, manifest, not_a_backup, open, small, sync_dir,
};
use crate::engine::secrets::SecretStore;
use crate::engine::storage::new_secret_key;
use crate::{Config, Error, Result};

/// Marks a staged restore as whole, and says what goes with the data it replaces.
const READY: &str = "ready";
/// The keyring entries made for a staged restore, written before the first of them is:
/// they go with a restore given up on, as the files it read do.
const MADE: &str = "made";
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
            let mut parts: Vec<&str> = name.split('/').collect();
            let file = parts.pop().unwrap_or_default();
            let parent = parts
                .iter()
                .fold(dir.to_path_buf(), |dir, part| dir.join(part));
            fs::create_dir_all(&parent)?;
            write_whole(&parent, file, contents)?;
        }
        Ok(())
    }
}

/// Reads the whole of the backup `file` and checks it as restoring it would, changing
/// nothing: the copy made for that is deleted again, and no password is put in the
/// keyring. An encrypted one takes its key, as [`inspect`](super::inspect) does.
/// Blocks; `job` follows it and stops it, with [`Error::Cancelled`].
pub fn check(file: &Path, key: Option<&Key>, job: &Job) -> Result<Restored> {
    let dir = tempfile::tempdir()?;
    let to = Staging {
        dir: &dir.path().join("restore"),
        local: None,
        secrets: None,
        job,
    };
    Ok(stage(file, key, to)?.restored)
}

/// Where a backup is staged, and what of this computer's goes into that.
pub(crate) struct Staging<'a> {
    pub dir: &'a Path,
    /// The keyring entries the database to be replaced names and where it sends their
    /// secrets, if it could be read.
    pub local: Option<SecretUses>,
    /// The keyring, for the passwords the backup brings and those made for a restore
    /// staged here before. `None` to only check the file.
    pub secrets: Option<&'a dyn SecretStore>,
    /// Whoever asked for it follows the reading of the file with it, and stops it.
    pub job: &'a Job,
}

/// Stages the backup `file` (with the key of an encrypted one) in `to.dir`,
/// replacing what was staged there before. Blocks. On failure nothing is left there, nor
/// in the keyring; stopped (`to.job`) it fails with [`Error::Cancelled`].
pub(crate) fn stage(file: &Path, key: Option<&Key>, to: Staging<'_>) -> Result<StagedRestore> {
    let (dir, secrets, job) = (to.dir, to.secrets, to.job);
    job.check()?;
    discard(dir, secrets)?;
    catmail_store::create_private_dir(dir)?;
    let staged = job.outcome(read(file, key, to));
    if staged.is_err()
        && let Err(e) = discard(dir, secrets)
    {
        tracing::warn!(error = %e, "couldn't delete what was read of the backup");
    }
    staged
}

/// Deletes a staged restore that won't be swapped in: its files, and the keyring entries
/// made for the passwords it brought. Not the entries of one whose swap began and didn't
/// end: its database is the live one by then, and its rows name them.
fn discard(dir: &Path, secrets: Option<&dyn SecretStore>) -> io::Result<()> {
    let installed = dir.join(READY).is_file() && !dir.join(DATABASE).is_file();
    if let Some(secrets) = secrets
        && !installed
        && let Ok(made) = fs::read(dir.join(MADE))
    {
        // Written whole before any of them was made.
        let made: Vec<String> = serde_json::from_slice(&made).unwrap_or_default();
        for key in made {
            if let Err(e) = secrets.delete(&key) {
                tracing::warn!(error = %e, "failed to delete a password a restore given up on brought");
            }
        }
    }
    remove_staging(dir)
}

/// Deletes a staging directory whose keyring entries are settled: deleted, or the live
/// rows'. The list of them goes first, on its own: a directory half deleted, the marker
/// gone and the list still there, would be taken for a restore given up on, and the
/// entries deleted by it.
fn remove_staging(dir: &Path) -> io::Result<()> {
    if dir.join(MADE).is_file() {
        remove_file(&dir.join(MADE))?;
        sync_dir(dir)?;
    }
    remove_dir(dir)
}

/// The passwords an encrypted backup carries, by the names its rows have for their
/// keyring entries.
type Passwords = HashMap<String, SecretString>;

fn passwords(json: Zeroizing<Vec<u8>>) -> Result<Passwords> {
    let map: HashMap<String, String> = serde_json::from_slice(&json)
        .map_err(|_| Error::Backup("the backup is damaged: its passwords can't be read".into()))?;
    Ok(map
        .into_iter()
        .map(|(key, password)| (key, password.into()))
        .collect())
}

/// Puts the passwords the backup carries for its rows in the keyring, each in a new
/// entry: none that a row of this computer names, whose password it may no longer be.
/// Returns the entries' new names by the ones the backup's rows have, for the rows to
/// take ([`Db::rekey_secrets`](catmail_store::Db::rekey_secrets)). Secret first, row
/// second, as for a new account. Without a keyring (a check) none is made.
fn bring(
    passwords: &Passwords,
    store: &Store,
    dir: &Path,
    secrets: Option<&dyn SecretStore>,
) -> Result<HashMap<String, String>> {
    if passwords.is_empty() {
        return Ok(HashMap::new());
    }
    let uses = store.read(|db| db.secret_uses())?;
    let brought: HashMap<String, String> = passwords
        .keys()
        .filter_map(|key| {
            let (kind, email) = uses.password_of(key)?;
            Some((key.clone(), new_secret_key(kind, email)))
        })
        .collect();
    if let Some(secrets) = secrets.filter(|_| !brought.is_empty()) {
        // Their names first, on disk: whatever happens next, a restore that isn't
        // swapped in leaves none of them behind.
        let made: Vec<&String> = brought.values().collect();
        let made = serde_json::to_vec(&made).map_err(io::Error::other)?;
        write_whole(dir, MADE, &made)?;
        for (key, new) in &brought {
            secrets.set(new, &passwords[key])?;
        }
    }
    Ok(brought)
}

/// Writes the small file `name` in `dir`, whole or not at all, and to the disk.
fn write_whole(dir: &Path, name: &str, contents: &[u8]) -> io::Result<()> {
    let mut file = NamedTempFile::new_in(dir)?;
    file.write_all(contents)?;
    file.as_file().sync_all()?;
    file.persist(dir.join(name)).map_err(|e| e.error)?;
    sync_dir(dir)
}

fn read(file: &Path, key: Option<&Key>, to: Staging<'_>) -> Result<StagedRestore> {
    let Staging {
        dir,
        local,
        secrets,
        job,
    } = to;
    let kept = secrets.is_some();
    let database = dir.join(DATABASE);
    let blobs = BlobStore::open(dir.join(STAGED_BLOBS))?;
    let Opened {
        mut archive,
        encrypted,
    } = open(file, key, job)?;
    let mut found: Option<BackupManifest> = None;
    let mut has_database = false;
    let mut config = Vec::new();
    let mut carried = Passwords::new();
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
            // Only out of a file sealed with the passphrase: whoever wrote them knew it.
            // In any other they aren't catmail's doing, and are left alone.
            Some(Entry::Secrets) if encrypted => {
                carried = passwords(Zeroizing::new(small(&mut entry)?))?;
            }
            Some(Entry::Secrets) => {}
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
                // A copy that is only checked is deleted again: nothing waits for the
                // disk on its account.
                let stored = if kept {
                    blobs.put(&mut entry)
                } else {
                    blobs.put_unsynced(&mut entry)
                }
                .map_err(reading)?;
                if stored != hash {
                    return Err(Error::Backup(format!(
                        "the backup is damaged: the file {hash} in it isn't what it was"
                    )));
                }
            }
        }
    }
    // To the end of the compressed stream, which is where its checksum is: the entries
    // end before it. Then to the end of the file: a sealed one says there that nothing
    // was cut off.
    let mut rest = archive.into_inner();
    io::copy(&mut rest, &mut io::sink()).map_err(damaged)?;
    io::copy(&mut rest.into_inner(), &mut io::sink()).map_err(damaged)?;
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
    let stop = {
        let job = job.clone();
        move || job.is_cancelled()
    };
    store.check(stop).map_err(unusable)?;
    // Before anything of it reaches the keyring.
    job.check()?;
    let withheld = store.write(|db| db.outbox().withhold(WITHHELD))?;
    // A keyring entry is kept only for the logins this computer stored it for: the
    // file names the entries and the servers both, and isn't to be believed on where a
    // secret kept here goes.
    // Except where the backup brought the password: that one goes where the backup
    // says, in an entry of its own.
    let brought = bring(&carried, &store, dir, secrets)?;
    drop(carried);
    let rekeyed = store.write(|db| db.rekey_secrets(local.as_ref(), &brought, new_secret_key))?;
    if rekeyed.changed > 0 {
        tracing::warn!(
            changed = rekeyed.changed,
            "the backup sends logins kept on this computer elsewhere than they were stored \
             for; they are asked for again"
        );
    } else if rekeyed.unbound > 0 {
        tracing::info!(
            renamed = rekeyed.unbound,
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
    // The marker says the files are all there, their names too.
    if kept {
        blobs.sync_dirs()?;
    }
    // The last chance: with the marker it is staged.
    job.check()?;
    write_whole(dir, READY, &ready)?;
    Ok(StagedRestore {
        restored: Restored {
            manifest,
            withheld: withheld as u64,
            missing_blobs: missing as u64,
            passwords: rekeyed.brought as u64,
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
/// database is opened. A restore staged and given up on (no marker) is deleted, with the
/// passwords it brought.
///
/// Each step looks at what is there, so that after a crash the next call goes on where
/// this one stopped; nothing is written down of how far it got.
pub(crate) fn swap_in(config: &Config, secrets: &dyn SecretStore) -> Result<bool> {
    let dir = config.restore_dir();
    let data = config.data_dir();
    let ready = match fs::read(dir.join(READY)) {
        Ok(ready) => ready,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            discard(&dir, Some(secrets))?;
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
    remove_staging(&dir)?;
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

    #[test]
    fn the_passwords_a_restore_brought_go_with_it_when_it_is_given_up_on() {
        let dir = staged();
        let made = ["account:brought", "identity:brought"];
        write(
            &dir.path("restore/made"),
            &serde_json::to_string(&made).unwrap(),
        );
        for key in made {
            dir.secrets.set(key, &"from the backup".into()).unwrap();
        }
        // Swapped in, they are the restored accounts'.
        assert!(swap_in(&dir.config, &dir.secrets).unwrap());
        dir.assert_swapped();
        for key in made {
            assert!(dir.secrets.get(key).unwrap().is_some(), "{key}");
        }

        // Given up on, they are no one's.
        let dir = staged();
        write(
            &dir.path("restore/made"),
            &serde_json::to_string(&made).unwrap(),
        );
        for key in made {
            dir.secrets.set(key, &"from the backup".into()).unwrap();
        }
        fs::remove_file(dir.path("restore/ready")).unwrap();
        assert!(!swap_in(&dir.config, &dir.secrets).unwrap());
        for key in made {
            assert!(dir.secrets.get(key).unwrap().is_none(), "{key}");
        }
        assert!(dir.secrets.get("account:kept").unwrap().is_some());
    }

    /// What is left of a swap whose last step, deleting the staging directory, was cut
    /// short doesn't cost the restored accounts their passwords.
    #[cfg(unix)]
    #[test]
    fn a_swap_cut_short_while_tidying_up_keeps_the_passwords_it_brought() {
        use std::os::unix::fs::PermissionsExt;

        let dir = staged();
        write(&dir.path("restore/made"), r#"["account:brought"]"#);
        dir.secrets
            .set("account:brought", &"from the backup".into())
            .unwrap();
        // Something in the directory that can't be deleted: the tidying stops there
        // (unless whoever runs the test may delete anything).
        let stuck = dir.path("restore/stuck");
        write(&stuck.join("file"), "");
        let locked = fs::Permissions::from_mode(0o500);
        fs::set_permissions(&stuck, locked).unwrap();
        let swapped = swap_in(&dir.config, &dir.secrets);
        fs::set_permissions(&stuck, fs::Permissions::from_mode(0o700)).ok();
        assert!(!dir.path("restore/made").exists(), "{swapped:?}");

        // The worst it could have left: the marker gone as well.
        fs::remove_file(dir.path("restore/ready")).ok();
        swap_in(&dir.config, &dir.secrets).unwrap();
        assert!(!dir.path("restore").exists());
        assert!(dir.secrets.get("account:brought").unwrap().is_some());
    }

    #[test]
    fn a_restore_begun_over_a_half_swapped_one_keeps_the_passwords_its_rows_name() {
        let dir = staged();
        let made = ["account:brought"];
        write(
            &dir.path("restore/made"),
            &serde_json::to_string(&made).unwrap(),
        );
        dir.secrets
            .set("account:brought", &"from the backup".into())
            .unwrap();
        // The database went in, the files didn't: the live rows name the entry now.
        fs::rename(dir.path("restore/catmail.db"), dir.path("catmail.db")).unwrap();

        // Another backup is staged over it, and can't be read.
        let not = dir.path("not.catmailbackup");
        write(&not, "no backup");
        let to = Staging {
            dir: &dir.path("restore"),
            local: None,
            secrets: Some(&dir.secrets),
            job: &Job::new(),
        };
        stage(&not, None, to).unwrap_err();
        assert!(dir.secrets.get("account:brought").unwrap().is_some());
    }

    /// As [`a_swap_cut_short_while_tidying_up_keeps_the_passwords_it_brought`], for the
    /// staging directory of a half-swapped restore that another one replaces.
    #[cfg(unix)]
    #[test]
    fn replacing_a_half_swapped_restore_cut_short_keeps_the_passwords_its_rows_name() {
        use std::os::unix::fs::PermissionsExt;

        let dir = staged();
        write(&dir.path("restore/made"), r#"["account:brought"]"#);
        dir.secrets
            .set("account:brought", &"from the backup".into())
            .unwrap();
        fs::rename(dir.path("restore/catmail.db"), dir.path("catmail.db")).unwrap();
        let stuck = dir.path("restore/stuck");
        write(&stuck.join("file"), "");
        fs::set_permissions(&stuck, fs::Permissions::from_mode(0o500)).unwrap();
        let discarded = discard(&dir.path("restore"), Some(&dir.secrets));
        fs::set_permissions(&stuck, fs::Permissions::from_mode(0o700)).ok();
        assert!(!dir.path("restore/made").exists(), "{discarded:?}");

        // The worst it could have left: the marker gone, and the next opening.
        fs::remove_file(dir.path("restore/ready")).ok();
        assert!(!swap_in(&dir.config, &dir.secrets).unwrap());
        assert!(dir.secrets.get("account:brought").unwrap().is_some());
    }
}
