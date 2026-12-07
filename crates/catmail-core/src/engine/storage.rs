//! Persistent state managed by the engine: the SQLite database, blob store, and remote
//! image cache in the data directory, plus passwords in the OS keyring.
//!
//! External resources (blobs and keyring entries) are written before the database rows
//! that reference them so any reader that sees a row can always find its target. Orphaned
//! entries are cleaned up afterward: keyring entries are deleted right after their row is
//! removed ([`forget_secret`](Storage::forget_secret)), and unreferenced blobs are removed
//! by garbage collection once old enough ([`collect_garbage`](Storage::collect_garbage))
//! so concurrent writes have time to commit their references (see [`BlobStore`]).
//!
//! Blocking tasks clone [`Storage`] instead of holding the full engine. Each handle keeps
//! the data directory locked, and the lock drops only when the last handle does
//! ([`released`](Storage::released)).

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use catmail_proto::http::RemoteImage;
use catmail_store::{BlobStore, Db, Store};
use catmail_types::{BackupScope, BlobHash, GcReport};
use secrecy::SecretString;
use tokio::sync::watch;
use uuid::Uuid;

use crate::engine::image_cache::{ImageCache, MAX_CACHE_BYTES};
use crate::engine::secrets::SecretStore;
use crate::task::{Closing, lock};
use crate::{Config, DataDirLock, Result};

/// Grace period before an unreferenced blob can be deleted. This gives callers plenty of
/// time to commit the database row referencing a newly stored blob.
const BLOB_GRACE: Duration = Duration::from_secs(60 * 60);

/// Shared handle to persistent storage. Its methods perform blocking I/O.
#[derive(Clone)]
pub(crate) struct Storage(Arc<Kept>);

struct Kept {
    store: Store,
    blobs: BlobStore,
    images: ImageCache,
    secrets: Arc<dyn SecretStore>,
    /// Enforces one engine per data directory so sync workers, outbox, and events are never
    /// split across processes. Additional frontends connect over IPC.
    lock: DataDirLock,
    /// Serializes restore staging into the data directory so a newer restore replaces an
    /// earlier one cleanly.
    staging: Mutex<()>,
    /// Never receives a value; closes when the last `Storage` handle drops (see
    /// [`Storage::released`]).
    released: watch::Sender<()>,
}

impl Drop for Kept {
    fn drop(&mut self) {
        // Final log line on a clean exit; its absence indicates a crash or forced kill.
        tracing::info!("engine closed");
    }
}

/// Generates a unique keyring entry name for `kind` (`"account"` or `"identity"`) and
/// `email`. The random suffix isolates multiple data directories sharing one keyring.
pub(crate) fn new_secret_key(kind: &str, email: &str) -> String {
    format!("{kind}:{email}:{}", Uuid::new_v4().simple())
}

impl Storage {
    pub fn new(
        lock: DataDirLock,
        store: Store,
        blobs: BlobStore,
        secrets: Arc<dyn SecretStore>,
    ) -> Self {
        let images = ImageCache::new(lock.config().image_cache_dir());
        Self(Arc::new(Kept {
            store,
            blobs,
            images,
            secrets,
            lock,
            staging: Mutex::new(()),
            released: watch::Sender::new(()),
        }))
    }

    /// Resolves when every `Storage` handle has dropped and released the data directory
    /// lock so another engine can open it.
    pub fn released(&self) -> Closing {
        Closing::new(self.0.released.subscribe())
    }

    /// Returns the configuration for this data directory.
    pub fn config(&self) -> &Config {
        self.0.lock.config()
    }

    /// Acquires the mutex serializing backup restore staging in the data directory.
    pub fn staging(&self) -> MutexGuard<'_, ()> {
        lock(&self.0.staging)
    }

    /// Writes a backup database snapshot for `scope` to `dest` and runs `f` on it.
    /// [`BackupScope::Settings`] copies local-only state ([`Store::snapshot_settings`]),
    /// while [`BackupScope::Full`] copies everything ([`Store::snapshot_full`]) until
    /// complete or cancelled via `stop`.
    pub fn snapshot<T>(
        &self,
        scope: BackupScope,
        dest: &Path,
        stop: impl Fn() -> bool + Send + 'static,
        f: impl FnOnce(&Db<'_>) -> catmail_store::Result<T>,
    ) -> Result<T> {
        let store = &self.0.store;
        Ok(match scope {
            BackupScope::Settings => store.snapshot_settings(dest, f),
            BackupScope::Full => store.snapshot_full(dest, stop, f),
        }?)
    }

    /// Runs `f` while pinning blobs against garbage collection; see [`BlobStore::pinned`].
    pub fn pinned<T>(&self, f: impl FnOnce() -> T) -> T {
        self.0.blobs.pinned(f)
    }

    pub fn read<T>(&self, f: impl FnOnce(&Db<'_>) -> catmail_store::Result<T>) -> Result<T> {
        Ok(self.0.store.read(f)?)
    }

    /// Runs a database write transaction. Callers should emit change events after this
    /// returns.
    pub fn write<T>(&self, f: impl FnOnce(&Db<'_>) -> catmail_store::Result<T>) -> Result<T> {
        Ok(self.0.store.write(f)?)
    }

    /// Runs a durable write transaction guaranteed to survive power loss; see
    /// [`Store::write_durable`].
    pub fn write_durable<T>(
        &self,
        f: impl FnOnce(&Db<'_>) -> catmail_store::Result<T>,
    ) -> Result<T> {
        Ok(self.0.store.write_durable(f)?)
    }

    /// Writes `data` to the blob store. The caller must commit a referencing row promptly
    /// before GC runs; existing blobs have their grace period refreshed.
    pub fn put(&self, data: impl Read) -> Result<BlobHash> {
        Ok(self.0.blobs.put(data)?)
    }

    /// Variant of [`put`](Self::put) for in-memory bytes; skips writing if the content
    /// already exists.
    pub fn put_bytes(&self, data: &[u8]) -> Result<BlobHash> {
        Ok(self.0.blobs.put_bytes(data)?)
    }

    /// Writes `data` to the blob store and records its hash in a write transaction.
    /// Returns `None` if `record` returns `false` (meaning the parent row disappeared),
    /// leaving the unreferenced blob for GC.
    pub fn keep(
        &self,
        data: &[u8],
        record: impl FnOnce(&Db<'_>, &BlobHash) -> catmail_store::Result<bool>,
    ) -> Result<Option<BlobHash>> {
        let hash = self.put_bytes(data)?;
        Ok(self.write(|db| record(db, &hash))?.then_some(hash))
    }

    /// Reads the blob for `hash`, returning `None` if missing from disk.
    pub fn blob(&self, hash: &BlobHash) -> Result<Option<Vec<u8>>> {
        match self.0.blobs.read(hash) {
            Ok(data) => Ok(Some(data)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Refreshes the blob's GC grace period (as [`put`](Self::put) does) and returns its
    /// size, or `None` if missing from disk.
    pub fn refresh(&self, hash: &BlobHash) -> Result<Option<u64>> {
        Ok(self.0.blobs.refresh(hash)?)
    }

    /// Returns the file path for `hash`, which remains immutable while any row references it.
    pub fn blob_path(&self, hash: &BlobHash) -> PathBuf {
        self.0.blobs.path(hash)
    }

    /// Deletes unreferenced blobs older than [`BLOB_GRACE`] and returns free SQLite pages
    /// to the filesystem.
    pub fn collect_garbage(&self) -> Result<GcReport> {
        // Query DB references before scanning blobs (see `BlobStore::collect_garbage`).
        let referenced = self.read(|db| db.blob_references())?;
        let report = self.0.blobs.collect_garbage(&referenced, BLOB_GRACE)?;
        let released = self.0.store.release_free_pages()?;
        if released > 0 {
            tracing::info!(bytes = released, "released free space in the database");
        }
        Ok(report)
    }

    /// Stores `password` in the keyring under a fresh random key, then runs `insert` to
    /// save the database row naming that key. Deletes the keyring entry if `insert` fails.
    /// Writing the secret first guarantees any concurrent removal finds and cleans it up,
    /// while the random key keeps separate data directories isolated.
    pub fn insert_with_secret<T>(
        &self,
        kind: &str,
        email: &str,
        password: &SecretString,
        insert: impl FnOnce(&str) -> Result<T>,
    ) -> Result<T> {
        let key = new_secret_key(kind, email);
        self.0.secrets.set(&key, password)?;
        let inserted = insert(&key);
        if inserted.is_err()
            && let Err(e) = self.0.secrets.delete(&key)
        {
            tracing::warn!(error = %e, "failed to delete password after {kind} insert failed");
        }
        inserted
    }

    /// Returns the secret store directly so backup restore can import passwords.
    pub fn secrets(&self) -> &dyn SecretStore {
        &*self.0.secrets
    }

    /// Reads the secret stored under `key`.
    pub fn secret(&self, key: &str) -> Result<Option<SecretString>> {
        self.0.secrets.get(key)
    }

    /// Overwrites an existing keyring entry `key` (such as a rotated refresh token). Callers
    /// must hold synchronization (for example, the account's token lock) so row removal
    /// cannot delete the entry first; otherwise use [`replace_secret`](Self::replace_secret).
    pub fn set_secret(&self, key: &str, secret: &SecretString) -> Result<()> {
        self.0.secrets.set(key, secret)
    }

    /// Variant of [`set_secret`](Self::set_secret) when the owning row may be deleted
    /// concurrently (for example, updating an account or identity password). `named`
    /// queries the current row's secret key afterward: if the row is gone or uses another
    /// key, this deletes `key` to avoid leaving an orphan after removal already ran.
    /// Returns whether the row still references `key`.
    pub fn replace_secret(
        &self,
        key: &str,
        secret: &SecretString,
        named: impl FnOnce(&Db<'_>) -> catmail_store::Result<Option<String>>,
    ) -> Result<bool> {
        self.set_secret(key, secret)?;
        let kept = self.read(named)?.as_deref() == Some(key);
        if !kept {
            self.forget_secret(key);
        }
        Ok(kept)
    }

    /// Deletes the keyring entry for an already-deleted row so no unused secret remains.
    pub fn forget_secret(&self, key: &str) {
        if let Err(e) = self.0.secrets.delete(key) {
            tracing::warn!(error = %e, "failed to delete stored password");
        }
    }

    /// Returns all cached images matching `urls`.
    pub fn cached_images(&self, urls: &[String]) -> Vec<(String, RemoteImage)> {
        self.0.images.get_many(urls)
    }

    pub fn cache_image(&self, url: &str, image: &RemoteImage) -> Result<()> {
        Ok(self.0.images.put(url, image)?)
    }

    /// Evicts least-recently-used cached images down to [`MAX_CACHE_BYTES`] and returns
    /// bytes freed.
    pub fn trim_images(&self) -> Result<u64> {
        Ok(self.0.images.trim(MAX_CACHE_BYTES)?)
    }

    pub fn image_cache_size(&self) -> Result<u64> {
        Ok(self.0.images.size()?)
    }

    /// Clears all cached remote images and returns bytes freed.
    pub fn clear_images(&self) -> Result<u64> {
        Ok(self.0.images.clear()?)
    }
}
