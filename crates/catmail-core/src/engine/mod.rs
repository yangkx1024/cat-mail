//! Core shared engine state ([`Engine`]) accessed by every `MailClient` clone and
//! background task.
//!
//! Organized by responsibility:
//! - Persistence and credentials: [`storage`], [`config`], [`secrets`], [`image_cache`]
//! - OAuth setup and token refresh: [`oauth`]
//! - Pooled and dedicated server connections: [`pool`], [`connection`], [`search_slot`]
//! - Account health, active downloads, and configuration: [`status`], [`downloading`],
//!   [`settings`]
//! - Events, runtime execution, and sleep detection: [`events`], [`runtime`], [`sleep`]

pub(crate) mod config;
pub(crate) mod connection;
pub(crate) mod downloading;
pub(crate) mod events;
pub(crate) mod image_cache;
pub(crate) mod oauth;
pub(crate) mod pool;
pub(crate) mod runtime;
pub(crate) mod search_slot;
pub(crate) mod secrets;
pub(crate) mod settings;
pub(crate) mod sleep;
pub(crate) mod status;
pub(crate) mod storage;

use std::collections::{HashMap, HashSet};
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use catmail_proto::TlsConfig;
use catmail_proto::http::ImageFetcher;
use catmail_proto::imap::Session;
use catmail_proto::oauth::TokenClient;
use catmail_store::Db;
use catmail_types::{
    AccountId, AccountStatus, DraftId, Event, FolderId, IdentityId, MessageId, OAuthProvider,
};
use tokio::sync::{Notify, OwnedMutexGuard, broadcast, watch};
use tokio::task::unconstrained;

use crate::task::{Cancellation, Closing, Cutoff, blocking, lock, now};
use crate::{Error, Result};
use downloading::{Claim, Downloading};
use oauth::OAuthSetup;
use oauth::tokens::TokenSlot;
use pool::Pool;
use search_slot::SearchSlot;
use settings::EngineSettings;
use status::{Activity, Failures, Recorded, Status};
use storage::Storage;

/// Shared state used by every `MailClient` clone and engine task.
pub(crate) struct Engine {
    /// Locked data directory and keyring wrapper.
    storage: Storage,
    events: broadcast::Sender<Event>,
    /// Custom TLS config from the builder, or the platform verifier initialized on first use.
    tls: OnceLock<TlsConfig>,
    /// HTTP client initialized on first use because most sessions never load remote images.
    image_fetcher: OnceLock<ImageFetcher>,
    /// Configured OAuth providers and endpoints.
    oauth: HashMap<OAuthProvider, OAuthSetup>,
    /// OAuth token HTTP client initialized on first use for OAuth accounts.
    token_client: OnceLock<TokenClient>,
    /// Signal used to wake the outbox worker when an entry becomes due.
    outbox_kick: Arc<Notify>,
    settings: EngineSettings,
    /// Never receives a value; closes when the engine drops to stop background tasks
    /// holding weak references (see [`closing`](Self::closing)).
    closing: watch::Sender<()>,
    /// Timestamp when the system last woke from sleep, updated by [`Engine::resume`].
    woke: Arc<Cutoff>,
    accounts: Mutex<HashMap<AccountId, Arc<AccountState>>>,
    /// Folders currently being deleted on the server (`folders::delete`). Shared with
    /// write transactions so local edits to their messages are rejected while deletion
    /// runs.
    deleting: Arc<Mutex<HashSet<FolderId>>>,
    /// Drafts currently open in an editor and their open counts (`drafts::EditMark`).
    /// Shared with write transactions so external callers cannot overwrite open drafts.
    editing: Editing,
    /// Tracks active on-demand body downloads so duplicate requests wait instead of
    /// refetching.
    downloading: Downloading,
}

/// Map of open drafts to their active editor counts ([`Engine::editing`]).
pub(crate) type Editing = Arc<Mutex<HashMap<DraftId, usize>>>;

/// Guard marking folders as undergoing deletion in [`Engine::deleting`]; clears them
/// on drop.
pub(crate) struct Deleting {
    set: Arc<Mutex<HashSet<FolderId>>>,
    folders: Vec<FolderId>,
}

impl Drop for Deleting {
    fn drop(&mut self) {
        let mut set = lock(&self.set);
        for folder in &self.folders {
            set.remove(folder);
        }
    }
}

/// Per-account runtime state held by the engine.
///
/// Removed accounts keep their entry with `removed` set so late operations cancel
/// immediately instead of racing removal. Account IDs are never reused.
struct AccountState {
    /// Serializes account syncs. Full sync acquires this folder-by-folder (see
    /// `sync::run`); the mutex is fair so waiting user requests run between folders.
    sync: AccountLock,
    /// Serializes outbox operations so an entry is never sent or saved to Sent twice at
    /// once.
    send: AccountLock,
    /// Set to `true` when removal starts to cancel active syncs and on-demand fetches.
    removed: watch::Sender<bool>,
    /// Pooled IMAP connections for on-demand requests (see [`pool`]).
    pool: Arc<Pool>,
    /// Dedicated IMAP connection slot for server-side searches (see
    /// [`search`](crate::search)).
    search: Arc<SearchSlot>,
    /// Wakes the account's background sync when local changes need server replay.
    wake: Arc<Notify>,
    /// Wakes the account's background sync to discard pre-sleep connections and stale sync
    /// state after system wake (see [`Engine::resume`]).
    resume: Arc<Notify>,
    /// Notifies waiters whenever a full sync finishes (see [`Engine::synced_signal`]).
    synced_signal: Arc<Notify>,
    /// When the last full sync finished. Excludes syncs started before the last wake
    /// ([`Engine::since_woke`]) or before `asked`.
    synced: Mutex<Option<Instant>>,
    /// When a full sync was last requested ([`Engine::ask_to_sync`]).
    asked: Cutoff,
    /// When each folder last finished syncing. Used to skip folders synced during a full
    /// sync or recently synced when opened. Uses `Instant` rather than wall-clock
    /// `last_synced_at` so setting the system clock back never leaves timestamps in the
    /// future.
    folders_synced: Mutex<HashMap<FolderId, Instant>>,
    status: Mutex<Status>,
    /// OAuth access and refresh token state (see [`tokens`](oauth::tokens)).
    tokens: Arc<tokio::sync::Mutex<TokenSlot>>,
    /// Last edit time per draft, used to delay background upload while the user is typing.
    /// Entries older than `draft_upload_delay` are pruned lazily.
    draft_edits: Mutex<HashMap<DraftId, Instant>>,
}

/// Guard held while syncing an account or processing its outbox.
pub(crate) struct Permit {
    _guard: OwnedMutexGuard<()>,
    cancellation: Cancellation,
}

impl Permit {
    /// Runs `work` under this permit, cancelling on account removal as
    /// [`Cancellation::run`] does.
    pub async fn run<T>(self, work: impl Future<Output = Result<T>>) -> Result<T> {
        self.cancellation.run(work).await
    }
}

/// Fair per-account mutex that counts queued waiters for tests. Tests block an active
/// operation at the fake server and wait until a second call queues behind it. Only the
/// sync lock count is exposed (`Engine::sync_waiting`, under `test-support`); `send`
/// shares the same type for uniform locking.
#[derive(Default)]
struct AccountLock {
    mutex: Arc<tokio::sync::Mutex<()>>,
    waiting: AtomicUsize,
}

impl AccountLock {
    async fn lock(&self) -> OwnedMutexGuard<()> {
        // Use `unconstrained` only for lock acquisition so a task out of coop budget
        // still queues on the first poll instead of yielding before joining the queue.
        let mut locking = pin!(unconstrained(self.mutex.clone().lock_owned()));
        // Guard decrements `waiting` when dropped, even if the future is cancelled.
        let mut counted = None;
        poll_fn(|cx| {
            let poll = locking.as_mut().poll(cx);
            // Increment only after the first `Pending` poll enqueued this waiter, so tests
            // releasing the holder right after seeing the count hand the lock directly to
            // this task.
            if poll.is_pending() && counted.is_none() {
                self.waiting.fetch_add(1, Ordering::Release);
                counted = Some(Uncount(&self.waiting));
            }
            poll
        })
        .await
    }
}

struct Uncount<'a>(&'a AtomicUsize);

impl Drop for Uncount<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Engine {
    pub fn new(
        storage: Storage,
        events: broadcast::Sender<Event>,
        tls: Option<TlsConfig>,
        settings: EngineSettings,
        oauth: HashMap<OAuthProvider, OAuthSetup>,
    ) -> Self {
        Self {
            storage,
            events,
            tls: tls.map(OnceLock::from).unwrap_or_default(),
            image_fetcher: OnceLock::new(),
            oauth,
            token_client: OnceLock::new(),
            outbox_kick: Arc::default(),
            settings,
            closing: watch::Sender::new(()),
            woke: Arc::default(),
            accounts: Mutex::default(),
            deleting: Arc::default(),
            editing: Arc::default(),
            downloading: Downloading::default(),
        }
    }

    /// Returns a storage handle for blocking work, keeping the data directory locked
    /// until dropped (see [`Storage::released`]).
    pub fn storage(&self) -> Storage {
        self.storage.clone()
    }

    /// Returns the immutable engine settings configured on the builder.
    pub fn settings(&self) -> EngineSettings {
        self.settings
    }

    /// Returns the open-draft map so write transactions can protect edited drafts.
    pub fn editing(&self) -> Editing {
        self.editing.clone()
    }

    /// Marks `folders` as being deleted until the returned guard is dropped.
    pub fn deleting(&self, folders: Vec<FolderId>) -> Deleting {
        lock(&self.deleting).extend(folders.iter().copied());
        Deleting {
            set: self.deleting.clone(),
            folders,
        }
    }

    /// Returns the deleting-folder set for write transactions to check.
    pub fn being_deleted(&self) -> Arc<Mutex<HashSet<FolderId>>> {
        self.deleting.clone()
    }

    /// Returns a shutdown signal for background tasks that hold the engine weakly and
    /// sleep for long intervals, so they exit promptly on borrowed runtimes instead of
    /// waiting for their next timer. Per-account tasks use [`Cancellation::cancelled`].
    pub fn closing(&self) -> Closing {
        Closing::new(self.closing.subscribe())
    }

    /// Emits an event from inside the mutating task so dropping the caller's future
    /// cannot suppress notifications for committed changes.
    pub fn emit(&self, event: Event) {
        // Ignore send errors when no subscriber is listening.
        let _ = self.events.send(event);
    }

    /// Subscribes to subsequent engine events; closes when the engine drops.
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    /// Wakes the outbox worker (if running) because an entry is ready to send.
    pub fn kick_outbox(&self) {
        self.outbox_kick.notify_one();
    }

    /// Returns the outbox wakeup signal so the worker can wait without holding `Engine`.
    pub fn outbox_signal(&self) -> Arc<Notify> {
        self.outbox_kick.clone()
    }

    /// Claims an on-demand body download for `id` (see [`Downloading`]).
    pub fn claim_body(&self, id: MessageId) -> Claim {
        self.downloading.claim(id)
    }

    /// Returns whether an active on-demand fetch currently claims the body of `id`.
    pub fn body_claimed(&self, id: MessageId) -> bool {
        self.downloading.claimed(id)
    }

    /// Runs a read-only SQLite closure on the engine runtime's blocking pool.
    pub async fn read<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Db<'_>) -> catmail_store::Result<T> + Send + 'static,
    ) -> Result<T> {
        let storage = self.storage();
        blocking(move || storage.read(f)).await
    }

    /// Runs a SQLite write transaction on the blocking pool. Emit events after this
    /// returns.
    pub async fn write<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Db<'_>) -> catmail_store::Result<T> + Send + 'static,
    ) -> Result<T> {
        let storage = self.storage();
        blocking(move || storage.write(f)).await
    }

    /// Runs a durable SQLite write transaction guaranteed across power loss (see
    /// [`Store::write_durable`](catmail_store::Store::write_durable)).
    pub async fn write_durable<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Db<'_>) -> catmail_store::Result<T> + Send + 'static,
    ) -> Result<T> {
        let storage = self.storage();
        blocking(move || storage.write_durable(f)).await
    }

    pub fn tls(&self) -> Result<TlsConfig> {
        if let Some(tls) = self.tls.get() {
            return Ok(tls.clone());
        }
        let tls = TlsConfig::platform().map_err(|e| Error::Tls(e.to_string()))?;
        Ok(self.tls.get_or_init(|| tls).clone())
    }

    pub fn image_fetcher(&self) -> Result<ImageFetcher> {
        if let Some(fetcher) = self.image_fetcher.get() {
            return Ok(fetcher.clone());
        }
        let fetcher = ImageFetcher::new(&self.tls()?)?;
        Ok(self.image_fetcher.get_or_init(|| fetcher).clone())
    }

    pub fn token_client(&self) -> Result<TokenClient> {
        if let Some(client) = self.token_client.get() {
            return Ok(client.clone());
        }
        let client = TokenClient::new(&self.tls()?)?;
        Ok(self.token_client.get_or_init(|| client).clone())
    }

    /// Returns the OAuth setup for `provider`, or [`Error::NoOAuthClient`] if unconfigured.
    pub fn oauth_setup(&self, provider: OAuthProvider) -> Result<&OAuthSetup> {
        self.oauth
            .get(&provider)
            .ok_or(Error::NoOAuthClient(provider))
    }

    /// Returns enabled OAuth providers in the display order defined by [`OAuthProvider::ALL`].
    pub fn oauth_providers(&self) -> Vec<OAuthProvider> {
        OAuthProvider::ALL
            .into_iter()
            .filter(|provider| self.oauth.contains_key(provider))
            .collect()
    }

    /// Acquires the async lock on `account`'s OAuth token slot (see
    /// [`tokens`](oauth::tokens)).
    pub async fn tokens(&self, account: AccountId) -> OwnedMutexGuard<TokenSlot> {
        self.account(account).tokens.clone().lock_owned().await
    }

    /// Returns whether `account` has been marked for removal.
    pub fn removed(&self, account: AccountId) -> bool {
        self.existing(account)
            .is_some_and(|state| *state.removed.borrow())
    }

    /// Clears rejected-login state after re-authentication, schedules queued outbox items
    /// immediately, and wakes background sync and the outbox worker. Identities using
    /// separate passwords are left untouched.
    pub async fn signed_in_again(&self, account: AccountId) -> Result<()> {
        let now = now();
        let own_logins = self
            .write(move |db| {
                db.outbox().bring_forward_account(account, now)?;
                db.identities().own_logins(account)
            })
            .await?;
        let state = self.account(account);
        if lock(&state.status).forget_rejected_login(&own_logins) {
            self.emit(Event::AccountStatusChanged { account });
        }
        state.wake.notify_one();
        self.kick_outbox();
        Ok(())
    }

    /// Clears rejected-login state for `identity` after its separate password is updated,
    /// schedules its outbox entries immediately, and kicks the outbox worker.
    pub async fn identity_signed_in_again(
        &self,
        account: AccountId,
        identity: IdentityId,
    ) -> Result<()> {
        let now = now();
        self.write(move |db| db.outbox().bring_forward_identity(identity, now))
            .await?;
        if let Some(state) = self.existing(account)
            && lock(&state.status).forget_rejected_send(identity)
        {
            self.emit(Event::AccountStatusChanged { account });
        }
        self.kick_outbox();
        Ok(())
    }

    /// Acquires the per-account sync permit, waiting for any active sync to finish.
    pub async fn sync_permit(&self, account: AccountId) -> Permit {
        self.permit(account, |state| &state.sync).await
    }

    /// Acquires the per-account outbox permit, waiting for any active send job to finish.
    pub async fn send_permit(&self, account: AccountId) -> Permit {
        self.permit(account, |state| &state.send).await
    }

    /// Returns the number of callers waiting for [`sync_permit`](Self::sync_permit) on
    /// `account`.
    #[cfg(feature = "test-support")]
    pub fn sync_waiting(&self, account: AccountId) -> usize {
        self.existing(account)
            .map_or(0, |state| state.sync.waiting.load(Ordering::Acquire))
    }

    async fn permit(
        &self,
        account: AccountId,
        lock: impl FnOnce(&AccountState) -> &AccountLock,
    ) -> Permit {
        let cancellation = self.cancellation(account);
        let guard = lock(&self.account(account)).lock().await;
        Permit {
            _guard: guard,
            cancellation,
        }
    }

    /// Wakes `account`'s background sync to replay queued local changes (a wakeup during
    /// active work is remembered for the next wait). Ignored while the server rejects
    /// login (to avoid triggering lockouts with repeated failed logins) or while the
    /// account is over its download limit without an explicit sync request (see
    /// [`ignores_wakes`](Self::ignores_wakes)).
    pub fn wake(&self, account: AccountId) {
        self.account(account).wake.notify_one();
    }

    /// Returns whether the latest sync attempt failed with a rejected login.
    pub fn login_rejected(&self, account: AccountId) -> bool {
        self.existing(account)
            .is_some_and(|state| lock(&state.status).login_rejected())
    }

    /// Returns whether the latest sync attempt hit a failure that background sync waits
    /// out ([`ServerProblem::waited_out`](catmail_types::ServerProblem::waited_out)).
    pub fn waits_out(&self, account: AccountId) -> bool {
        self.existing(account)
            .is_some_and(|state| lock(&state.status).waits_out())
    }

    /// Returns whether background sync should ignore [`wake`](Self::wake) right now:
    /// either the account is over its download limit with no full sync requested since
    /// ([`begin_syncing`](Self::begin_syncing)), or login is rejected and the worker is
    /// not already `logged_in` (an existing `IDLE` connection can still proceed).
    pub fn ignores_wakes(&self, account: AccountId, logged_in: bool) -> bool {
        self.existing(account)
            .is_some_and(|state| lock(&state.status).ignores_wakes(logged_in))
    }

    pub fn wake_signal(&self, account: AccountId) -> Arc<Notify> {
        self.account(account).wake.clone()
    }

    pub fn resume_signal(&self, account: AccountId) -> Arc<Notify> {
        self.account(account).resume.clone()
    }

    /// Handles system wake from sleep. Pre-sleep connections are likely dead, and
    /// monotonic timers (`Instant`) on Linux and macOS do not advance during sleep.
    /// Invalidates pre-wake connections and syncs ([`since_woke`](Self::since_woke)) so
    /// every folder becomes due, then wakes background sync and the outbox worker. Ignored
    /// for login-rejected accounts, but not for over-limit accounts whose sleep time was
    /// uncounted by monotonic timers.
    pub fn resume(&self) {
        self.woke.set(Instant::now());
        for state in lock(&self.accounts).values() {
            state.resume.notify_one();
        }
        self.kick_outbox();
    }

    /// Returns whether `at` occurred after the last system wake. Pre-wake connections are
    /// likely dead, and syncs started before wake may reflect pre-sleep server state.
    pub fn since_woke(&self, at: Instant) -> bool {
        self.woke.since(at)
    }

    /// Returns whether `session` is still usable (opened after the last system wake; see
    /// [`pool::usable`]).
    pub fn usable(&self, session: &Session) -> bool {
        pool::usable(&self.woke, session)
    }

    /// Requests an immediate full sync of `account` (see
    /// [`MailClient::sync_now`](crate::MailClient::sync_now)), marking it syncing via
    /// [`begin_syncing`](Self::begin_syncing) and waking background sync.
    pub fn ask_to_sync(&self, account: AccountId) {
        if self.begin_syncing(account) {
            self.account(account).wake.notify_one();
        }
    }

    /// Invalidates prior full syncs and marks `account` as syncing until a subsequent full
    /// sync finishes. Called before spawning background sync so newly added accounts show
    /// as syncing immediately. Returns `false` if already syncing or if login is
    /// rejected (see [`wake`](Self::wake)).
    pub fn begin_syncing(&self, account: AccountId) -> bool {
        let state = self.account(account);
        {
            // Update `asked` under the status lock so a finishing sync cannot clear
            // `syncing` right after we set it.
            let mut status = lock(&state.status);
            if !status.begin_syncing() {
                return false;
            }
            state.asked.set(Instant::now());
        }
        self.emit(Event::AccountStatusChanged { account });
        true
    }

    /// Records a draft edit timestamp so background sync waits
    /// [`draft_upload_delay`](EngineSettings::draft_upload_delay) before uploading,
    /// avoiding a server upload on every keystroke. Returns whether the draft was not
    /// already held back. Does nothing when background sync (`watch`) is disabled.
    pub fn draft_edited(&self, account: AccountId, draft: DraftId) -> bool {
        if self.settings.sync_in_background.is_none() {
            return true;
        }
        lock(&self.account(account).draft_edits)
            .insert(draft, Instant::now())
            .is_none_or(|at| at.elapsed() >= self.settings.draft_upload_delay)
    }

    /// Clears the edit hold for `draft` when deleted or queued for sending.
    pub fn draft_gone(&self, account: AccountId, draft: DraftId) {
        if let Some(state) = self.existing(account) {
            lock(&state.draft_edits).remove(&draft);
        }
    }

    /// Returns drafts edited within [`draft_upload_delay`](EngineSettings::draft_upload_delay)
    /// that background sync should defer uploading. Explicit user uploads ignore this
    /// hold.
    pub fn held_drafts(&self, account: AccountId) -> HashSet<DraftId> {
        let Some(state) = self.existing(account) else {
            return HashSet::new();
        };
        lock(&state.draft_edits)
            .iter()
            .filter(|(_, at)| at.elapsed() < self.settings.draft_upload_delay)
            .map(|(draft, _)| *draft)
            .collect()
    }

    /// Returns how long until the earliest held draft becomes due for upload, or zero if
    /// one settled since the last [`forget_settled_drafts`](Self::forget_settled_drafts)
    /// call.
    pub fn next_draft_due(&self, account: AccountId) -> Option<Duration> {
        lock(&self.existing(account)?.draft_edits)
            .values()
            .map(|at| {
                self.settings
                    .draft_upload_delay
                    .saturating_sub(at.elapsed())
            })
            .min()
    }

    /// Prunes drafts whose upload delay has elapsed at the start of a background sync
    /// step so they upload in that step.
    pub fn forget_settled_drafts(&self, account: AccountId) {
        if let Some(state) = self.existing(account) {
            lock(&state.draft_edits)
                .retain(|_, at| at.elapsed() < self.settings.draft_upload_delay);
        }
    }

    /// Records completion of a full sync that started at `began` and notifies waiters.
    pub fn set_synced(&self, account: AccountId, began: Instant) {
        let state = self.account(account);
        // Sample `finished` before checking cutoffs (see `Cutoff::finished`).
        let finished = Instant::now();
        if self.full_sync_counts(&state, began) {
            *lock(&state.synced) = Some(finished);
        }
        state.synced_signal.notify_waiters();
    }

    /// Returns the signal notified whenever a full sync finishes (even if it found no
    /// changes or did not satisfy the latest request; see [`synced`](Self::synced)).
    pub fn synced_signal(&self, account: AccountId) -> Arc<Notify> {
        self.account(account).synced_signal.clone()
    }

    /// Returns when a valid full sync last completed (after startup, last system wake,
    /// and last explicit sync request).
    pub fn synced(&self, account: AccountId) -> Option<Instant> {
        let state = self.existing(account)?;
        let synced = *lock(&state.synced);
        synced.filter(|&at| self.full_sync_counts(&state, at))
    }

    /// Returns whether a full sync timestamp `at` is still valid (after the last system
    /// wake and after the last explicit sync request).
    fn full_sync_counts(&self, state: &AccountState, at: Instant) -> bool {
        self.since_woke(at) && state.asked.since(at)
    }

    /// Records that `folder` completed a full message-and-flag sync started at `began`.
    pub fn set_folder_synced(&self, account: AccountId, folder: FolderId, began: Instant) {
        if let Some(at) = self.woke.finished(began, Instant::now) {
            lock(&self.account(account).folders_synced).insert(folder, at);
        }
    }

    /// Returns when `folder` last completed a sync since startup and the last system wake.
    pub fn folder_synced(&self, account: AccountId, folder: FolderId) -> Option<Instant> {
        let synced = lock(&self.existing(account)?.folders_synced)
            .get(&folder)
            .copied();
        synced.filter(|&at| self.since_woke(at))
    }

    /// Records the result of a server attempt for `activity`, updates [`status`](Self::status),
    /// emits status change events, and returns consecutive failure counts. Ignores
    /// cancellations and missing-account/identity errors caused by removal.
    pub fn report<T>(
        &self,
        account: AccountId,
        activity: Activity,
        outcome: &Result<T>,
    ) -> Failures {
        let e = match outcome {
            Err(Error::Cancelled | Error::AccountNotFound(_) | Error::IdentityNotFound(_)) => {
                return Failures::default();
            }
            Err(e) => Some(e),
            Ok(_) => None,
        };
        let state = self.account(account);
        // Check `asked.since` under the status lock so concurrent requests cannot be marked
        // answered prematurely.
        let Recorded {
            changed,
            problem_changed,
            waited,
            failures,
        } = lock(&state.status).record(
            activity,
            e,
            |began| state.asked.since(began),
            |at| !self.since_woke(at),
        );
        // Log only when the user-visible problem state changes, not on every retry.
        if problem_changed {
            let identity = match activity {
                Activity::Send(identity, _) => Some(identity),
                Activity::Sync | Activity::SyncBegun(_) => None,
            };
            let identity = identity.map(tracing::field::display);
            match e {
                Some(e) => tracing::info!(%account, identity, error = %e,
                    failures = failures.in_a_row, "can't get through to the server"),
                None => tracing::info!(%account, identity, "getting through to the server again"),
            }
        }
        if changed {
            self.emit(Event::AccountStatusChanged { account });
        }
        // Wake background sync immediately once a waited-out login rejection or download
        // limit clears (see `wake`).
        if let (Activity::Sync | Activity::SyncBegun(_), true) = (activity, waited) {
            state.wake.notify_one();
        }
        failures
    }

    /// Clears stored send errors for a deleted identity.
    pub fn forget_identity(&self, account: AccountId, identity: IdentityId) {
        let Some(state) = self.existing(account) else {
            return;
        };
        let changed = lock(&state.status).forget_identity(identity);
        if changed {
            self.emit(Event::AccountStatusChanged { account });
        }
    }

    /// Returns the latest sync and send status for `account`.
    pub fn status(&self, account: AccountId) -> AccountStatus {
        let Some(state) = self.existing(account) else {
            return AccountStatus::default();
        };
        lock(&state.status).shown()
    }

    /// Returns a cancellation handle for `account` work that does not hold a permit.
    /// Acquire this before checking if the account or row exists so concurrent removal
    /// is never missed.
    pub fn cancellation(&self, account: AccountId) -> Cancellation {
        Cancellation::new(self.account(account).removed.subscribe(), account)
    }

    pub fn pool(&self, account: AccountId) -> Arc<Pool> {
        self.account(account).pool.clone()
    }

    pub fn search_slot(&self, account: AccountId) -> Arc<SearchSlot> {
        self.account(account).search.clone()
    }

    /// Marks `account` as removed, cancels running syncs and fetches, closes idle
    /// connections, and waits for any active sync permit holder to finish.
    pub async fn start_removal(&self, account: AccountId) -> OwnedMutexGuard<()> {
        let state = self.account(account);
        state.removed.send_replace(true);
        state.pool.close();
        // Active search sessions cancel via `Cancellation` and drop when released.
        state.search.close_idle();
        state.sync.lock().await
    }

    /// Removes the `AccountState` entry if [`start_removal`](Self::start_removal) found no
    /// account in the database, so a future account reusing the ID does not start removed.
    pub fn cancel_removal(&self, account: AccountId) {
        lock(&self.accounts).remove(&account);
    }

    /// Returns or initializes `AccountState` for `account`. Read-only status queries use
    /// [`existing`](Self::existing) instead so unknown IDs do not grow the map.
    fn account(&self, account: AccountId) -> Arc<AccountState> {
        lock(&self.accounts)
            .entry(account)
            .or_insert_with(|| {
                Arc::new(AccountState {
                    sync: AccountLock::default(),
                    send: AccountLock::default(),
                    removed: watch::Sender::new(false),
                    pool: Arc::new(Pool::new(
                        account,
                        self.settings.tuning.keepalive,
                        self.closing(),
                        self.woke.clone(),
                    )),
                    search: Arc::default(),
                    wake: Arc::default(),
                    resume: Arc::default(),
                    synced_signal: Arc::default(),
                    synced: Mutex::default(),
                    asked: Cutoff::default(),
                    folders_synced: Mutex::default(),
                    status: Mutex::new(Status::new()),
                    tokens: Arc::default(),
                    draft_edits: Mutex::default(),
                })
            })
            .clone()
    }

    /// Returns `account`'s state if already initialized (so queries stay read-only and
    /// never grow the map).
    fn existing(&self, account: AccountId) -> Option<Arc<AccountState>> {
        lock(&self.accounts).get(&account).cloned()
    }

    #[cfg(test)]
    pub fn tracked_accounts(&self) -> usize {
        lock(&self.accounts).len()
    }

    #[cfg(test)]
    pub fn tracked_draft_edits(&self, account: AccountId) -> usize {
        self.existing(account)
            .map_or(0, |state| lock(&state.draft_edits).len())
    }
}

#[cfg(test)]
mod tests {
    use std::task::Poll;

    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_lock_counts_a_call_once_it_is_queued_until_it_stops_waiting() {
        let lock = Arc::new(AccountLock::default());
        let waiting = || lock.waiting.load(Ordering::Acquire);
        let holder = lock.lock().await;
        assert_eq!(waiting(), 0, "taken at once: never waited");

        let queued = tokio::spawn({
            let lock = lock.clone();
            async move { lock.lock().await }
        });
        while waiting() == 0 {
            tokio::task::yield_now().await;
        }
        // Count only once queued; releasing `holder` hands the lock directly to `queued`.
        drop(holder);
        assert!(lock.mutex.try_lock().is_err());
        drop(queued.await.unwrap());
        assert_eq!(waiting(), 0);

        // Cancelling a waiter also decrements `waiting`.
        let holder = lock.lock().await;
        let given_up = tokio::spawn({
            let lock = lock.clone();
            async move { lock.lock().await }
        });
        while waiting() == 0 {
            tokio::task::yield_now().await;
        }
        given_up.abort();
        assert!(given_up.await.unwrap_err().is_cancelled());
        assert_eq!(waiting(), 0);
        drop(holder);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_call_out_of_budget_is_counted_once_it_is_queued() {
        let lock = Arc::new(AccountLock::default());
        let waiting = || lock.waiting.load(Ordering::Acquire);
        let holder = lock.lock().await;

        let queued = tokio::spawn({
            let lock = lock.clone();
            async move {
                // Exhaust the task's coop budget so a constrained lock would return Pending
                // before actually joining the mutex queue.
                poll_fn(|cx| {
                    while tokio::task::coop::has_budget_remaining() {
                        let coop = std::task::ready!(tokio::task::coop::poll_proceed(cx));
                        coop.made_progress();
                    }
                    Poll::Ready(())
                })
                .await;
                lock.lock().await
            }
        });
        // Single-threaded runtime: `queued` only polls while this task yields.
        while waiting() == 0 {
            tokio::task::yield_now().await;
        }
        drop(holder);
        assert!(
            lock.mutex.try_lock().is_err(),
            "counted before it was queued"
        );
        drop(queued.await.unwrap());
        assert_eq!(waiting(), 0);
    }
}
