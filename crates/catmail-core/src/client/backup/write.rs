//! Making a backup: a snapshot of the database, the blobs it refers to and the config
//! directory's files, into one file; with a passphrase the passwords too, and all of it
//! sealed. The snapshot is of what no server has, or of everything: the mail kept here
//! goes along then, and the file is as large as the data directory.

use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use catmail_types::{BackupAccount, BackupManifest, BackupScope, BlobHash};
use flate2::Compression;
use flate2::write::GzEncoder;
use secrecy::zeroize::Zeroizing;
use secrecy::{ExposeSecret, SecretString};
use tempfile::NamedTempFile;

use super::{
    BLOBS, BackupOptions, CONFIG, CONFIG_FILES, DATABASE, FORMAT, Job, MANIFEST, SECRETS, THEMES,
    age, carries_config, sync_dir,
};
use crate::engine::storage::Storage;
use crate::task::now;
use crate::{Error, Result};

/// Writes a backup to the new file `dest`: of what no server has, or with the mail kept
/// here as `options` say. Blocks. Stopped (`job`) it fails with [`Error::Cancelled`],
/// and no file is left.
///
/// The snapshot is made in the data directory, not beside `dest`, which may be a folder a
/// sync service watches: SQLite shouldn't write there.
pub(crate) fn back_up(
    storage: &Storage,
    dest: &Path,
    options: &BackupOptions,
    job: &Job,
) -> Result<BackupManifest> {
    job.outcome(write(storage, dest, options, job))
}

fn write(
    storage: &Storage,
    dest: &Path,
    options: &BackupOptions,
    job: &Job,
) -> Result<BackupManifest> {
    job.check()?;
    // One anyone knows is none: the passwords would be in a file anyone opens.
    let empty = |passphrase: &SecretString| passphrase.expose_secret().is_empty();
    if options.passphrase.as_ref().is_some_and(empty) {
        return Err(Error::InvalidInput(
            "the passphrase must not be empty".into(),
        ));
    }
    if !options.replace && dest.symlink_metadata().is_ok() {
        return Err(Error::AlreadyExists(dest.display().to_string()));
    }
    let config = match &options.config_dir {
        Some(dir) => config_files(dir)?,
        None => Vec::new(),
    };
    let work = storage.config().backup_work_dir();
    catmail_store::create_private_dir(&work)?;
    let work = tempfile::tempdir_in(&work)?;
    let snapshot = work.path().join(DATABASE);

    // No blob goes while the snapshot's are copied: a collection after the snapshot was
    // made knows nothing of what it refers to.
    storage.pinned(|| {
        let stop = {
            let job = job.clone();
            move || job.is_cancelled()
        };
        let (accounts, mut counts, referenced, password_keys) =
            storage.snapshot(options.scope, &snapshot, stop, |db| {
                Ok((
                    db.accounts().list()?,
                    db.backup_counts()?,
                    db.blob_references()?,
                    db.password_keys()?,
                ))
            })?;
        job.check()?;
        let passphrase = options.passphrase.as_ref();
        // Only into a file that is sealed.
        let passwords = match passphrase {
            Some(_) => Some(passwords(storage, password_keys)?),
            None => None,
        };
        let mut blobs: Vec<(BlobHash, PathBuf, u64)> = Vec::new();
        for hash in referenced {
            // Of a large mailbox there are many, on a disk that may be slow to say.
            job.check()?;
            let path = storage.blob_path(&hash);
            match fs::metadata(&path) {
                Ok(file) => blobs.push((hash, path, file.len())),
                // Lost before now; restoring can't bring it back either.
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    tracing::warn!(blob = %hash, "a file the backup should hold is missing");
                }
                Err(e) => return Err(e.into()),
            }
        }
        blobs.sort_by(|(a, ..), (b, ..)| a.as_str().cmp(b.as_str()));
        counts.blobs = blobs.len() as u64;
        let manifest = BackupManifest {
            format: FORMAT,
            created_at: now(),
            catmail: env!("CARGO_PKG_VERSION").to_owned(),
            commit: crate::commit().map(str::to_owned),
            schema: catmail_store::SCHEMA_VERSION,
            scope: options.scope,
            // Whether any is in it, not whether they were asked for.
            passwords: passwords.as_ref().is_some_and(|(_, any)| *any),
            accounts: accounts
                .iter()
                .map(|account| BackupAccount {
                    email: account.email.clone(),
                    auth: account.auth.as_str().to_owned(),
                })
                .collect(),
            counts,
        };

        let database = fs::metadata(&snapshot)?.len();
        // What is read from here on, which is nearly all of the time it takes.
        job.begin(database + blobs.iter().map(|(.., len)| len).sum::<u64>());
        write_file(dest, options.replace, work.path(), job, |out| {
            let out = match passphrase {
                Some(passphrase) => Sink::Sealed(Box::new(age::Writer::new(out, passphrase)?)),
                None => Sink::Plain(out),
            };
            // The mail is mostly what doesn't get smaller (pictures, files), and there is
            // a lot of it: the time goes into trying.
            let level = match options.scope {
                BackupScope::Settings => Compression::default(),
                BackupScope::Full => Compression::fast(),
            };
            let mut tar = tar::Builder::new(GzEncoder::new(out, level));
            let entry = Entries {
                mtime: manifest.created_at.max(0) as u64,
            };
            let json = serde_json::to_vec_pretty(&manifest).map_err(io::Error::other)?;
            entry.bytes(&mut tar, MANIFEST, &json)?;
            if let Some((passwords, _)) = &passwords {
                entry.bytes(&mut tar, SECRETS, passwords)?;
            }
            for (name, contents) in &config {
                entry.bytes(&mut tar, &format!("{CONFIG}{name}"), contents)?;
            }
            let file = job.reading(File::open(&snapshot)?.take(database));
            entry.stream(&mut tar, DATABASE, file, database)?;
            for (hash, path, len) in &blobs {
                let name = format!("{BLOBS}{hash}");
                let file = job.reading(File::open(path)?.take(*len));
                entry.stream(&mut tar, &name, file, *len)?;
            }
            tar.into_inner()?.finish()?.finish()?;
            Ok(())
        })?;
        tracing::info!(
            scope = ?manifest.scope,
            accounts = manifest.accounts.len(),
            messages = manifest.counts.messages,
            blobs = manifest.counts.blobs,
            passwords = manifest.passwords,
            "backed up"
        );
        Ok(manifest)
    })
}

/// The passwords in the keyring entries `keys`, as `secrets.json`: a map from an entry's
/// name to what it holds. An entry that isn't there is left out: its account says so
/// already, and after a restore as well. With it, whether there is any.
fn passwords(storage: &Storage, keys: Vec<String>) -> Result<(Zeroizing<Vec<u8>>, bool)> {
    let mut kept: Vec<(String, SecretString)> = Vec::new();
    for key in keys {
        match storage.secret(&key)? {
            Some(password) => kept.push((key, password)),
            None => tracing::warn!("a password the backup should hold isn't in the keyring"),
        }
    }
    let map: std::collections::BTreeMap<&str, &str> = kept
        .iter()
        .map(|(key, password)| (key.as_str(), password.expose_secret()))
        .collect();
    let json = serde_json::to_vec(&map).map_err(io::Error::other)?;
    Ok((Zeroizing::new(json), !kept.is_empty()))
}

/// Where the compressed file goes: as it is, or through the passphrase's seal.
enum Sink<W: Write> {
    Plain(W),
    Sealed(Box<age::Writer<W>>),
}

impl<W: Write> Sink<W> {
    fn finish(self) -> io::Result<()> {
        match self {
            Self::Plain(_) => Ok(()),
            Self::Sealed(sealed) => sealed.finish().map(drop),
        }
    }
}

impl<W: Write> Write for Sink<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(out) => out.write(data),
            Self::Sealed(out) => out.write(data),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(out) => out.flush(),
            Self::Sealed(out) => out.flush(),
        }
    }
}

/// Entries all alike: the user's own, made when the backup was.
struct Entries {
    mtime: u64,
}

impl Entries {
    fn bytes<W: Write>(
        &self,
        tar: &mut tar::Builder<W>,
        name: &str,
        data: &[u8],
    ) -> io::Result<()> {
        self.stream(tar, name, data, data.len() as u64)
    }

    fn stream<W: Write>(
        &self,
        tar: &mut tar::Builder<W>,
        name: &str,
        data: impl Read,
        len: u64,
    ) -> io::Result<()> {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(len);
        header.set_mode(0o600);
        header.set_mtime(self.mtime);
        tar.append_data(&mut header, name, data)
    }
}

/// The config directory's files a backup carries, by their names in it. One that isn't
/// there isn't carried: a setting never changed, no theme imported.
fn config_files(dir: &Path) -> Result<Vec<(String, Vec<u8>)>> {
    let mut files = Vec::new();
    let mut carry = |name: String| -> Result<()> {
        let path = name
            .split('/')
            .fold(dir.to_path_buf(), |path, part| path.join(part));
        match fs::read(&path) {
            Ok(contents) => files.push((name, contents)),
            // Not a file either: a directory of that name.
            Err(e) if e.kind() == io::ErrorKind::NotFound || path.is_dir() => {}
            Err(e) => return Err(e.into()),
        }
        Ok(())
    };
    for name in CONFIG_FILES {
        carry(name.to_owned())?;
    }
    let themes = match fs::read_dir(dir.join(THEMES.trim_end_matches('/'))) {
        Ok(themes) => themes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(files),
        Err(e) => return Err(e.into()),
    };
    let mut names = Vec::new();
    for theme in themes {
        let Ok(name) = theme?.file_name().into_string() else {
            continue;
        };
        let name = format!("{THEMES}{name}");
        if carries_config(&name) {
            names.push(name);
        }
    }
    // As the directory lists them differs from one file system to the next.
    names.sort();
    for name in names {
        carry(name)?;
    }
    Ok(files)
}

/// Writes the file with `write`, whole or not at all: to a temporary file beside it,
/// synced and renamed into place, readable by the user alone. Without `replace` never
/// over a file that is there.
///
/// `job` is asked once more when all of it is written and synced, which takes a while of
/// a large one: stopped by then, the file doesn't take its name.
///
/// Where the app may not make a file beside it, a file the user picked is written in
/// place: in a Flatpak the save dialog hands out that one file, in a directory the app
/// can't otherwise write to. The backup is made whole in `spare` first and copied over
/// it then, so that one failing or stopped leaves the file that is there as it was; only
/// the copy failing doesn't. Only then: any other failure to make the temporary file (a
/// full disk) fails the backup.
fn write_file(
    dest: &Path,
    replace: bool,
    spare: &Path,
    job: &Job,
    write: impl FnOnce(&mut BufWriter<&mut File>) -> io::Result<()>,
) -> Result<()> {
    let dir = dest
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = match NamedTempFile::with_prefix_in(".catmail-backup-", dir) {
        Ok(tmp) => tmp,
        Err(e) if replace && e.kind() == io::ErrorKind::PermissionDenied => {
            tracing::info!(error = %e, "no file can be made beside the backup; writing it in place");
            let mut whole = tempfile::tempfile_in(spare)?;
            finish(&mut whole, write)?;
            // The last chance: the copy empties the file that is there, and one that
            // fails must be told of, stopped meanwhile or not.
            job.settle()?;
            return Ok(copy_over(&mut whole, dest)?);
        }
        Err(e) => return Err(e.into()),
    };
    finish(tmp.as_file_mut(), write)?;
    // The last chance: the file takes its name next.
    job.settle()?;
    if replace {
        tmp.persist(dest).map_err(|e| e.error)?;
    } else {
        tmp.persist_noclobber(dest)
            .map_err(|e| match e.error.kind() {
                io::ErrorKind::AlreadyExists => Error::AlreadyExists(dest.display().to_string()),
                _ => e.error.into(),
            })?;
    }
    // The file is there; only a power cut right now could still take the name away.
    if let Err(e) = sync_dir(dir) {
        tracing::warn!(error = %e, "couldn't sync the backup's directory");
    }
    Ok(())
}

/// Puts all of `whole` in the file `dest`, in place of what it holds.
fn copy_over(whole: &mut File, dest: &Path) -> io::Result<()> {
    whole.seek(SeekFrom::Start(0))?;
    let mut file = File::options()
        .write(true)
        .create(true)
        .truncate(true)
        .open(dest)?;
    let copied = io::copy(whole, &mut file).and_then(|_| file.sync_all());
    if copied.is_err() {
        // Emptied before the first byte went in: half a backup is none, and would be
        // taken for one.
        drop(file);
        if let Err(e) = fs::remove_file(dest) {
            tracing::warn!(error = %e, "couldn't delete the backup that wasn't finished");
        }
    }
    copied
}

fn finish(
    file: &mut File,
    write: impl FnOnce(&mut BufWriter<&mut File>) -> io::Result<()>,
) -> io::Result<()> {
    let mut out = BufWriter::new(&mut *file);
    write(&mut out)?;
    out.flush()?;
    drop(out);
    file.sync_all()
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs::Permissions;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn a_file_the_user_picked_is_written_in_place_where_none_can_be_made_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("mail.catmailbackup");
        fs::write(&dest, "an older one").unwrap();
        // As the one file a save dialog hands out in a Flatpak: the directory takes no
        // other.
        let spare = tempfile::tempdir().unwrap();
        let in_place = |job: &Job| {
            fs::set_permissions(dir.path(), Permissions::from_mode(0o500)).unwrap();
            let write = |out: &mut BufWriter<&mut File>| out.write_all(b"the backup");
            let written = write_file(&dest, true, spare.path(), job, write);
            fs::set_permissions(dir.path(), Permissions::from_mode(0o700)).unwrap();
            written
        };
        // Stopped, the one that is there stays as it was.
        let stopped = Job::new();
        stopped.cancel();
        assert!(in_place(&stopped).is_err());
        assert_eq!(fs::read(&dest).unwrap(), b"an older one");

        in_place(&Job::new()).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"the backup");
        let left: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(left.len(), 1, "nothing beside it");
        assert_eq!(fs::read_dir(spare.path()).unwrap().count(), 0);

        // Not without the user having picked it.
        let other = dir.path().join("other.catmailbackup");
        fs::set_permissions(dir.path(), Permissions::from_mode(0o500)).unwrap();
        let write = |out: &mut BufWriter<&mut File>| out.write_all(b"the backup");
        let written = write_file(&other, false, spare.path(), &Job::new(), write);
        fs::set_permissions(dir.path(), Permissions::from_mode(0o700)).unwrap();
        // Whoever may write anywhere (root) makes the file the usual way.
        if let Err(e) = written {
            assert!(matches!(e, Error::Io(_)), "{e:?}");
            assert!(!other.exists());
        }
    }

    #[test]
    fn a_backup_stopped_while_it_is_synced_does_not_take_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("mail.catmailbackup");
        fs::write(&dest, "an older one").unwrap();
        let job = Job::new();
        // As late as it can be told from in here: all of it is written.
        let written = write_file(&dest, true, dir.path(), &job, |out| {
            out.write_all(b"the backup")?;
            job.cancel();
            Ok(())
        });
        assert!(written.is_err());
        assert_eq!(fs::read(&dest).unwrap(), b"an older one");
        let left: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(left.len(), 1, "nothing beside it");
    }
}
