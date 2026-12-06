//! Making a backup: a snapshot of the database, the blobs it refers to and the config
//! directory's files, into one file.

use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use catmail_types::{BackupAccount, BackupManifest, BackupScope, BlobHash};
use flate2::Compression;
use flate2::write::GzEncoder;
use tempfile::NamedTempFile;

use super::{
    BLOBS, BackupOptions, CONFIG, CONFIG_FILES, DATABASE, FORMAT, MANIFEST, THEMES, carries_config,
    sync_dir,
};
use crate::engine::storage::Storage;
use crate::task::now;
use crate::{Error, Result};

/// Writes a backup of what no server has to the new file `dest`. Blocks.
///
/// The snapshot is made in the data directory, not beside `dest`, which may be a folder a
/// sync service watches: SQLite shouldn't write there.
pub(crate) fn back_up(
    storage: &Storage,
    dest: &Path,
    options: &BackupOptions,
) -> Result<BackupManifest> {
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
        let (accounts, mut counts, referenced) = storage.snapshot_settings(&snapshot, |db| {
            Ok((
                db.accounts().list()?,
                db.backup_counts()?,
                db.blob_references()?,
            ))
        })?;
        let mut blobs: Vec<(BlobHash, PathBuf, u64)> = Vec::new();
        for hash in referenced {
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
            scope: BackupScope::Settings,
            passwords: false,
            accounts: accounts
                .iter()
                .map(|account| BackupAccount {
                    email: account.email.clone(),
                    auth: account.auth.as_str().to_owned(),
                })
                .collect(),
            counts,
        };

        write_file(dest, options.replace, |out| {
            let mut tar = tar::Builder::new(GzEncoder::new(out, Compression::default()));
            let entry = Entries {
                mtime: manifest.created_at.max(0) as u64,
            };
            let json = serde_json::to_vec_pretty(&manifest).map_err(io::Error::other)?;
            entry.bytes(&mut tar, MANIFEST, &json)?;
            for (name, contents) in &config {
                entry.bytes(&mut tar, &format!("{CONFIG}{name}"), contents)?;
            }
            entry.file(&mut tar, DATABASE, &snapshot)?;
            for (hash, path, len) in &blobs {
                let name = format!("{BLOBS}{hash}");
                entry.stream(&mut tar, &name, File::open(path)?.take(*len), *len)?;
            }
            tar.into_inner()?.finish()?;
            Ok(())
        })?;
        tracing::info!(
            accounts = manifest.accounts.len(),
            blobs = manifest.counts.blobs,
            "backed up"
        );
        Ok(manifest)
    })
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

    fn file<W: Write>(&self, tar: &mut tar::Builder<W>, name: &str, path: &Path) -> io::Result<()> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        self.stream(tar, name, file.take(len), len)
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
/// Where the app may not make a file beside it, a file the user picked is written in
/// place: in a Flatpak the save dialog hands out that one file, in a directory the app
/// can't otherwise write to. Only then: any other failure to make the temporary file (a
/// full disk) fails the backup, with the file that is there left whole, which writing in
/// place would have emptied first.
fn write_file(
    dest: &Path,
    replace: bool,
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
            let mut file = File::options()
                .write(true)
                .create(true)
                .truncate(true)
                .open(dest)?;
            finish(&mut file, write)?;
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    };
    finish(tmp.as_file_mut(), write)?;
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
        fs::set_permissions(dir.path(), Permissions::from_mode(0o500)).unwrap();
        let written = write_file(&dest, true, |out| out.write_all(b"the backup"));
        fs::set_permissions(dir.path(), Permissions::from_mode(0o700)).unwrap();
        written.unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"the backup");
        let left: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(left.len(), 1, "nothing beside it");

        // Not without the user having picked it.
        let other = dir.path().join("other.catmailbackup");
        fs::set_permissions(dir.path(), Permissions::from_mode(0o500)).unwrap();
        let written = write_file(&other, false, |out| out.write_all(b"the backup"));
        fs::set_permissions(dir.path(), Permissions::from_mode(0o700)).unwrap();
        // Whoever may write anywhere (root) makes the file the usual way.
        if let Err(e) = written {
            assert!(matches!(e, Error::Io(_)), "{e:?}");
            assert!(!other.exists());
        }
    }
}
