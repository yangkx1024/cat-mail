//! Two-phase backup restoration:
//!
//! 1. **Stage**: Streams and validates the backup into `<data>/restore/` while the engine
//!    may still be running; any failure leaves live data untouched.
//! 2. **Swap in**: Under the data directory lock before opening SQLite, atomically moves
//!    staged files into place, inspecting existing files at each step so an interrupted
//!    swap resumes cleanly on the next open.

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

/// Marker file indicating a complete staged restore ready for swap-in.
const READY: &str = "ready";
/// Manifest of keyring entries created during staging (written before creating any entry)
/// so an aborted restore can delete them.
const MADE: &str = "made";
const STAGED_BLOBS: &str = "blobs";

/// Error message attached to outbox entries withheld during restore.
const WITHHELD: &str = "restored from a backup: the computer the backup was made on may have \
                        sent this since";

/// Metadata stored in `READY` for the swap-in step.
#[derive(Serialize, Deserialize, Default)]
struct Ready {
    /// Keyring entries referenced by the replaced database but not by the restored one.
    forget: Vec<String>,
}

/// Validated backup staged for swap-in (or just swapped in).
///
/// Config-directory files extracted from the archive are applied by the caller via
/// [`write_config`](Self::write_config) because the engine does not track the config
/// directory path.
#[derive(Debug)]
pub struct StagedRestore {
    pub restored: Restored,
    /// Config files keyed by relative path within the config directory.
    config: Vec<(String, Vec<u8>)>,
}

impl StagedRestore {
    /// Returns `true` if the backup included any config-directory files.
    pub fn has_config(&self) -> bool {
        !self.config.is_empty()
    }

    /// Writes carried config files atomically into `dir`, leaving unlisted files untouched
    /// (blocking).
    ///
    /// Frontends that auto-save settings should pause writes around this call and reload
    /// afterward.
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

/// Reads and verifies the entire backup `file` in a temporary directory without altering
/// live data or writing to the keyring (blocking).
///
/// Encrypted backups require `key` from [`unlock`](super::unlock) as in
/// [`inspect`](super::inspect); `job` tracks progress and cancels with
/// [`Error::Cancelled`].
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

/// Inputs for staging a restore into a target directory.
pub(crate) struct Staging<'a> {
    pub dir: &'a Path,
    /// Keyring entries used by the live database being replaced, if readable.
    pub local: Option<SecretUses>,
    /// Keyring store for imported passwords and cleanup of aborted stagings (`None` for
    /// read-only verification).
    pub secrets: Option<&'a dyn SecretStore>,
    /// Progress and cancellation handle for the restore.
    pub job: &'a Job,
}

/// Stages `file` into `to.dir`, replacing any prior staging (blocking).
///
/// Cleans up partial files and imported keyring entries on failure; cancellation via
/// `to.job` returns [`Error::Cancelled`].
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

/// Removes an abandoned staged restore and any keyring entries it created, unless swap-in
/// already moved the staged database into the live path.
fn discard(dir: &Path, secrets: Option<&dyn SecretStore>) -> io::Result<()> {
    let installed = dir.join(READY).is_file() && !dir.join(DATABASE).is_file();
    if let Some(secrets) = secrets
        && !installed
        && let Ok(made) = fs::read(dir.join(MADE))
    {
        // `MADE` is persisted atomically before writing any imported secrets.
        let made: Vec<String> = serde_json::from_slice(&made).unwrap_or_default();
        for key in made {
            if let Err(e) = secrets.delete(&key) {
                tracing::warn!(error = %e, "failed to delete a password a restore given up on brought");
            }
        }
    }
    remove_staging(dir)
}

/// Removes the staging directory once its keyring entries are settled.
///
/// Deletes `MADE` and syncs the directory first so a crash mid-deletion cannot leave
/// `MADE` without `READY` and trick the next run into deleting live passwords.
fn remove_staging(dir: &Path) -> io::Result<()> {
    if dir.join(MADE).is_file() {
        remove_file(&dir.join(MADE))?;
        sync_dir(dir)?;
    }
    remove_dir(dir)
}

/// Passwords extracted from an encrypted backup, keyed by the archive's `secret_key`
/// names.
type Passwords = HashMap<String, SecretString>;

fn passwords(json: Zeroizing<Vec<u8>>) -> Result<Passwords> {
    let map: HashMap<String, String> = serde_json::from_slice(&json)
        .map_err(|_| Error::Backup("the backup is damaged: its passwords can't be read".into()))?;
    Ok(map
        .into_iter()
        .map(|(key, password)| (key, password.into()))
        .collect())
}

/// Writes imported backup passwords under fresh keyring keys and returns a map from old
/// database keys to new keys for [`Db::rekey_secrets`](catmail_store::Db::rekey_secrets).
///
/// Writes `MADE` before creating keyring entries (secret-first, matching account creation);
/// skipped when `secrets` is `None` (verification mode).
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
        // Persist `MADE` first so an aborted restore always knows which keys to clean up.
        let made: Vec<&String> = brought.values().collect();
        let made = serde_json::to_vec(&made).map_err(io::Error::other)?;
        write_whole(dir, MADE, &made)?;
        for (key, new) in &brought {
            secrets.set(new, &passwords[key])?;
        }
    }
    Ok(brought)
}

/// Atomically writes and fsyncs `contents` to `dir/name`.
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
            continue; // Skip directories and symlinks.
        }
        match Entry::named(&entry.path_bytes()) {
            Some(Entry::Manifest) | None => {}
            // Accept `secrets.json` only from passphrase-encrypted backups so tampered
            // plaintext archives cannot inject passwords.
            Some(Entry::Secrets) if encrypted => {
                carried = passwords(Zeroizing::new(small(&mut entry)?))?;
            }
            Some(Entry::Secrets) => {}
            Some(Entry::Database) => {
                // Reject duplicate database entries with `create_new`.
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
                // Skip directory/file fsync when running read-only `check`.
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
    // Drain the gzip stream (verifying its CRC/length trailer) and the outer `age`
    // stream (verifying the final authenticated chunk).
    let mut rest = archive.into_inner();
    io::copy(&mut rest, &mut io::sink()).map_err(damaged)?;
    io::copy(&mut rest.into_inner(), &mut io::sink()).map_err(damaged)?;
    let manifest = found.ok_or_else(not_a_backup)?;
    if !has_database {
        return Err(Error::Backup(
            "the backup is damaged: it has no database".into(),
        ));
    }

    // Verify the database schema version before opening `Store` (which initializes empty
    // files and runs migrations).
    let schema = schema_version_of(&database).map_err(unusable)?;
    if schema == 0 || schema != manifest.schema {
        return Err(Error::Backup(format!(
            "the backup is damaged: its database is at schema {schema}, not {} as it says",
            manifest.schema
        )));
    }
    // Open the staged database (migrating it if older) under the caller's lock.
    let store = Store::open(&database).map_err(unusable)?;
    let stop = {
        let job = job.clone();
        move || job.is_cancelled()
    };
    store.check(stop).map_err(unusable)?;
    // Abort before writing imported secrets to the keyring if cancelled.
    job.check()?;
    let withheld = store.write(|db| db.outbox().withhold(WITHHELD))?;
    // Bind local keyring entries only when they match the same account/server; passwords
    // carried by an encrypted backup get fresh entries via `bring`.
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
    // Checkpoint WAL into the single database file before moving it.
    store.close()?;
    let missing = referenced
        .iter()
        .filter(|hash| !blobs.path(hash).is_file())
        .count();
    if missing > 0 {
        tracing::warn!(missing, "the backup lacks files its rows refer to");
    }

    // Only forget keys previously referenced by this data directory; other data directories
    // may share the same keyring.
    let local = local.unwrap_or_default();
    let mut forget: Vec<String> = local
        .keys()
        .filter(|key| !new_keys.contains(*key))
        .map(str::to_owned)
        .collect();
    forget.sort();
    let ready = serde_json::to_vec(&Ready { forget }).map_err(io::Error::other)?;
    // Sync staged blob directories before writing the `READY` marker.
    if kept {
        blobs.sync_dirs()?;
    }
    // Last cancellation check before committing `READY`.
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

/// Copies an archive entry into `to`, distinguishing archive corruption (`damaged`) from
/// destination disk write errors.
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

/// Classifies `BlobStore::put` I/O errors as archive corruption vs. local disk failure.
fn reading(e: io::Error) -> Error {
    use io::ErrorKind as K;
    match e.kind() {
        K::UnexpectedEof | K::InvalidData | K::InvalidInput => damaged(e),
        _ => e.into(),
    }
}

/// Formats an unusable staged database error as [`Error::Backup`].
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

/// Swaps a ready staged restore into the live database and blob locations under the data
/// directory lock before opening SQLite, returning `true` if a restore occurred.
///
/// Discards any incomplete staging (missing `READY`) along with its imported passwords.
/// Each step inspects filesystem state so an interrupted swap resumes cleanly on the next
/// open.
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
    // `READY` is written atomically; fall back to defaults if somehow unreadable.
    let ready: Ready = serde_json::from_slice(&ready).unwrap_or_default();

    let staged = dir.join(DATABASE);
    if staged.is_file() {
        // Delete any leftover WAL/SHM files so SQLite does not replay old frames onto the
        // restored database.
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

        /// Asserts that restored files are live and temporary swap directories are gone.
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
        // Second call finds nothing staged and returns `false`.
        assert!(!swap_in(&dir.config, &dir.secrets).unwrap());
        dir.assert_swapped();
    }

    #[test]
    fn a_swap_interrupted_at_any_step_is_finished_by_the_next() {
        // Simulate a crash immediately after each swap step.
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
        // Swapped in, the imported passwords remain for the restored accounts.
        assert!(swap_in(&dir.config, &dir.secrets).unwrap());
        dir.assert_swapped();
        for key in made {
            assert!(dir.secrets.get(key).unwrap().is_some(), "{key}");
        }

        // Discarded, the imported passwords are deleted.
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

    /// Verifies that an interrupted cleanup of the staging directory preserves passwords
    /// imported by the completed swap.
    #[cfg(unix)]
    #[test]
    fn a_swap_cut_short_while_tidying_up_keeps_the_passwords_it_brought() {
        use std::os::unix::fs::PermissionsExt;

        let dir = staged();
        write(&dir.path("restore/made"), r#"["account:brought"]"#);
        dir.secrets
            .set("account:brought", &"from the backup".into())
            .unwrap();
        // Make a subdirectory unremovable so cleanup halts partway (unless run as root).
        let stuck = dir.path("restore/stuck");
        write(&stuck.join("file"), "");
        let locked = fs::Permissions::from_mode(0o500);
        fs::set_permissions(&stuck, locked).unwrap();
        let swapped = swap_in(&dir.config, &dir.secrets);
        fs::set_permissions(&stuck, fs::Permissions::from_mode(0o700)).ok();
        assert!(!dir.path("restore/made").exists(), "{swapped:?}");

        // Even if `ready` was also removed, the next open must keep `account:brought`.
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
        // Database already swapped in, blobs not yet: live rows now reference `brought`.
        fs::rename(dir.path("restore/catmail.db"), dir.path("catmail.db")).unwrap();

        // Staging an invalid backup over it must not delete `account:brought`.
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

    /// Same check as `a_swap_cut_short_while_tidying_up_keeps_the_passwords_it_brought`,
    /// when a half-swapped restore is replaced and cleanup fails partway.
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

        // Even if `ready` was also removed, the next open must keep `account:brought`.
        fs::remove_file(dir.path("restore/ready")).ok();
        assert!(!swap_in(&dir.config, &dir.secrets).unwrap());
        assert!(dir.secrets.get("account:brought").unwrap().is_some());
    }
}
