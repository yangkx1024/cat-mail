use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{PoisonError, RwLock};
use std::time::{Duration, SystemTime};

use catmail_types::{BlobHash, GcReport};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use crate::private;

/// Content-addressed file storage for raw messages and attachments.
///
/// A blob with hash `abcdef…` lives at `<root>/ab/cdef…`. Writes go to `<root>/tmp` first
/// and are renamed into place, never over an existing file, so readers never observe a
/// partial blob. Identical content is stored once.
///
/// # GC contract
///
/// There is a window between `put` returning and the database row that references the
/// hash being committed, and `put` may hand out a hash that already existed. A collector
/// must therefore only delete a blob that is both unreferenced *and* has an mtime older
/// than a grace period well above any write transaction's duration, re-checking the
/// mtime immediately before deleting. `put` refreshes the mtime of an existing blob to
/// restart that grace period. [`collect_garbage`](Self::collect_garbage) does all that.
pub struct BlobStore {
    root: PathBuf,
    /// Held shared while `put` creates or refreshes a blob, and exclusive while GC re-checks
    /// a blob's age and deletes it. Prevents `put` from returning a hash right before GC
    /// deletes the file.
    gc: RwLock<()>,
    /// Number of active [`pinned`](Self::pinned) scopes; while non-zero, GC deletes no blobs.
    pins: AtomicUsize,
}

impl BlobStore {
    /// Opens or creates the blob store at `root`. Ensures `root`, its subdirectories, and
    /// temp files are readable only by the current user.
    pub fn open(root: impl Into<PathBuf>) -> io::Result<Self> {
        let root = root.into();
        if let Some(parent) = root.parent() {
            fs::create_dir_all(parent)?;
        }
        for dir in [root.clone(), root.join("tmp")] {
            private::create_private_dir(&dir)?;
            private::make_private(&dir)?;
        }
        Ok(Self {
            root,
            gc: RwLock::new(()),
            pins: AtomicUsize::new(0),
        })
    }

    pub fn put(&self, reader: impl Read) -> io::Result<BlobHash> {
        self.store(reader, true)
    }

    /// Stores a blob like [`put`](Self::put) without calling `sync_all`. A power cut may
    /// leave the file empty or truncated; use only for disposable stores, never for blobs
    /// referenced by database rows.
    pub fn put_unsynced(&self, reader: impl Read) -> io::Result<BlobHash> {
        self.store(reader, false)
    }

    /// Syncs directory entries for stored blobs on Unix. `put` syncs file contents, not the
    /// parent directory rename, so call this before writing state that assumes the blobs are
    /// durable. Non-Unix filesystems maintain their own directory ordering.
    pub fn sync_dirs(&self) -> io::Result<()> {
        #[cfg(unix)]
        {
            for entry in fs::read_dir(&self.root)? {
                let entry = entry?;
                if entry.file_type()?.is_dir() {
                    File::open(entry.path())?.sync_all()?;
                }
            }
            // Sync root last because the prefix subdirectories are entries inside it.
            File::open(&self.root)?.sync_all()?;
        }
        Ok(())
    }

    fn store(&self, mut reader: impl Read, durable: bool) -> io::Result<BlobHash> {
        let mut tmp = NamedTempFile::new_in(self.root.join("tmp"))?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            hasher.update(&buf[..n]);
            tmp.write_all(&buf[..n])?;
        }
        let hash = BlobHash::parse(&hex::encode(hasher.finalize()))
            .expect("hex-encoded SHA-256 is a valid BlobHash");

        let dest = self.path(&hash);
        let _gc = self.gc.read().unwrap_or_else(PoisonError::into_inner);
        // Blob already exists: refresh its mtime to restart the GC grace period (drop removes
        // the temp file). If it disappeared in the meantime, fall through and write it.
        match touch(&dest) {
            Ok(()) => return Ok(hash),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        if durable {
            tmp.as_file().sync_all()?;
        }
        private::create_private_dir(dest.parent().expect("blob path has a parent"))?;
        // Never overwrite an existing blob: another thread may be storing the same content
        // concurrently, and Windows rejects replacing an open or concurrently replaced file.
        match tmp.persist_noclobber(&dest) {
            Ok(_) => Ok(hash),
            // Another thread stored the same content first; touch its mtime and drop our temp file.
            Err(_) if dest.is_file() => {
                touch(&dest)?;
                Ok(hash)
            }
            Err(e) => Err(e.error),
        }
    }

    /// Stores an in-memory byte slice like [`put`](Self::put). If the content already exists
    /// (for example, a re-parsed attachment), refreshes its mtime without writing a temp file.
    pub fn put_bytes(&self, bytes: &[u8]) -> io::Result<BlobHash> {
        let hash = BlobHash::parse(&hex::encode(Sha256::digest(bytes)))
            .expect("hex-encoded SHA-256 is a valid BlobHash");
        match self.refresh(&hash)? {
            Some(_) => Ok(hash),
            None => self.put(bytes),
        }
    }

    /// Restarts the GC grace period for an existing blob without re-reading its content.
    /// Returns the blob's size in bytes, or `None` if it is missing.
    pub fn refresh(&self, hash: &BlobHash) -> io::Result<Option<u64>> {
        let path = self.path(hash);
        let _gc = self.gc.read().unwrap_or_else(PoisonError::into_inner);
        match touch(&path) {
            Ok(()) => Ok(Some(fs::metadata(&path)?.len())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Runs `f` while preventing garbage collection from deleting any blobs, without holding
    /// the lock during `f` so concurrent `put` and `refresh` calls do not block (for example,
    /// during a multi-minute backup of a database snapshot).
    pub fn pinned<T>(&self, f: impl FnOnce() -> T) -> T {
        struct Pin<'a>(&'a AtomicUsize);
        impl Drop for Pin<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }
        let _pin = {
            // Sync with active deletions: any blob currently being deleted was checked before the pin.
            let _gc = self.gc.read().unwrap_or_else(PoisonError::into_inner);
            self.pins.fetch_add(1, Ordering::SeqCst);
            Pin(&self.pins)
        };
        f()
    }

    pub fn path(&self, hash: &BlobHash) -> PathBuf {
        let (prefix, rest) = hash.as_str().split_at(2);
        self.root.join(prefix).join(rest)
    }

    #[cfg(test)]
    fn contains(&self, hash: &BlobHash) -> bool {
        self.path(hash).is_file()
    }

    /// Reads the full blob content, returning `NotFound` if the blob is missing.
    pub fn read(&self, hash: &BlobHash) -> io::Result<Vec<u8>> {
        fs::read(self.path(hash))
    }

    /// Deletes a blob and returns whether it existed. Private so only GC (which holds the
    /// lock and enforces the grace period) can remove blobs.
    fn remove(&self, hash: &BlobHash) -> io::Result<bool> {
        remove_if_exists(&self.path(hash))
    }

    /// Deletes unreferenced blobs and orphaned temp files older than `grace`.
    ///
    /// Callers must query `referenced` from the database before calling this function: any
    /// blob referenced by a row committed afterward was `put` within the grace period (which
    /// must exceed the longest write transaction) and will be spared.
    ///
    /// Skips deletion while any [`pinned`](Self::pinned) scope is active.
    pub fn collect_garbage(
        &self,
        referenced: &HashSet<BlobHash>,
        grace: Duration,
    ) -> io::Result<GcReport> {
        let mut report = GcReport::default();
        // Skip scanning when a pin blocks all deletions.
        if self.pins.load(Ordering::SeqCst) > 0 {
            return Ok(report);
        }
        for hash in self.gc_candidates(referenced, grace)? {
            if let Some(len) = self.remove_if_older(&hash, grace)? {
                report.removed += 1;
                report.bytes += len;
            }
        }
        for file in fs::read_dir(self.root.join("tmp"))? {
            let path = file?.path();
            if let Some(len) = removable(&path, grace)?
                && remove_if_exists(&path)?
            {
                report.bytes += len;
            }
        }
        Ok(report)
    }

    /// Returns unreferenced blobs whose mtime was older than `grace` when scanned.
    fn gc_candidates(
        &self,
        referenced: &HashSet<BlobHash>,
        grace: Duration,
    ) -> io::Result<Vec<BlobHash>> {
        let mut candidates = Vec::new();
        for dir in fs::read_dir(&self.root)? {
            let dir = dir?;
            let Some(prefix) = dir.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if prefix.len() != 2 || !dir.file_type()?.is_dir() {
                continue; // Skip `tmp` and non-store entries.
            }
            for file in fs::read_dir(dir.path())? {
                let file = file?;
                let name = file.file_name();
                let Some(hash) = name
                    .to_str()
                    .and_then(|rest| BlobHash::parse(&format!("{prefix}{rest}")))
                else {
                    continue;
                };
                if !referenced.contains(&hash) && removable(&file.path(), grace)?.is_some() {
                    candidates.push(hash);
                }
            }
        }
        Ok(candidates)
    }

    /// Deletes `hash` if its mtime is still older than `grace` (a concurrent `put` may have
    /// refreshed it since scanning). Returns the deleted size in bytes.
    fn remove_if_older(&self, hash: &BlobHash, grace: Duration) -> io::Result<Option<u64>> {
        let _gc = self.gc.write().unwrap_or_else(PoisonError::into_inner);
        if self.pins.load(Ordering::SeqCst) > 0 {
            return Ok(None);
        }
        let Some(len) = removable(&self.path(hash), grace)? else {
            return Ok(None);
        };
        Ok(self.remove(hash)?.then_some(len))
    }
}

/// Returns the file's size if its mtime is older than `grace`. Missing files or files with
/// future mtimes return `None`.
fn removable(path: &Path, grace: Duration) -> io::Result<Option<u64>> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let age = SystemTime::now()
        .duration_since(meta.modified()?)
        .unwrap_or_default();
    Ok((meta.is_file() && age > grace).then_some(meta.len()))
}

/// Removes the file at `path`, returning whether there was one: a file that is already
/// gone is no error.
pub fn remove_if_exists(path: &Path) -> io::Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn touch(path: &Path) -> io::Result<()> {
    File::options()
        .write(true)
        .open(path)?
        .set_modified(SystemTime::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn blobs_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("blobs");
        // Simulate an older version that left permissions unrestricted.
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        let blobs = BlobStore::open(&root).unwrap();
        let blob = blobs.path(&blobs.put_bytes(b"hello").unwrap());
        let prefix = blob.parent().unwrap();
        for (path, expected) in [
            (&*root, 0o700),
            (&root.join("tmp"), 0o700),
            (prefix, 0o700),
            (&blob, 0o600),
        ] {
            let mode = fs::metadata(path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, expected, "{}: {mode:o}", path.display());
        }
    }

    #[test]
    fn concurrent_puts_of_the_same_content_all_succeed() {
        // Concurrent downloads of the same message write identical blobs simultaneously;
        // replacing a file while another thread replaces it fails on Windows (OS error 5).
        let dir = tempfile::tempdir().unwrap();
        let store = BlobStore::open(dir.path()).unwrap();
        for round in 0..50u32 {
            let content = round.to_le_bytes();
            let start = std::sync::Barrier::new(8);
            let hashes: Vec<BlobHash> = std::thread::scope(|s| {
                let puts: Vec<_> = (0..8)
                    .map(|_| {
                        s.spawn(|| {
                            start.wait();
                            store.put_bytes(&content)
                        })
                    })
                    .collect();
                puts.into_iter()
                    .map(|p| p.join().unwrap().unwrap())
                    .collect()
            });
            assert!(hashes.windows(2).all(|w| w[0] == w[1]));
            assert_eq!(fs::read(store.path(&hashes[0])).unwrap(), content);
        }
    }

    #[test]
    fn put_read_remove() {
        let dir = tempfile::tempdir().unwrap();
        let blobs = BlobStore::open(dir.path()).unwrap();

        let hash = blobs.put_bytes(b"hello").unwrap();
        // sha256("hello")
        assert_eq!(
            hash.as_str(),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        assert_eq!(
            blobs.path(&hash),
            dir.path().join("2c").join(&hash.as_str()[2..])
        );

        assert_eq!(blobs.read(&hash).unwrap(), b"hello");

        // Same content dedupes to the same blob and leaves no temp files behind.
        assert_eq!(blobs.put(&b"hello"[..]).unwrap(), hash);
        assert_eq!(fs::read_dir(dir.path().join("tmp")).unwrap().count(), 0);

        assert!(blobs.remove(&hash).unwrap());
        assert!(!blobs.contains(&hash));
        assert!(!blobs.remove(&hash).unwrap());
    }

    #[test]
    fn removing_a_file_that_is_not_there_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        assert!(!remove_if_exists(&path).unwrap());
        fs::write(&path, b"").unwrap();
        assert!(remove_if_exists(&path).unwrap());
        assert!(!path.exists());
        // Removing a directory as a file still fails.
        assert!(remove_if_exists(dir.path()).is_err());
    }

    #[test]
    fn an_unsynced_put_stores_what_a_put_does() {
        let dir = tempfile::tempdir().unwrap();
        let blobs = BlobStore::open(dir.path()).unwrap();

        let hash = blobs.put_unsynced(&b"hello"[..]).unwrap();
        assert_eq!(blobs.read(&hash).unwrap(), b"hello");
        assert_eq!(blobs.put_bytes(b"hello").unwrap(), hash);
        assert_eq!(fs::read_dir(dir.path().join("tmp")).unwrap().count(), 0);

        // Verify that `sync_dirs` succeeds on both populated and empty stores.
        blobs.sync_dirs().unwrap();
        BlobStore::open(dir.path().join("empty"))
            .unwrap()
            .sync_dirs()
            .unwrap();
    }

    #[test]
    fn putting_existing_content_refreshes_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let blobs = BlobStore::open(dir.path()).unwrap();
        let hash = blobs.put_bytes(b"hello").unwrap();

        // From memory, which looks for the blob first, and from a reader, which finds it
        // there once the content is hashed.
        let puts: [fn(&BlobStore) -> io::Result<BlobHash>; 2] =
            [|b| b.put_bytes(b"hello"), |b| b.put(&b"hello"[..])];
        for put in puts {
            let old = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
            File::options()
                .write(true)
                .open(blobs.path(&hash))
                .unwrap()
                .set_modified(old)
                .unwrap();

            assert_eq!(put(&blobs).unwrap(), hash);
            let mtime = fs::metadata(blobs.path(&hash)).unwrap().modified().unwrap();
            assert!(mtime > old + std::time::Duration::from_secs(86_400));
            assert_eq!(fs::read(blobs.path(&hash)).unwrap(), b"hello");
        }
    }

    #[test]
    fn refreshing_restarts_the_grace_period() {
        let dir = tempfile::tempdir().unwrap();
        let blobs = BlobStore::open(dir.path()).unwrap();
        let hash = blobs.put_bytes(b"hello").unwrap();
        let old = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        File::options()
            .write(true)
            .open(blobs.path(&hash))
            .unwrap()
            .set_modified(old)
            .unwrap();

        assert_eq!(blobs.refresh(&hash).unwrap(), Some(5));
        let mtime = fs::metadata(blobs.path(&hash)).unwrap().modified().unwrap();
        assert!(mtime > old + std::time::Duration::from_secs(86_400));

        blobs.remove(&hash).unwrap();
        assert_eq!(blobs.refresh(&hash).unwrap(), None);
    }

    #[test]
    fn large_blob_streams_across_buffer_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let blobs = BlobStore::open(dir.path()).unwrap();
        let data: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();

        let hash = blobs.put(&data[..]).unwrap();
        assert_eq!(hash.as_str(), hex::encode(Sha256::digest(&data)));
        assert_eq!(fs::read(blobs.path(&hash)).unwrap(), data);
    }

    fn set_mtime(path: &Path, secs_ago: u64) {
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(secs_ago))
            .unwrap();
    }

    #[test]
    fn gc_removes_only_old_unreferenced_blobs() {
        let dir = tempfile::tempdir().unwrap();
        let blobs = BlobStore::open(dir.path()).unwrap();
        let grace = Duration::from_secs(3600);
        let kept_ref = blobs.put_bytes(b"referenced").unwrap();
        let old = blobs.put_bytes(b"old and unreferenced").unwrap();
        let young = blobs.put_bytes(b"young").unwrap();
        for hash in [&kept_ref, &old] {
            set_mtime(&blobs.path(hash), 7200);
        }
        let stale_tmp = dir.path().join("tmp").join("partial");
        fs::write(&stale_tmp, b"half a blob").unwrap();
        set_mtime(&stale_tmp, 7200);
        fs::write(dir.path().join("stray.txt"), b"not ours").unwrap();

        let referenced = HashSet::from([kept_ref.clone()]);
        let report = blobs.collect_garbage(&referenced, grace).unwrap();
        assert_eq!(report.removed, 1);
        assert_eq!(
            report.bytes,
            (b"old and unreferenced".len() + b"half a blob".len()) as u64
        );
        assert!(blobs.contains(&kept_ref));
        assert!(!blobs.contains(&old));
        assert!(blobs.contains(&young));
        assert!(!stale_tmp.exists());
        assert!(dir.path().join("stray.txt").exists());

        // Re-putting the same content restores the blob.
        assert_eq!(blobs.put_bytes(b"old and unreferenced").unwrap(), old);
        assert!(blobs.contains(&old));
        assert_eq!(
            blobs.collect_garbage(&referenced, grace).unwrap(),
            GcReport::default()
        );
    }

    #[test]
    fn gc_spares_a_blob_put_again_after_the_first_look() {
        let dir = tempfile::tempdir().unwrap();
        let blobs = BlobStore::open(dir.path()).unwrap();
        let grace = Duration::from_secs(3600);
        let hash = blobs.put_bytes(b"x").unwrap();
        set_mtime(&blobs.path(&hash), 7200);
        let candidates = blobs.gc_candidates(&HashSet::new(), grace).unwrap();
        assert_eq!(candidates, std::slice::from_ref(&hash));

        // Simulate a new row referencing this blob before GC runs.
        blobs.put_bytes(b"x").unwrap();
        assert_eq!(blobs.remove_if_older(&hash, grace).unwrap(), None);
        assert!(blobs.contains(&hash));
    }

    #[test]
    fn gc_deletes_nothing_while_a_snapshots_blobs_are_copied_out() {
        let dir = tempfile::tempdir().unwrap();
        let blobs = BlobStore::open(dir.path()).unwrap();
        let grace = Duration::from_secs(3600);
        // Create a blob referenced by a snapshot, then delete its row so `referenced` omits it.
        let hash = blobs.put_bytes(b"in the snapshot").unwrap();
        set_mtime(&blobs.path(&hash), 7200);

        let report = blobs.pinned(|| {
            // GC deletes nothing while pinned, without blocking concurrent puts.
            let report = blobs.collect_garbage(&HashSet::new(), grace).unwrap();
            blobs.put_bytes(b"fetched meanwhile").unwrap();
            report
        });
        assert_eq!(report, GcReport::default());
        assert!(blobs.contains(&hash));

        // Once unpinned, the next GC run removes the blob.
        let report = blobs.collect_garbage(&HashSet::new(), grace).unwrap();
        assert_eq!(report.removed, 1);
        assert!(!blobs.contains(&hash));
    }
}
