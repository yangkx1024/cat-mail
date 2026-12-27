//! Client construction via [`MailClientBuilder`] and startup cleanup of leftover
//! temporary files.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use catmail_proto::TlsConfig;
use catmail_store::{BlobStore, SecretUses, Store};
use catmail_types::{Account, OAuthProvider};
use tokio::runtime::Handle;
use tokio::sync::broadcast;

use super::{EVENT_CAPACITY, MailClient, Shared};
use crate::client::backup::{self, StagedRestore};
use crate::engine::Engine;
use crate::engine::oauth::OAuthSetup;
use crate::engine::runtime::Runtime;
use crate::engine::secrets::{KeyringSecrets, SecretStore};
use crate::engine::settings::{EngineSettings, EngineTuning, SyncSchedule};
use crate::engine::storage::Storage;
use crate::sync::watch;
use crate::task::now;
use crate::{
    BodyPrefetch, Config, DataDirLock, Result, body::gc, body::prefetch, body::rebuild,
    engine::sleep, send,
};

pub struct MailClientBuilder {
    config: Config,
    /// Pre-acquired lock passed in by [`MailClient::builder_locked`].
    lock: Option<DataDirLock>,
    runtime: Option<Handle>,
    secrets: Option<Arc<dyn SecretStore>>,
    tls: Option<TlsConfig>,
    send_in_background: bool,
    collect_garbage_every: Option<Duration>,
    settings: EngineSettings,
    oauth: HashMap<OAuthProvider, OAuthSetup>,
}

/// Engine state returned by [`MailClientBuilder::open_engine`] for [`MailClient::start`].
struct Opened {
    engine: Engine,
    /// Accounts that start background sync and body prefetch on open.
    watched: Vec<Account>,
    config: Config,
    send_in_background: bool,
    collect_garbage_every: Option<Duration>,
    /// True if opening replaced the data directory from a staged backup.
    restored: bool,
}

impl MailClientBuilder {
    /// Runs engine work on an existing Tokio runtime instead of spawning one.
    ///
    /// Use this when the caller already runs inside Tokio (such as the CLI).
    pub fn runtime(mut self, handle: Handle) -> Self {
        self.runtime = Some(handle);
        self
    }

    /// Overrides the OS keyring backend (for example, [`crate::MemorySecrets`] in tests).
    pub fn secrets(mut self, secrets: Arc<dyn SecretStore>) -> Self {
        self.secrets = Some(secrets);
        self
    }

    /// Configures server TLS certificate verification (defaults to the platform verifier).
    pub fn tls(mut self, tls: TlsConfig) -> Self {
        self.tls = Some(tls);
        self
    }

    /// Sends queued outbox entries automatically with backoff while the client stays open
    /// (disabled by default).
    ///
    /// Intended for long-lived frontends like the GUI. Short-lived processes like the CLI
    /// should call [`MailClient::flush_outbox`] explicitly so unrelated commands do not
    /// send mail unexpectedly.
    pub fn send_in_background(mut self, on: bool) -> Self {
        self.send_in_background = on;
        self
    }

    /// Keeps all accounts synced in the background while the client stays open (disabled
    /// by default).
    ///
    /// Periodically syncs all folders, watches `INBOX` via `IDLE` or polling, and replays
    /// queued local changes promptly. Intended for long-lived frontends; short-lived
    /// callers use [`MailClient::sync_account`] and [`MailClient::replay_pending`]. Pass
    /// `Some(SyncSchedule::default())` for standard intervals.
    pub fn sync_in_background(mut self, schedule: Option<SyncSchedule>) -> Self {
        self.settings.sync_in_background = schedule;
        self
    }

    /// Downloads message bodies in the background so local search indexes body text
    /// (disabled by default).
    ///
    /// Fetches newest messages first on a dedicated connection per account after initial
    /// folder sync, within a daily byte budget. Intended for long-lived frontends; pass
    /// `Some(BodyPrefetch::default())` for standard settings.
    pub fn prefetch_bodies(mut self, prefetch: Option<BodyPrefetch>) -> Self {
        self.settings.prefetch = prefetch;
        self
    }

    /// Periodically deletes unreferenced message and attachment blobs on `every` interval
    /// (disabled by default); see [`MailClient::collect_garbage`].
    ///
    /// Starts a few minutes after opening. Intended for long-lived frontends, which hold
    /// exclusive access to the data directory.
    pub fn collect_garbage_every(mut self, every: Option<Duration>) -> Self {
        self.collect_garbage_every = every;
        self
    }

    /// Sets the debounce delay before background sync uploads a modified draft to `Drafts`
    /// (defaults to 15 seconds).
    ///
    /// Prevents typing auto-saves from thrashing the server. Explicit uploads via
    /// [`MailClient::replay_pending`] or [`MailClient::sync_account`] run immediately.
    pub fn draft_upload_delay(mut self, delay: Duration) -> Self {
        self.settings.draft_upload_delay = delay;
        self
    }

    /// Enables all standard background tasks for resident frontends (the GUI and
    /// `catmail serve`): background sync, body prefetch, outbox sending, and periodic GC.
    pub fn resident(self) -> Self {
        self.sync_in_background(Some(SyncSchedule::default()))
            .prefetch_bodies(Some(BodyPrefetch::default()))
            .send_in_background(true)
            .collect_garbage_every(Some(crate::body::gc::DEFAULT_GC_INTERVAL))
    }

    /// Overrides built-in OAuth endpoints and ports for `provider` (used with fake test
    /// servers).
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn oauth_setup(mut self, provider: OAuthProvider, setup: OAuthSetup) -> Self {
        self.oauth.insert(provider, setup);
        self
    }

    /// Configures batch sizes, message size limits, and connection keepalives (defaults to
    /// `EngineTuning::default()`; batch sizes below `1` clamp to `1`).
    pub fn tuning(mut self, tuning: EngineTuning) -> Self {
        self.settings.tuning = tuning.checked();
        self
    }

    /// Locks the data directory, clears [`Config::handoff_dir`], and opens the database
    /// (running any pending migrations) and blob store.
    ///
    /// Blocks the calling thread, which may take a moment during migrations; UI threads
    /// should prefer [`open_async`](Self::open_async). Returns [`Error::AlreadyRunning`]
    /// if another engine holds the directory lock, or [`Error::DataDirNotOwned`] if
    /// another user owns the directory. Any outbox sends interrupted before the final dot
    /// return to `queued`.
    ///
    /// [`Error::AlreadyRunning`]: crate::Error::AlreadyRunning
    /// [`Error::DataDirNotOwned`]: crate::Error::DataDirNotOwned
    pub fn open(mut self) -> Result<MailClient> {
        let rt = self.take_runtime()?;
        let opened = self.open_engine()?;
        Ok(MailClient::start(rt, opened))
    }

    /// Asynchronous version of [`open`](Self::open) that runs on the engine runtime's
    /// blocking pool and can be awaited from any executor.
    pub async fn open_async(mut self) -> Result<MailClient> {
        let rt = self.take_runtime()?;
        let opened = rt.run_blocking(move || self.open_engine()).await?;
        Ok(MailClient::start(rt, opened))
    }

    fn take_runtime(&mut self) -> Result<Runtime> {
        match self.runtime.take() {
            Some(handle) => Ok(Runtime::shared(handle)),
            None => Runtime::owned(),
        }
    }

    /// Returns a builder sharing this data directory and secret store without acquiring the
    /// lock, for staging a restore with [`stage_restore`](Self::stage_restore) if opening
    /// the engine fails.
    pub fn restorer(&self) -> MailClientBuilder {
        let mut builder = MailClient::builder(self.config.clone());
        builder.secrets = self.secrets.clone();
        builder
    }

    /// Replaces the data directory in place with the backup at `file` without opening the
    /// engine (used by the CLI), blocking until complete.
    ///
    /// Works even when the existing database is unreadable or from a newer catmail version.
    /// Restored passwords are written to the keyring, and config-directory files are
    /// returned in [`StagedRestore::write_config`] for the caller to apply.
    ///
    /// - Pass `key` from [`backup::unlock`] if [`backup::is_encrypted`] reports
    ///   encryption.
    /// - Pass `job` to track progress or cancel before staging finishes
    ///   ([`Error::Cancelled`], leaving existing data untouched).
    /// - Fails with [`Error::AlreadyRunning`] if an engine already holds the directory
    ///   (use [`MailClient::stage_restore`] instead), or [`Error::Backup`] if the archive
    ///   is invalid (leaving existing data untouched).
    ///
    /// [`Error::AlreadyRunning`]: crate::Error::AlreadyRunning
    /// [`Error::Backup`]: crate::Error::Backup
    /// [`Error::Cancelled`]: crate::Error::Cancelled
    pub fn restore(
        mut self,
        file: &Path,
        key: Option<&backup::Key>,
        job: &backup::Job,
    ) -> Result<StagedRestore> {
        let _lock = self.take_lock()?;
        let secrets = self.secrets.take().unwrap_or_else(default_secrets);
        let staged = self.stage(file, key, job, &*secrets)?;
        backup::swap_in(&self.config, &*secrets)?;
        Ok(staged)
    }

    /// Runs the staging half of [`restore`](Self::restore): reads, verifies, and prepares
    /// `file` for swap-in on the next engine open (which then sets
    /// [`MailClient::restored`]).
    ///
    /// Blocks and shares the same error behavior as [`restore`](Self::restore). Intended
    /// for frontends that cannot open the existing engine and will restart afterward.
    pub fn stage_restore(
        mut self,
        file: &Path,
        key: Option<&backup::Key>,
        job: &backup::Job,
    ) -> Result<StagedRestore> {
        let _lock = self.take_lock()?;
        let secrets = self.secrets.take().unwrap_or_else(default_secrets);
        self.stage(file, key, job, &*secrets)
    }

    /// Stages a restore while holding the data directory lock.
    fn stage(
        &self,
        file: &Path,
        key: Option<&backup::Key>,
        job: &backup::Job,
        secrets: &dyn SecretStore,
    ) -> Result<StagedRestore> {
        let to = backup::Staging {
            dir: &self.config.restore_dir(),
            local: secret_uses(&self.config),
            secrets: Some(secrets),
            job,
        };
        backup::stage(file, key, to)
    }

    fn take_lock(&mut self) -> Result<DataDirLock> {
        match self.lock.take() {
            Some(lock) => Ok(lock),
            None => {
                self.config.prepare_data_dir()?;
                self.config.lock()
            }
        }
    }

    /// Opens the storage and builds the engine (blocking).
    fn open_engine(mut self) -> Result<Opened> {
        let data_dir_lock = self.take_lock()?;
        let secrets = self.secrets.take().unwrap_or_else(default_secrets);
        // Swap in any staged backup before opening the database.
        let restored = backup::swap_in(&self.config, &*secrets)?;
        clear_dir(&self.config.backup_work_dir());
        let handoff_dir = self.config.handoff_dir();
        clear_dir(&handoff_dir);
        catmail_store::create_private_dir(&handoff_dir)?;
        let store = Store::open(&self.config.db_path())?;
        // The directory lock guarantees no other engine is actively sending.
        let interrupted = store.write(|db| db.outbox().recover_interrupted(None, now()))?;
        if interrupted > 0 {
            tracing::info!(
                interrupted,
                "requeued sends interrupted before the message ended"
            );
        }
        // Query initial watched accounts before returning the client.
        let settings = self.settings;
        let watched = if settings.sync_in_background.is_some() || settings.prefetch.is_some() {
            store.read(|db| db.accounts().list())?
        } else {
            Vec::new()
        };
        let blobs = BlobStore::open(self.config.blob_dir())?;
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        tracing::info!(
            background_sync = settings.sync_in_background.is_some(),
            prefetch_bodies = settings.prefetch.is_some(),
            accounts = watched.len(),
            "engine opened"
        );

        let storage = Storage::new(data_dir_lock, store, blobs, secrets);
        let engine = Engine::new(storage, events, self.tls, settings, self.oauth);
        Ok(Opened {
            engine,
            watched,
            config: self.config,
            send_in_background: self.send_in_background,
            collect_garbage_every: self.collect_garbage_every,
            restored,
        })
    }
}

impl MailClient {
    pub fn builder(config: Config) -> MailClientBuilder {
        MailClientBuilder {
            config,
            lock: None,
            runtime: None,
            secrets: None,
            tls: None,
            send_in_background: false,
            collect_garbage_every: None,
            settings: EngineSettings::default(),
            oauth: OAuthProvider::ALL
                .into_iter()
                .filter_map(|p| Some((p, OAuthSetup::built_in(p)?)))
                .collect(),
        }
    }

    /// Creates a builder from an already-acquired [`DataDirLock`], for frontends that
    /// verify exclusive access before opening the engine.
    pub fn builder_locked(lock: DataDirLock) -> MailClientBuilder {
        let mut builder = Self::builder(lock.config().clone());
        builder.lock = Some(lock);
        builder
    }

    /// Spawns configured background workers for the newly opened engine.
    fn start(rt: Runtime, opened: Opened) -> Self {
        let engine = Arc::new(opened.engine);
        if opened.send_in_background {
            rt.spawn(send::worker(
                Arc::downgrade(&engine),
                engine.outbox_signal(),
                engine.closing(),
            ));
        }
        rt.spawn(sleep::run(
            Arc::downgrade(&engine),
            sleep::CHECK_EVERY,
            sleep::Clocks::now,
            engine.closing(),
        ));
        if let Some(every) = opened.collect_garbage_every {
            rt.spawn(gc::run(Arc::downgrade(&engine), every, engine.closing()));
        }
        rt.spawn(rebuild::run(
            Arc::downgrade(&engine),
            engine.settings().tuning.rebuild_delay,
            engine.closing(),
        ));
        // Spawn per-account tasks directly on `rt` since we are outside the runtime here.
        for account in opened.watched {
            if let Some(schedule) = engine.settings().sync_in_background {
                let task = watch::task(&engine, account.id, schedule);
                rt.spawn(task);
            }
            if let Some(settings) = engine.settings().prefetch {
                let task = prefetch::task(&engine, account.id, settings);
                rt.spawn(task);
            }
        }
        MailClient {
            shared: Arc::new(Shared {
                rt,
                released: engine.storage().released(),
                config: opened.config,
                restored: opened.restored,
                engine: Mutex::new(Some(engine)),
            }),
        }
    }
}

/// Retention window for handed-off temp files within a session so long-running GUIs do
/// not accumulate copies after the external program reads them.
pub(super) const KEEP_HANDED_OFF: Duration = Duration::from_secs(10 * 60);

fn default_secrets() -> Arc<dyn SecretStore> {
    Arc::new(KeyringSecrets::default())
}

/// Returns keyring entries referenced by the existing database so restore can preserve
/// entries still used by the backup and delete stale ones, or `None` if unreadable.
fn secret_uses(config: &Config) -> Option<SecretUses> {
    if !config.db_path().is_file() {
        return Some(SecretUses::default());
    }
    let read = || -> catmail_store::Result<_> {
        let store = Store::open(&config.db_path())?;
        let uses = store.read(|db| db.secret_uses())?;
        store.close()?;
        Ok(uses)
    };
    read()
        .inspect_err(|e| {
            tracing::warn!(
                error = %e,
                "the database being replaced can't be read: its logins stay in the keyring, \
                 and the backup's are asked for again"
            )
        })
        .ok()
}

/// Deletes leftover temp files (handed-off messages and interrupted backup snapshots)
/// from `dir`.
///
/// Runs at startup under the directory lock rather than on shutdown because external
/// programs may still read handed-off files and destructors may not run on termination.
fn clear_dir(dir: &Path) {
    match fs::remove_dir_all(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            tracing::warn!(error = %e, dir = %dir.display(), "couldn't clear leftover files")
        }
    }
}

/// Removes files in `dir` older than `age`, ignoring errors (such as Windows locks while
/// another program still holds a file open).
pub(super) fn remove_old_files(dir: &Path, age: Duration) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry.metadata().is_ok_and(|meta| {
            meta.is_file()
                && meta
                    .modified()
                    .ok()
                    .and_then(|modified| modified.elapsed().ok())
                    .is_some_and(|elapsed| elapsed > age)
        });
        if old && let Err(e) = fs::remove_file(entry.path()) {
            tracing::debug!(error = %e, path = %entry.path().display(),
                "couldn't remove handed-off file");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{new_account, open_client};
    use super::*;
    use crate::{Error, MemorySecrets, Verify};

    #[tokio::test(flavor = "multi_thread")]
    async fn background_tasks_end_with_the_client_on_a_shared_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let metrics = Handle::current().metrics();
        let before = metrics.num_alive_tasks();
        let client = MailClient::builder(Config::with_data_dir(dir.path()))
            .runtime(Handle::current())
            .secrets(Arc::new(MemorySecrets::default()))
            .send_in_background(true)
            .collect_garbage_every(Some(crate::body::gc::DEFAULT_GC_INTERVAL))
            .open()
            .unwrap();
        assert_eq!(metrics.num_alive_tasks(), before + 4);
        // Workers sit idle here (empty outbox, minutes before GC/rebuild, 30s sleep check).
        tokio::time::sleep(Duration::from_millis(100)).await;

        drop(client);
        let ended = async {
            while metrics.num_alive_tasks() > before {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), ended)
            .await
            .expect("the outbox worker, GC and sleep detection end once the client is gone");
    }

    #[test]
    fn open_async_from_a_foreign_executor() {
        let dir = tempfile::tempdir().unwrap();
        let builder = || {
            MailClient::builder(Config::with_data_dir(dir.path()))
                .secrets(Arc::new(MemorySecrets::default()))
        };
        let client = pollster::block_on(builder().open_async()).unwrap();
        pollster::block_on(client.add_account(
            new_account("a@example.com"),
            "pw".into(),
            Verify::Skip,
        ))
        .unwrap();
        assert!(matches!(
            pollster::block_on(builder().open_async()),
            Err(Error::AlreadyRunning(_))
        ));
        drop(client);
        let client = pollster::block_on(builder().open_async()).unwrap();
        assert_eq!(pollster::block_on(client.list_accounts()).unwrap().len(), 1);
    }

    #[test]
    fn a_lock_taken_first_is_the_engines() {
        let config = Config::with_data_dir(tempfile::tempdir().unwrap().path().join("data"));
        config.prepare_data_dir().unwrap();
        let lock = config.lock().unwrap();
        assert!(matches!(config.lock(), Err(Error::AlreadyRunning(_))));
        let client = MailClient::builder_locked(lock)
            .secrets(Arc::new(MemorySecrets::default()))
            .open()
            .unwrap();
        assert!(matches!(config.lock(), Err(Error::AlreadyRunning(_))));
        drop(client);
        config.lock().unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn one_engine_per_data_dir() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(MemorySecrets::default());
        let first = open_client(dir.path(), secrets.clone());

        let second = MailClient::builder(Config::with_data_dir(dir.path()))
            .runtime(Handle::current())
            .secrets(secrets.clone())
            .open();
        assert!(matches!(second, Err(Error::AlreadyRunning(_))));

        // Cloning shares the engine; dropping all clones releases the directory lock.
        let clone = first.clone();
        drop(first);
        drop(clone);
        open_client(dir.path(), secrets);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn handed_off_files_are_removed_once_old() {
        let dir = tempfile::tempdir().unwrap();
        let client = open_client(dir.path(), Arc::new(MemorySecrets::default()));
        let old = client
            .hand_off("html", b"<p>old</p>".to_vec())
            .await
            .unwrap();
        let recent = client
            .hand_off("html", b"<p>recent</p>".to_vec())
            .await
            .unwrap();
        assert!(old.starts_with(client.config().handoff_dir()));
        assert_eq!(old.extension().unwrap(), "html");
        assert_ne!(old, recent);
        let written = std::time::SystemTime::now() - KEEP_HANDED_OFF - Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(written)
            .unwrap();

        let new = client
            .hand_off("html", b"<p>new</p>".to_vec())
            .await
            .unwrap();
        assert!(!old.exists());
        assert_eq!(fs::read_to_string(&recent).unwrap(), "<p>recent</p>");
        assert_eq!(fs::read_to_string(&new).unwrap(), "<p>new</p>");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn named_handoffs_keep_names_and_clean_old_subdirectories() {
        let dir = tempfile::tempdir().unwrap();
        let client = open_client(dir.path(), Arc::new(MemorySecrets::default()));
        let first = client
            .hand_off_as("Report.txt", b"one".to_vec())
            .await
            .unwrap();
        assert_eq!(first.file_name().unwrap(), "Report.txt");
        let root = client.config().handoff_dir().join("attachments");
        assert_eq!(first.parent().unwrap().parent(), Some(root.as_path()));
        assert_eq!(fs::read(&first).unwrap(), b"one");

        let stale = root.join("file-old");
        fs::create_dir(&stale).unwrap();
        fs::write(stale.join("old.txt"), b"old").unwrap();
        #[cfg(unix)]
        fs::File::open(&stale)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - KEEP_HANDED_OFF - Duration::from_secs(60))
            .unwrap();
        let second = client
            .hand_off_as("Other.txt", b"two".to_vec())
            .await
            .unwrap();
        assert_eq!(fs::read(&second).unwrap(), b"two");
        assert!(first.exists(), "recent files stay");
        #[cfg(unix)]
        assert!(!stale.exists(), "old handoff directories are cleaned");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn handed_off_files_last_until_the_next_engine_opens() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(MemorySecrets::default());
        let first = open_client(dir.path(), secrets.clone());
        let handoff = first.config().handoff_dir();
        let page = handoff.join("message.html");
        fs::write(&page, "<p>hi</p>").unwrap();

        // Failing to acquire the lock must leave existing handoff files untouched.
        let second = MailClient::builder(Config::with_data_dir(dir.path()))
            .runtime(Handle::current())
            .secrets(secrets.clone())
            .open();
        assert!(matches!(second, Err(Error::AlreadyRunning(_))));
        assert!(page.exists());

        drop(first);
        let reopened = open_client(dir.path(), secrets);
        assert!(!page.exists());
        let handoff = reopened.config().handoff_dir();
        assert_eq!(fs::read_dir(handoff).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn data_dir_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("new").join("catmail");
        open_client(&data, Arc::new(MemorySecrets::default()));
        let mode = fs::metadata(&data).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "{mode:o}");
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn files_in_a_shared_data_dir_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("shared");
        fs::create_dir(&data).unwrap();
        fs::set_permissions(&data, fs::Permissions::from_mode(0o755)).unwrap();
        let client = open_client(&data, Arc::new(MemorySecrets::default()));
        let config = client.config();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&data), 0o755, "the user's directory is left as it is");
        assert_eq!(mode(&config.db_path()), 0o600);
        assert_eq!(mode(&config.handoff_dir()), 0o700);
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn data_dir_of_another_user_is_refused() {
        if rustix::process::geteuid().is_root() {
            return; // Root owns `/`, used in the symlink check below.
        }
        // Simulate a symlink inside a shared directory pointing to another user's dir.
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("catmail");
        std::os::unix::fs::symlink("/", &data).unwrap();
        let opened = MailClient::builder(Config::with_data_dir(&data))
            .runtime(Handle::current())
            .secrets(Arc::new(MemorySecrets::default()))
            .open();
        assert!(matches!(opened, Err(Error::DataDirNotOwned(_))));

        // A symlink to a directory owned by the current user is allowed.
        let own = dir.path().join("own");
        fs::create_dir(&own).unwrap();
        fs::remove_file(&data).unwrap();
        std::os::unix::fs::symlink(&own, &data).unwrap();
        open_client(&data, Arc::new(MemorySecrets::default()));
        assert!(own.join("catmail.db").exists());
    }
}
