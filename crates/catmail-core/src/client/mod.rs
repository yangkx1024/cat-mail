use std::collections::HashSet;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use catmail_store::Db;
use catmail_types::{
    Account, AccountAuth, AccountId, AccountOverview, AccountStatus, Address, Answer, AttachmentId,
    BackupManifest, ChangeReport, ConversationMessage, ConversationRow, DeleteMode, Draft,
    DraftAttachment, DraftAttachmentId, DraftChanges, DraftContent, DraftId, DraftSummary, Event,
    Flags, FlushReport, Folder, FolderId, FolderRole, FolderSyncReport, Forwarding, GatheredUnread,
    GcReport, Identity, IdentityId, ListQuery, Message, MessageId, MessageSummary, NewAccount,
    NewFile, NewIdentity, OAuthProvider, OutboxEntry, OutboxId, PasswordOf, PendingOp, PendingOpId,
    ReplayReport, SearchQuery, SyncReport, UnifiedFolder, UnifiedPart, special_folder,
};
use secrecy::SecretString;
use tokio::sync::broadcast;

use self::backup::{BackupOptions, StagedRestore};
use crate::body::images::RemoteImageStream;
use crate::drafts::address_book;
use crate::drafts::adopt::{ImportedDraft, Unfinished};
use crate::engine::Engine;
use crate::engine::runtime::Runtime;
use crate::html::RemoteImage;
use crate::oauth::{self, OAuthGrant, SignIn};
use crate::task::{Closing, lock};
use crate::{
    Config, DraftRevision, EditMark, Error, Result, SendPreview, Verify, accounts, body,
    body::images, drafts, search, send, sync, sync::folders, sync::ops,
};

pub mod backup;
mod builder;
#[cfg(test)]
pub(crate) mod fixtures;
mod rules;

pub use builder::MailClientBuilder;

/// Capacity of [`MailClient::subscribe`] channels before lagging receivers miss oldest
/// events and receive `RecvError::Lagged`.
pub(crate) const EVENT_CAPACITY: usize = 256;

/// Single entry point for frontends.
///
/// Cheap to clone; all clones share one engine, which closes once all clones drop or
/// [`shut_down`](MailClient::shut_down) is called.
#[derive(Clone)]
pub struct MailClient {
    shared: Arc<Shared>,
}

/// Shared state across [`MailClient`] clones.
///
/// Background runtime tasks hold only the inner `Engine` (never `Shared`) so they do not
/// keep the runtime alive on their own.
struct Shared {
    /// Declared first so the runtime shuts down before dropping the engine.
    rt: Runtime,
    /// Cleared by [`MailClient::shut_down`]; active tasks still hold their own `Arc<Engine>`.
    engine: Mutex<Option<Arc<Engine>>>,
    config: Config,
    /// See [`MailClient::restored`].
    restored: bool,
    /// Notifies when the engine and all in-flight tasks release storage.
    released: Closing,
}

impl MailClient {
    pub(crate) fn engine(&self) -> Result<Arc<Engine>> {
        lock(&self.shared.engine).clone().ok_or(Error::Closed)
    }

    /// Executes a read-only database query on the engine runtime's blocking pool.
    async fn read<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Db<'_>) -> catmail_store::Result<T> + Send + 'static,
    ) -> Result<T> {
        let storage = self.engine()?.storage();
        self.shared.rt.run_blocking(move || storage.read(f)).await
    }

    pub fn config(&self) -> &Config {
        &self.shared.config
    }

    /// Returns `true` if opening this client swapped in a backup staged by
    /// [`stage_restore`](Self::stage_restore), so a restarted frontend can report it.
    pub fn restored(&self) -> bool {
        self.shared.restored
    }

    /// Returns the engine's latest connectivity status for `id`.
    ///
    /// Changes emit [`Event::AccountStatusChanged`].
    pub fn account_status(&self, id: AccountId) -> AccountStatus {
        self.engine().map(|e| e.status(id)).unwrap_or_default()
    }

    /// Lists OAuth providers configured in this build for frontend sign-in options.
    pub fn oauth_providers(&self) -> Vec<OAuthProvider> {
        self.engine()
            .map(|engine| engine.oauth_providers())
            .unwrap_or_default()
    }

    /// Notifies the engine that the system just woke from sleep.
    ///
    /// Reconnects and runs due syncs and sends immediately instead of waiting out timers
    /// that paused during sleep (skipping accounts with rejected logins). The engine also
    /// detects sleep automatically within ~30 seconds, so frontends with OS wake events
    /// call this for instant recovery.
    pub fn resume(&self) {
        tracing::info!("the frontend says the computer woke; starting over on new connections");
        if let Ok(engine) = self.engine() {
            engine.resume();
        }
    }

    /// Returns the number of callers queued behind an active sync for `account` (used in
    /// tests that block a sync at the server).
    #[cfg(feature = "test-support")]
    pub fn sync_waiting(&self, account: AccountId) -> usize {
        self.engine().map_or(0, |e| e.sync_waiting(account))
    }

    /// Subscribes to engine change notifications.
    ///
    /// Lagging receivers receive `RecvError::Lagged` and should refresh their view;
    /// once the engine closes, receivers get `RecvError::Closed`.
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        match self.engine() {
            Ok(engine) => engine.subscribe(),
            // Return an already-closed receiver if the engine has shut down.
            Err(_) => broadcast::channel(1).1,
        }
    }

    /// Resolves once the engine closes (after all handles drop or
    /// [`shut_down`](Self::shut_down) runs) and all in-flight tasks finish.
    ///
    /// Does not retain a client handle, so callers can drop their handles and await it.
    pub fn closed(&self) -> impl Future<Output = ()> + Send + use<> {
        let mut released = self.shared.released.clone();
        async move { released.closed().await }
    }

    /// Shuts down the engine across all clones without waiting for every handle to drop.
    ///
    /// - On an owned runtime, aborts in-flight tasks and fails their calls with
    ///   [`Error::Closed`].
    /// - On a shared runtime, lets in-flight tasks finish as if the last handle dropped.
    /// - Subsequent calls fail with [`Error::Closed`]. Returns immediately; await
    ///   [`closed`](Self::closed) to wait for storage release.
    pub fn shut_down(&self) {
        let Some(engine) = lock(&self.shared.engine).take() else {
            return;
        };
        tracing::info!("shutting down the engine");
        // Drop the engine off the UI thread (closing SQLite may checkpoint) and outside
        // the runtime (which drops unstarted tasks during shutdown).
        let closing = std::thread::Builder::new()
            .name("catmail-close".into())
            .spawn(move || drop(engine));
        if let Err(e) = closing {
            // Fall back to dropping on the current thread if thread spawn fails.
            tracing::warn!(error = %e, "couldn't close the engine on a thread of its own");
        }
        self.shared.rt.shut_down();
    }

    pub async fn list_accounts(&self) -> Result<Vec<Account>> {
        self.read(|db| db.accounts().list()).await
    }

    /// Returns a consistent snapshot of all accounts with their identities, folders,
    /// draft counts, and outbox entries for sidebar rendering.
    ///
    /// Connectivity status is read separately via [`account_status`](Self::account_status).
    pub async fn overview(&self) -> Result<Vec<AccountOverview>> {
        self.read(|db| {
            let mut outbox = db.outbox().list(None)?;
            let stored = db.accounts().list()?;
            // Counting these reads through the messages, and only unified folders show them.
            let unified = UnifiedFolder::listed_for(stored.len());
            let mut accounts = Vec::new();
            for account in stored {
                let (own, rest) = outbox.into_iter().partition(|e| e.account_id == account.id);
                outbox = rest;
                let folders = db.folders().list(account.id)?;
                accounts.push(AccountOverview {
                    identities: db.identities().list(account.id)?,
                    drafts: db.drafts().count(account.id)?,
                    server_drafts: server_drafts(db, &folders)?,
                    gathered_unread: match unified {
                        true => gathered_unread(db, &folders)?,
                        false => GatheredUnread::default(),
                    },
                    folders,
                    outbox: own,
                    account,
                });
            }
            Ok(accounts)
        })
        .await
    }

    pub async fn get_account(&self, id: AccountId) -> Result<Option<Account>> {
        self.read(move |db| db.accounts().get(id)).await
    }

    pub async fn find_account_by_email(&self, email: &str) -> Result<Option<Account>> {
        let email = email.to_owned();
        self.read(move |db| db.accounts().find_by_email(&email))
            .await
    }

    /// Adds an account and stores its password in the keyring.
    ///
    /// - [`Verify::Login`]: Connects and authenticates to IMAP and SMTP before storing
    ///   anything, returning [`Error::AuthFailed`], [`Error::Unsupported`], network errors,
    ///   or [`Error::OutgoingServer`] (for SMTP) on failure. Records server limits (such
    ///   as message size), whether the server is Gmail (used to infer Sent auto-saving),
    ///   and search support, then keeps the IMAP session for syncing.
    /// - [`Verify::Skip`]: Stores the account without contacting servers; server
    ///   capabilities are discovered on the first [`sync_account`](Self::sync_account).
    pub async fn add_account(
        &self,
        mut new: NewAccount,
        password: SecretString,
        verify: Verify,
    ) -> Result<Account> {
        accounts::check_new_account(&mut new, &password)?;
        self.shared
            .rt
            .run(accounts::add_account(self.engine()?, new, password, verify))
            .await
    }

    /// Begins an OAuth browser sign-in flow for `provider` when adding an account.
    ///
    /// Open [`SignIn::url`] in a browser, then either wait for the local `127.0.0.1`
    /// callback via [`SignIn::finish`] or pass the redirected URL to [`SignIn::paste`].
    /// The resulting grant provides sendable addresses in [`OAuthGrant::addresses`].
    /// `login_hint` pre-fills the provider's login field. Fails with
    /// [`Error::NoOAuthClient`] if `provider` is absent from
    /// [`oauth_providers`](Self::oauth_providers).
    pub async fn oauth_sign_in(
        &self,
        provider: OAuthProvider,
        login_hint: Option<String>,
    ) -> Result<SignIn> {
        let engine = Arc::downgrade(&self.engine()?);
        SignIn::begin(engine, self.shared.rt.handle(), provider, login_hint, true).await
    }

    /// Starts an OAuth sign-in flow to [`reauthorize`](Self::reauthorize) an existing
    /// account, pre-filling its provider and login username.
    ///
    /// Fails with [`Error::InvalidInput`] for password-based accounts; otherwise behaves
    /// like [`oauth_sign_in`](Self::oauth_sign_in).
    pub async fn oauth_sign_in_again(&self, account: AccountId) -> Result<SignIn> {
        let found = self.read(move |db| db.accounts().get(account)).await?;
        let found = found.ok_or_else(|| Error::AccountNotFound(account.to_string()))?;
        let AccountAuth::OAuth(provider) = found.auth else {
            return Err(Error::InvalidInput(format!(
                "{} doesn't sign in with OAuth",
                found.email
            )));
        };
        let engine = Arc::downgrade(&self.engine()?);
        let hint = Some(found.username);
        SignIn::begin(engine, self.shared.rt.handle(), provider, hint, false).await
    }

    /// Adds an OAuth account from `grant` using the provider's servers, login username,
    /// display name, and `email` (defaulting to the first address in
    /// [`OAuthGrant::addresses`]).
    ///
    /// Stores the refresh token in the keyring and verifies with the grant's access token
    /// like [`add_account`](Self::add_account), returning [`Error::SignInRejected`] if the
    /// server rejects the token.
    pub async fn add_oauth_account(
        &self,
        grant: OAuthGrant,
        email: Option<String>,
        verify: Verify,
    ) -> Result<Account> {
        self.shared
            .rt
            .run(oauth::add_account(self.engine()?, grant, email, verify))
            .await
    }

    /// Updates an OAuth account's refresh token from `grant` after expiration or
    /// revocation ([`Error::Reauthorize`], [`ServerProblem::needs_sign_in`]), then
    /// resumes syncing and sending immediately.
    ///
    /// Fails with [`Error::InvalidInput`] if `grant` is for a different provider or login
    /// username.
    ///
    /// [`ServerProblem::needs_sign_in`]: catmail_types::ServerProblem::needs_sign_in
    pub async fn reauthorize(&self, account: AccountId, grant: OAuthGrant) -> Result<()> {
        self.shared
            .rt
            .run(oauth::reauthorize(self.engine()?, account, grant))
            .await
    }

    /// Replaces the stored password for a password-based account (after password change
    /// or [`Error::NoPassword`] following backup restore).
    ///
    /// With [`Verify::Login`], tests IMAP login before overwriting the keyring entry. On
    /// success, resumes syncing and sending immediately. Identities with separate logins
    /// keep their own passwords ([`set_identity_password`](Self::set_identity_password)).
    /// Fails with [`Error::InvalidInput`] for OAuth accounts.
    pub async fn set_account_password(
        &self,
        account: AccountId,
        password: SecretString,
        verify: Verify,
    ) -> Result<()> {
        accounts::check_password(&password)?;
        let engine = self.engine()?;
        let set = accounts::set_account_password(engine, account, password, verify);
        self.shared.rt.run(set).await
    }

    /// Replaces the stored password for a sending identity with its own SMTP login,
    /// optionally verifying SMTP login first (wrapping SMTP failures in
    /// [`Error::OutgoingServer`]), and retries postponed outbox sends immediately.
    ///
    /// Fails with [`Error::InvalidInput`] if the identity shares its account's login
    /// ([`Identity::own_login`]).
    pub async fn set_identity_password(
        &self,
        id: IdentityId,
        password: SecretString,
        verify: Verify,
    ) -> Result<()> {
        accounts::check_password(&password)?;
        let engine = self.engine()?;
        let set = accounts::set_identity_password(engine, id, password, verify);
        self.shared.rt.run(set).await
    }

    /// Updates the password for either an account ([`set_account_password`](Self::set_account_password))
    /// or an identity ([`set_identity_password`](Self::set_identity_password)).
    pub async fn set_password(
        &self,
        of: PasswordOf,
        password: SecretString,
        verify: Verify,
    ) -> Result<()> {
        match of {
            PasswordOf::Account(account) => {
                self.set_account_password(account, password, verify).await
            }
            PasswordOf::Identity(_, identity) => {
                self.set_identity_password(identity, password, verify).await
            }
        }
    }

    /// Lists `account`'s sending identities, default first then oldest first.
    pub async fn list_identities(&self, account: AccountId) -> Result<Vec<Identity>> {
        self.read(move |db| db.identities().list(account)).await
    }

    /// Finds the identity for `account` that sends as `email` (case-insensitive),
    /// preferring the default identity when multiple identities share an address.
    pub async fn identity_by_address(
        &self,
        account: AccountId,
        email: &str,
    ) -> Result<Option<IdentityId>> {
        let email = email.to_owned();
        self.read(move |db| db.identities().by_email(account, &email))
            .await
    }

    /// Adds a non-default sending identity with its own SMTP server and password.
    ///
    /// With [`Verify::Login`], tests SMTP login first (wrapping failures in
    /// [`Error::OutgoingServer`]) and records the server's `SIZE` limit, as in
    /// [`add_account`](Self::add_account).
    pub async fn add_identity(
        &self,
        account: AccountId,
        mut new: NewIdentity,
        password: SecretString,
        verify: Verify,
    ) -> Result<Identity> {
        accounts::check_new_identity(&mut new, &password)?;
        self.shared
            .rt
            .run(accounts::add_identity(
                self.engine()?,
                account,
                new,
                password,
                verify,
            ))
            .await
    }

    /// Sets `id` as its account's default sending identity for new drafts.
    pub async fn set_default_identity(&self, id: IdentityId) -> Result<()> {
        self.update_identity(id, move |db| {
            Ok(db.identities().set_default(id)?.map(|account| (account, 0)))
        })
        .await
    }

    /// Records whether `id`'s SMTP server saves sent mail automatically so the outbox
    /// skips `APPEND` to Sent; pass `None` to re-detect (see
    /// [`Identity::server_saves_sent`]).
    pub async fn set_identity_saves_sent(&self, id: IdentityId, saves: Option<bool>) -> Result<()> {
        self.update_identity(id, move |db| {
            Ok(db
                .identities()
                .set_saves_sent(id, saves)?
                .map(|account| (account, 0)))
        })
        .await
    }

    /// Changes the `From` display name for `id` (empty or `None` uses the bare email
    /// address).
    ///
    /// Re-uploads affected drafts to `Drafts`; already-queued outbox entries keep their
    /// built message.
    pub async fn set_identity_name(&self, id: IdentityId, name: Option<&str>) -> Result<()> {
        let name = drafts::clean_name(name);
        self.update_identity(id, move |db| db.set_identity_name(id, name.as_deref()))
            .await
    }

    /// Applies `change` to identity `id` on the blocking pool, returning
    /// [`Error::IdentityNotFound`] if missing.
    async fn update_identity(
        &self,
        id: IdentityId,
        change: impl FnOnce(&Db<'_>) -> catmail_store::Result<Option<(AccountId, usize)>>
        + Send
        + 'static,
    ) -> Result<()> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run_blocking(move || accounts::update_identity(&engine, id, change))
            .await
    }

    /// Removes sending identity `id` and its stored password, reassigning its drafts to the
    /// account's default identity.
    ///
    /// Fails with [`Error::Conflict`] if `id` is the default identity or has pending
    /// outbox entries.
    pub async fn remove_identity(&self, id: IdentityId) -> Result<()> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run_blocking(move || accounts::remove_identity(&engine, id))
            .await
    }

    /// Removes account `id`, all local cached data, and its stored passwords, cancelling
    /// any active sync first.
    pub async fn remove_account(&self, id: AccountId) -> Result<()> {
        self.shared
            .rt
            .run(accounts::remove_account(self.engine()?, id))
            .await
    }

    /// Syncs `id`'s folders and message headers with the server.
    ///
    /// Concurrent syncs interleave folder by folder and skip folders already completed since
    /// this call started. Progress commits per batch so interrupted syncs resume cleanly.
    /// Per-folder server refusals appear in [`FolderSyncReport`], while connection loss
    /// fails the call.
    pub async fn sync_account(&self, id: AccountId) -> Result<SyncReport> {
        self.shared
            .rt
            .run(sync::sync_account(self.engine()?, id))
            .await
    }

    /// Triggers an immediate background sync (queued changes first, then all folders) across
    /// every account without waiting for the next scheduled timer.
    ///
    /// Returns immediately; monitor progress via [`account_status`](Self::account_status)
    /// ([`syncing`](AccountStatus::syncing)). Skips accounts already syncing or waiting on
    /// rejected logins (see [`resume`](Self::resume)). Fails with
    /// [`Error::NoBackgroundSync`] if background sync is disabled; use
    /// [`sync_account`](Self::sync_account) instead.
    pub async fn sync_now(&self) -> Result<()> {
        self.ask_to_sync(None).await
    }

    /// Triggers a background sync like [`sync_now`](Self::sync_now) for the accounts whose
    /// last full sync finished longer than `max_age` ago, unless one that began since is still
    /// under way.
    ///
    /// Also skips accounts over their download limit, which only an explicit `sync_now`
    /// tries again early. Useful when opening a view that spans folders, where
    /// [`sync_folder`](Self::sync_folder) has no single folder to sync.
    pub async fn sync_if_older(&self, max_age: Duration) -> Result<()> {
        self.ask_to_sync(Some(max_age)).await
    }

    /// Asks background sync for a full sync of every account, or of those due one given
    /// `max_age` ([`Engine::sync_due`]).
    async fn ask_to_sync(&self, max_age: Option<Duration>) -> Result<()> {
        let engine = self.engine()?;
        if engine.settings().sync_in_background.is_none() {
            return Err(Error::NoBackgroundSync);
        }
        self.shared
            .rt
            .run(async move {
                for account in engine.read(|db| db.accounts().list()).await? {
                    if max_age.is_none_or(|age| engine.sync_due(account.id, age)) {
                        engine.ask_to_sync(account.id);
                    }
                }
                Ok(())
            })
            .await
    }

    /// Syncs `folder` (replaying queued local changes first) unless it completed a sync
    /// within `max_age`.
    ///
    /// Waits at most one folder step behind a running account sync. Returns `None` if the
    /// folder is already fresh enough or cannot hold messages, or if the account waits out a
    /// rejected login or download limit
    /// ([`ServerProblem::waited_out`](catmail_types::ServerProblem::waited_out)). Useful
    /// when opening folders other than `INBOX`, which background sync keeps current.
    pub async fn sync_folder(
        &self,
        folder: FolderId,
        max_age: Duration,
    ) -> Result<Option<FolderSyncReport>> {
        self.shared
            .rt
            .run(sync::sync_one(self.engine()?, folder, max_age))
            .await
    }

    /// Lists `account`'s folders with `INBOX` first.
    pub async fn list_folders(&self, account: AccountId) -> Result<Vec<Folder>> {
        self.read(move |db| db.folders().list(account)).await
    }

    pub async fn get_folder(&self, id: FolderId) -> Result<Option<Folder>> {
        self.read(move |db| db.folders().get(id)).await
    }

    /// Finds a folder by display name (such as `已发送`), server name (`&XfJT0ZAB-`), or
    /// `INBOX` (case-insensitive).
    pub async fn find_folder(&self, account: AccountId, name: &str) -> Result<Option<Folder>> {
        let name = name.to_owned();
        self.read(move |db| db.folders().find_by_name(account, &name))
            .await
    }

    /// Creates folder `name` (or Gmail label) under `parent` (top-level when `None`)
    /// directly on the server and updates local state, emitting [`Event::FoldersChanged`].
    ///
    /// `name` must be a single segment without the server's hierarchy delimiter (see
    /// [`Folder::delimiter`]).
    pub async fn create_folder(
        &self,
        account: AccountId,
        parent: Option<FolderId>,
        name: &str,
    ) -> Result<Folder> {
        self.shared
            .rt
            .run(folders::create(
                self.engine()?,
                account,
                parent,
                name.to_owned(),
            ))
            .await
    }

    /// Renames `folder` to `name` on the server (along with any child folders), keeping its
    /// messages and queued operations.
    ///
    /// Allowed only when [`can_change_folder`](crate::can_change_folder) permits; requires
    /// a server connection like [`create_folder`](Self::create_folder).
    pub async fn rename_folder(&self, folder: FolderId, name: &str) -> Result<Folder> {
        self.shared
            .rt
            .run(folders::rename(self.engine()?, folder, name.to_owned()))
            .await
    }

    /// Permanently deletes `folder`, its child folders, and their messages on the server
    /// (or removes the label on Gmail without deleting messages).
    ///
    /// Replays queued operations first so messages moved out are preserved; if replay fails,
    /// deletes nothing. Allowed only when [`can_change_folder`](crate::can_change_folder)
    /// permits.
    pub async fn delete_folder(&self, folder: FolderId) -> Result<()> {
        self.shared
            .rt
            .run(folders::delete(self.engine()?, folder))
            .await
    }

    /// Lists a page of messages in `folder` matching `query`, newest first.
    pub async fn list_messages(
        &self,
        folder: FolderId,
        query: ListQuery,
    ) -> Result<Vec<MessageSummary>> {
        self.read(move |db| db.messages().list(folder, &query))
            .await
    }

    /// Lists a page of `folder` like [`list_messages`](Self::list_messages), with a row for
    /// each conversation instead of each message: the newest message of it that the folder
    /// holds and the filter lets through, standing for the others the folder holds. Pages
    /// follow these rows.
    pub async fn list_conversations(
        &self,
        folder: FolderId,
        query: ListQuery,
    ) -> Result<Vec<ConversationRow>> {
        self.read(move |db| db.messages().list_conversations(folder, &query))
            .await
    }

    /// Lists a merged page of `INBOX` messages across `accounts` (or all accounts when
    /// `None`), paged like [`list_messages`](Self::list_messages).
    pub async fn list_inboxes(
        &self,
        accounts: Option<Vec<AccountId>>,
        query: ListQuery,
    ) -> Result<Vec<MessageSummary>> {
        self.read(move |db| {
            let inboxes = special_folders(db, FolderRole::Inbox)?;
            let listed = (inboxes.iter())
                .filter(|f| accounts.as_ref().is_none_or(|a| a.contains(&f.account_id)))
                .map(UnifiedPart::Folder);
            db.messages().list_merged(listed, &query)
        })
        .await
    }

    /// Lists a merged page of what `folder` lists of every account
    /// ([`UnifiedFolder::parts_in`]), paged like [`list_messages`](Self::list_messages).
    pub async fn list_unified(
        &self,
        folder: UnifiedFolder,
        query: ListQuery,
    ) -> Result<Vec<MessageSummary>> {
        self.read(move |db| {
            let accounts = folders_by_account(db)?;
            let listed = accounts.iter().flat_map(|folders| folder.parts_in(folders));
            db.messages().list_merged(listed, &query)
        })
        .await
    }

    /// Lists a merged page of what [`list_unified`](Self::list_unified) lists, with a row
    /// for each conversation as in [`list_conversations`](Self::list_conversations): a row
    /// stands for what its account's part of `folder` holds of the conversation.
    pub async fn list_unified_conversations(
        &self,
        folder: UnifiedFolder,
        query: ListQuery,
    ) -> Result<Vec<ConversationRow>> {
        self.read(move |db| {
            let accounts = folders_by_account(db)?;
            let listed = accounts.iter().flat_map(|folders| folder.parts_in(folders));
            db.messages().list_merged_conversations(listed, &query)
        })
        .await
    }

    /// Returns message summaries without bodies for existing IDs in `messages` in
    /// arbitrary order.
    pub async fn message_summaries(&self, messages: Vec<MessageId>) -> Result<Vec<MessageSummary>> {
        self.read(move |db| db.messages().summaries(&messages))
            .await
    }

    /// Returns the stored messages of `message`'s conversation, itself included, oldest
    /// first: every row of its account that belongs with it, in whichever folder (a reply
    /// in Sent, a copy in another folder, what is in Trash). Empty if `message` is gone.
    ///
    /// Read it again after a change to any of the account's folders: a message arriving
    /// anywhere can join the conversation. (A list grouping rows by
    /// [`MessageSummary::thread_id`] needs no such rule: when rows of its folder move to
    /// another conversation, [`Event::MessagesChanged`] names that folder.)
    pub async fn conversation(&self, message: MessageId) -> Result<Vec<ConversationMessage>> {
        self.read(move |db| db.messages().conversation(message))
            .await
    }

    /// Returns the locally cached message (`body` is `None` until downloaded, and retains
    /// older render output until [`download_message`](Self::download_message) rebuilds it).
    pub async fn get_message(&self, id: MessageId) -> Result<Option<Message>> {
        self.read(move |db| db.messages().get(id)).await
    }

    /// Filters `messages` (typically from [`Event::NewMail`]) to those still unread in
    /// their account's `INBOX`, newest first, for user notifications.
    pub async fn unread_in_inbox(&self, messages: Vec<MessageId>) -> Result<Vec<MessageSummary>> {
        self.read(move |db| db.messages().unread_in_inbox(&messages, &inbox_ids(db)?))
            .await
    }

    /// Returns the total unread count across all accounts' `INBOX` folders (or `INBOX`
    /// labels on Gmail).
    pub async fn count_unread_in_inboxes(&self) -> Result<u32> {
        self.read(move |db| {
            let inboxes = special_folders(db, FolderRole::Inbox)?;
            Ok(inboxes.iter().map(|f| f.unread_count).sum())
        })
        .await
    }

    /// Returns `id` with its body, downloading it via `BODY.PEEK` if needed (leaving it
    /// unread on the server).
    ///
    /// Fails with [`Error::OutOfSync`] if the server no longer holds the synced message.
    pub async fn download_message(&self, id: MessageId) -> Result<Message> {
        self.shared
            .rt
            .run(body::download_message(self.engine()?, id))
            .await
    }

    /// Returns the decoded bytes of attachment or inline part `id`, downloading it first
    /// if needed.
    pub async fn attachment_content(&self, id: AttachmentId) -> Result<Vec<u8>> {
        self.shared
            .rt
            .run(body::attachment_content(self.engine()?, id))
            .await
    }

    /// Fetches remote `http`/`https` images referenced by message HTML when requested by the
    /// user (never called automatically, as fetching reveals message reads to senders).
    ///
    /// - Cached images yield immediately without network requests.
    /// - Uncached images (up to 200 URLs) are fetched concurrently without cookies or
    ///   referrers (30s / 10 MiB limit each) and cached.
    /// - Dropping the returned [`RemoteImageStream`] cancels remaining fetches. Fails only
    ///   if HTTP client initialization fails.
    pub async fn fetch_remote_images(&self, urls: Vec<String>) -> Result<RemoteImageStream> {
        let engine = self.engine()?;
        let fetcher = {
            let engine = engine.clone();
            self.shared
                .rt
                .run(async move { engine.image_fetcher() })
                .await?
        };
        Ok(images::fetch(
            &self.shared.rt,
            fetcher,
            engine.storage(),
            urls,
        ))
    }

    /// Returns cached remote images from `urls` without making network requests, allowing
    /// previously approved images to display immediately.
    pub async fn cached_remote_images(
        &self,
        urls: Vec<String>,
    ) -> Result<Vec<(String, RemoteImage)>> {
        let storage = self.engine()?.storage();
        self.shared
            .rt
            .run_blocking(move || Ok(storage.cached_images(&urls)))
            .await
    }

    /// Returns disk usage in bytes of the remote image cache (LRU-capped at 256 MiB).
    pub async fn image_cache_size(&self) -> Result<u64> {
        let storage = self.engine()?.storage();
        self.shared
            .rt
            .run_blocking(move || storage.image_cache_size())
            .await
    }

    /// Clears all cached remote images and returns the number of bytes freed.
    pub async fn clear_image_cache(&self) -> Result<u64> {
        let storage = self.engine()?.storage();
        self.shared
            .rt
            .run_blocking(move || storage.clear_images())
            .await
    }

    /// Returns the raw RFC 5322 message bytes (`.eml`), downloading them first if needed.
    pub async fn raw_message(&self, id: MessageId) -> Result<Vec<u8>> {
        self.shared
            .rt
            .run(body::raw_message(self.engine()?, id))
            .await
    }

    /// Adds `add` and clears `remove` flags (`\Seen`, `\Flagged`, `\Answered`) on
    /// `messages`.
    ///
    /// Updates local state immediately and replays to the server on the next sync,
    /// [`replay_pending`](Self::replay_pending), or promptly under
    /// [`sync_in_background`](MailClientBuilder::sync_in_background); server refusals roll
    /// back the change. Fails atomically if any message is missing and returns a
    /// [`ChangeReport`].
    pub async fn set_flags(
        &self,
        messages: Vec<MessageId>,
        add: Flags,
        remove: Flags,
    ) -> Result<ChangeReport> {
        self.shared
            .rt
            .run(ops::set_flags(self.engine()?, messages, add, remove))
            .await
    }

    /// Moves `messages` from `shown_in` (`None` for search results) to `to`.
    ///
    /// Follows [`MovePlan::of`]: standard accounts move messages to `to`, while Gmail moves
    /// between labels swap `shown_in` for `to` (moving only for Trash and Spam). Updates
    /// local state immediately and queues server replay as in
    /// [`set_flags`](Self::set_flags).
    ///
    /// [`MovePlan::of`]: catmail_types::MovePlan::of
    pub async fn move_messages(
        &self,
        messages: Vec<MessageId>,
        shown_in: Option<FolderId>,
        to: FolderId,
    ) -> Result<ChangeReport> {
        self.shared
            .rt
            .run(ops::move_messages(self.engine()?, messages, shown_in, to))
            .await
    }

    /// Archives `messages` per [`MovePlan::archive`] (moves to Archive on standard accounts,
    /// or removes `\Inbox` on Gmail).
    ///
    /// Fails atomically if any affected standard account lacks an Archive folder. Queues
    /// server replay as in [`set_flags`](Self::set_flags).
    ///
    /// [`MovePlan::archive`]: catmail_types::MovePlan::archive
    pub async fn archive_messages(&self, messages: Vec<MessageId>) -> Result<ChangeReport> {
        self.shared
            .rt
            .run(ops::archive_messages(self.engine()?, messages))
            .await
    }

    /// Applies Gmail labels `add` and removes `remove` on `messages` (excluding Starred,
    /// which maps to `\Flagged`).
    ///
    /// Adding `INBOX` to a message in Trash or Spam moves it back to `INBOX`. Queues server
    /// replay as in [`set_flags`](Self::set_flags).
    pub async fn label_messages(
        &self,
        messages: Vec<MessageId>,
        add: Vec<FolderId>,
        remove: Vec<FolderId>,
    ) -> Result<ChangeReport> {
        self.shared
            .rt
            .run(ops::label_messages(self.engine()?, messages, add, remove))
            .await
    }

    /// Moves `messages` to Trash or permanently deletes them according to `mode` in a
    /// single operation across accounts.
    ///
    /// Use [`DeleteOutcome`] beforehand to inspect which messages will be permanently
    /// deleted. Queues server replay as in [`set_flags`](Self::set_flags).
    ///
    /// [`DeleteOutcome`]: catmail_types::DeleteOutcome
    pub async fn delete_messages(
        &self,
        messages: Vec<MessageId>,
        mode: DeleteMode,
    ) -> Result<ChangeReport> {
        self.shared
            .rt
            .run(ops::delete_messages(self.engine()?, messages, mode))
            .await
    }

    /// Replays `account`'s queued operations and uploads modified drafts without syncing.
    ///
    /// Waits for any active sync of `account` first. Mid-replay errors (unreachable server
    /// or lost connection) leave remaining ops queued and appear in `ReplayReport::error`
    /// alongside counts already processed. Fails if the account is removed or the queue
    /// cannot be read.
    pub async fn replay_pending(&self, account: AccountId) -> Result<ReplayReport> {
        self.shared
            .rt
            .run(ops::replay_account(self.engine()?, account))
            .await
    }

    /// Lists queued, failed, and conflicting operations oldest first for `account` (or all
    /// accounts when `None`).
    pub async fn list_pending(&self, account: Option<AccountId>) -> Result<Vec<PendingOp>> {
        self.shared.rt.run(ops::list(self.engine()?, account)).await
    }

    /// Clears and returns all settled (failed or conflicting) operations for `account` (or
    /// all accounts when `None`) so the UI can report them once.
    pub async fn dismiss_settled(&self, account: Option<AccountId>) -> Result<Vec<PendingOp>> {
        self.shared
            .rt
            .run(ops::dismiss_settled(self.engine()?, account))
            .await
    }

    /// Clears a single failed or conflicting operation; queued operations cannot be
    /// dismissed.
    pub async fn dismiss_pending(&self, id: PendingOpId) -> Result<()> {
        self.shared.rt.run(ops::dismiss(self.engine()?, id)).await
    }

    /// Searches subjects, addresses, and downloaded bodies locally, newest first.
    ///
    /// Includes server matches passed via `query.found_on_server` from
    /// [`search_server`](Self::search_server).
    pub async fn search(&self, query: SearchQuery) -> Result<Vec<MessageSummary>> {
        self.read(move |db| db.messages().search(&query)).await
    }

    /// Returns the addresses to suggest as recipients, best first: those the user wrote to, then
    /// the others in recent mail (Junk and Trash aside) and their own. Reads local data only.
    pub async fn address_book(&self) -> Result<Vec<Address>> {
        self.read(address_book::read).await
    }

    /// Searches servers for `query`'s text across `query.accounts` (or all accounts when
    /// `None`) and `query.folder`, returning IDs of matching messages without downloaded
    /// bodies.
    ///
    /// Pass the returned IDs in `query.found_on_server` to [`search`](Self::search).
    /// Searches folders sequentially, which may take time; unreachable or incapable
    /// servers return no matches without failing. Dropping the future stops the search
    /// after the current command and frees the search connection.
    pub async fn search_server(&self, query: SearchQuery) -> Result<Vec<MessageId>> {
        let engine = self.engine()?;
        let abandoned = search::Abandoned::default();
        let _abandon = abandoned.on_drop();
        self.shared
            .rt
            .run(search::on_servers(engine, query, abandoned))
            .await
    }

    /// Pre-connects search sessions for `account` (or all accounts when `None`) so an
    /// upcoming [`search_server`](Self::search_server) avoids login latency (for example,
    /// when focusing a search box).
    ///
    /// Skips accounts that already have an active search connection or cannot search text.
    /// Connection errors are logged rather than returned; idle connections close after a
    /// timeout.
    pub async fn connect_for_search(&self, account: Option<AccountId>) -> Result<()> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(search::connect_ahead(engine, account))
            .await
    }

    /// Creates a draft on `account` using identity `from` (default identity when `None`).
    ///
    /// - Validates recipient and sender addresses as required for sending.
    /// - Draft changes sync to `Drafts` on the next sync,
    ///   [`replay_pending`](Self::replay_pending), or automatically under
    ///   [`sync_in_background`](MailClientBuilder::sync_in_background).
    /// - Attaches `files` atomically like [`attach_file`](Self::attach_file); if any file
    ///   fails ([`Error::Attach`]), no draft is created. Byte-slice attachments require a
    ///   bare filename without path separators.
    pub async fn create_draft(
        &self,
        account: AccountId,
        from: Option<IdentityId>,
        content: DraftContent,
        files: Vec<NewFile>,
    ) -> Result<Draft> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(async move { drafts::create(&engine, account, from, content, files).await })
            .await
    }

    /// Creates a reply draft to `message` addressed to its sender (or `Reply-To`), plus all
    /// other recipients when `all` is true.
    ///
    /// - Quotes and threads the original message ([`DraftContent::quote`]) below `text`.
    /// - Uses `from` if provided, otherwise matches the address the message came from or
    ///   was sent to ([`identity_by_address`]), falling back to the account default.
    /// - Downloads the message body and displayed quote images if needed (skipping images
    ///   that fail or exceed attachment limits) and attaches `files` as in
    ///   [`create_draft`](Self::create_draft).
    ///
    /// [`identity_by_address`]: Self::identity_by_address
    pub async fn reply(
        &self,
        message: MessageId,
        all: bool,
        from: Option<IdentityId>,
        text: String,
        files: Vec<NewFile>,
    ) -> Result<Draft> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(async move { drafts::reply(&engine, message, all, from, text, files).await })
            .await
    }

    /// Returns `true` if [`reply`](Self::reply) with `all = true` adds recipients beyond
    /// the sender or `Reply-To`, reading headers only without downloading the body.
    pub async fn can_reply_all(&self, message: MessageId) -> Result<bool> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(async move { drafts::can_reply_all(&engine, message).await })
            .await
    }

    /// Creates a forward draft for `message` addressed to `forwarding` recipients (empty
    /// with [`Forwarding::default`]).
    ///
    /// - Sets `Fwd:` subject, quotes headers and body ([`DraftContent::quote`]) below
    ///   `forwarding.text`, and copies original attachments and displayed images.
    /// - Downloads the body and attachments first if needed; fails atomically if an
    ///   attachment fails, while unreachable images are omitted as in
    ///   [`reply`](Self::reply).
    /// - Uses `from` (default identity when `None`) and attaches `files` as in
    ///   [`create_draft`](Self::create_draft).
    pub async fn forward(
        &self,
        message: MessageId,
        from: Option<IdentityId>,
        forwarding: Forwarding,
        files: Vec<NewFile>,
    ) -> Result<Draft> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(async move { drafts::forward(&engine, message, from, forwarding, files).await })
            .await
    }

    /// Estimates the server download size in bytes needed to build `answer`
    /// ([`reply`](Self::reply) or [`forward`](Self::forward)), returning `0` if already
    /// cached locally.
    pub async fn answer_download_size(&self, message: MessageId, answer: Answer) -> Result<u64> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(async move { drafts::download_size(&engine, message, answer).await })
            .await
    }

    /// Updates draft fields and/or its sending identity (from
    /// [`draft_senders`](Self::draft_senders)).
    ///
    /// Switching to an identity on another account moves the draft and its server copy.
    /// If the current identity was deleted concurrently, falls back to the account default.
    /// Fails with [`Error::Conflict`] while queued in the outbox or open in an editor
    /// ([`edit_draft`](Self::edit_draft)), or [`Error::InvalidInput`] if moving a reply
    /// to another account.
    pub async fn update_draft(&self, id: DraftId, changes: DraftChanges) -> Result<Draft> {
        self.update_as(id, changes, None).await
    }

    /// Updates `id`, allowing edits when `editor` matches the active [`DraftEditor`].
    async fn update_as(
        &self,
        id: DraftId,
        changes: DraftChanges,
        editor: Option<DraftId>,
    ) -> Result<Draft> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(async move { drafts::update(&engine, id, changes, editor).await })
            .await
    }

    /// Opens draft `id` for exclusive editing, returning a [`DraftEditor`], an [`EditMark`]
    /// lock guard, and the current [`Draft`].
    ///
    /// While `EditMark` is held, non-editor mutations ([`update_draft`](Self::update_draft),
    /// [`attach_file`](Self::attach_file),
    /// [`remove_draft_attachment`](Self::remove_draft_attachment)) fail with
    /// [`Error::Conflict`] so background callers cannot overwrite or alter what the user
    /// sees.
    pub async fn edit_draft(&self, id: DraftId) -> Result<(DraftEditor, EditMark, Draft)> {
        let engine = self.engine()?;
        let (mark, draft) = self
            .shared
            .rt
            .run(async move { drafts::open(&engine, id).await })
            .await?;
        let editor = DraftEditor {
            client: self.clone(),
            draft: id,
        };
        Ok((editor, mark, draft))
    }

    /// Lists valid sending identities for draft `id` (every account's identities, default
    /// first, or only the original account's identities for a reply).
    pub async fn draft_senders(&self, id: DraftId) -> Result<Vec<Identity>> {
        let senders = self.read(move |db| db.drafts().senders(id)).await?;
        // Every account always has a default identity, so empty means missing draft.
        if senders.is_empty() {
            return Err(Error::DraftNotFound(id));
        }
        Ok(senders)
    }

    pub async fn get_draft(&self, id: DraftId) -> Result<Option<Draft>> {
        self.read(move |db| db.drafts().get(id)).await
    }

    /// Lists editable drafts of `account` (or all accounts when `None`) most recently
    /// modified first, without body HTML (use [`get_draft`](Self::get_draft) for full
    /// content, or [`list_outbox`](Self::list_outbox) for queued sends).
    pub async fn list_drafts(&self, account: Option<AccountId>) -> Result<Vec<DraftSummary>> {
        self.read(move |db| db.drafts().list(account)).await
    }

    /// Lists the drafts of `account` (or all accounts when `None`) written in other clients,
    /// newest first: the messages in the server Drafts folder that aren't copies of local
    /// drafts (`Drafts::copies`).
    pub async fn list_server_drafts(
        &self,
        account: Option<AccountId>,
    ) -> Result<Vec<MessageSummary>> {
        self.read(move |db| {
            let mut folders = special_folders(db, FolderRole::Drafts)?;
            folders.retain(|f| account.is_none_or(|id| id == f.account_id));
            let mut copies = HashSet::new();
            for folder in &folders {
                copies.extend(db.drafts().copies(folder)?);
            }
            let parts = folders.iter().map(UnifiedPart::Folder);
            let mut listed = (db.messages()).list_merged(parts, &ListQuery::new(u32::MAX))?;
            listed.retain(|m| !copies.contains(&m.id));
            Ok(listed)
        })
        .await
    }

    /// Makes a local draft of `message`, a draft another client left in the account's
    /// `Drafts` folder, to edit it: with its recipients (`Bcc` too), threading headers,
    /// formatted body, inline images and attachments. Asked again for the same message, it
    /// returns the draft made before.
    ///
    /// Nothing changes on the server until the draft does: `message` stays there as the
    /// draft's copy. The first change is uploaded like any other draft's, and `message` is
    /// deleted after that; a draft deleted unchanged leaves it as it was. Fails if `message`
    /// isn't in a `Drafts` folder or is a copy of a local draft.
    ///
    /// A recipient that isn't written out in full (`To: bob`) is not in the draft, which
    /// holds addresses only: see [`unfinished_recipients`](Self::unfinished_recipients).
    pub async fn import_server_draft(&self, message: MessageId) -> Result<ImportedDraft> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(async move { drafts::adopt::import_server_draft(&engine, message).await })
            .await
    }

    /// Returns the recipients draft `id` doesn't hold because they aren't addresses yet:
    /// those of the message it was taken from
    /// ([`import_server_draft`](Self::import_server_draft)), for as long as the draft is
    /// as it was taken. Empty for any other draft, and once the draft has changed.
    ///
    /// Whoever shows the draft to be written on puts them where recipients are typed: a
    /// change made without them replaces the message, and they are gone. Downloads the
    /// message if it isn't stored any more.
    pub async fn unfinished_recipients(&self, id: DraftId) -> Result<Unfinished> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(async move { drafts::adopt::unfinished_recipients(&engine, id).await })
            .await
    }

    /// Counts what [`list_drafts`](Self::list_drafts) and
    /// [`list_server_drafts`](Self::list_server_drafts) return together.
    pub async fn count_drafts(&self, account: AccountId) -> Result<usize> {
        self.read(move |db| {
            let folders = db.folders().list(account)?;
            Ok(db.drafts().count(account)? + server_drafts(db, &folders)?)
        })
        .await
    }

    /// Deletes draft `id` locally and queues deletion of its server copy.
    pub async fn delete_draft(&self, id: DraftId) -> Result<()> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(async move { drafts::delete(&engine, id).await })
            .await
    }

    /// Copies `file` into the blob store and attaches it to `draft` (subsequent changes or
    /// deletions of the source file do not affect the draft).
    ///
    /// Fails with [`Error::Conflict`] while `draft` is open in an editor
    /// ([`edit_draft`](Self::edit_draft)).
    pub async fn attach_file(
        &self,
        draft: DraftId,
        file: impl Into<NewFile>,
    ) -> Result<DraftAttachment> {
        Ok(self.attach_as(draft, file.into(), None, false).await?.0)
    }

    async fn attach_as(
        &self,
        draft: DraftId,
        file: NewFile,
        editor: Option<DraftId>,
        inline: bool,
    ) -> Result<(DraftAttachment, PathBuf)> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(async move { drafts::attach_file(&engine, draft, file, editor, inline).await })
            .await
    }

    /// Removes attachment `id` and returns the updated draft.
    ///
    /// Fails with [`Error::Conflict`] while the draft is open in an editor
    /// ([`edit_draft`](Self::edit_draft)).
    pub async fn remove_draft_attachment(&self, id: DraftAttachmentId) -> Result<Draft> {
        self.remove_attachment_as(id, None).await
    }

    async fn remove_attachment_as(
        &self,
        id: DraftAttachmentId,
        editor: Option<DraftId>,
    ) -> Result<Draft> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(async move { drafts::remove_attachment(&engine, id, editor).await })
            .await
    }

    /// Queues draft `id` in the outbox, freezing its built MIME message and locking the
    /// draft until sent or cancelled.
    ///
    /// Sends automatically if [`MailClientBuilder::send_in_background`] is enabled;
    /// otherwise call [`flush_outbox`](Self::flush_outbox). Fails with [`Error::Conflict`]
    /// while open in an editor ([`edit_draft`](Self::edit_draft)).
    pub async fn send_draft(&self, id: DraftId) -> Result<OutboxEntry> {
        self.send_as(id, None, None).await
    }

    /// Queues `id` for sending, bypassing the edit lock for `editor` (see [`DraftEditor`]).
    async fn send_as(
        &self,
        id: DraftId,
        editor: Option<DraftId>,
        previewed: Option<DraftRevision>,
    ) -> Result<OutboxEntry> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(async move { send::queue_draft(&engine, id, editor, previewed).await })
            .await
    }

    /// Returns a [`SendPreview`] of how [`send_draft`](Self::send_draft) would send `id`
    /// so a user can confirm before [`send_previewed`](Self::send_previewed).
    ///
    /// Enforces the same validation and [`Error::Conflict`] checks as `send_draft`.
    pub async fn preview_send(&self, id: DraftId) -> Result<SendPreview> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(async move { send::preview(&engine, id).await })
            .await
    }

    /// Queues `id` like [`send_draft`](Self::send_draft), failing with [`Error::Conflict`]
    /// if the draft changed since `revision` from [`preview_send`](Self::preview_send).
    pub async fn send_previewed(
        &self,
        id: DraftId,
        revision: DraftRevision,
    ) -> Result<OutboxEntry> {
        self.send_as(id, None, Some(revision)).await
    }

    /// Lists active outbox entries oldest first for `account` (or all accounts when `None`).
    pub async fn list_outbox(&self, account: Option<AccountId>) -> Result<Vec<OutboxEntry>> {
        self.read(move |db| db.outbox().list(account)).await
    }

    /// Flushes `account`'s outbox immediately without waiting for backoff timers, pausing
    /// any background outbox worker first.
    ///
    /// Returns updated entries and per-identity connection errors in [`FlushReport`] rather
    /// than failing on SMTP connectivity errors.
    pub async fn flush_outbox(&self, account: AccountId) -> Result<FlushReport> {
        self.shared
            .rt
            .run(send::flush(self.engine()?, account, false))
            .await
    }

    /// Schedules an immediate retry for a failed or `unknown` send, or for saving an
    /// accepted message to Sent (retrying an `unknown` entry risks duplicate delivery).
    pub async fn retry_outbox(&self, id: OutboxId) -> Result<OutboxEntry> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(async move { send::retry(&engine, id).await })
            .await
    }

    /// Marks an `unknown` outbox entry as delivered after user confirmation so it only
    /// saves to Sent without resending.
    pub async fn mark_outbox_sent(&self, id: OutboxId) -> Result<OutboxEntry> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(async move { send::mark_sent(&engine, id).await })
            .await
    }

    /// Cancels outbox entry `id` and returns its state prior to removal.
    ///
    /// Queued entries withdraw immediately; in-flight attempts finish first so the action
    /// matches their outcome. Unsent drafts become editable again, while sent entries only
    /// abandon saving to Sent.
    pub async fn cancel_outbox(&self, id: OutboxId) -> Result<OutboxEntry> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(async move { send::cancel(&engine, id).await })
            .await
    }

    /// Deletes unreferenced body and attachment blobs older than the GC grace period; safe
    /// to call at any time.
    pub async fn collect_garbage(&self) -> Result<GcReport> {
        let storage = self.engine()?.storage();
        self.shared
            .rt
            .run_blocking(move || storage.collect_garbage())
            .await
    }

    /// Writes a backup of local state (accounts, identities, rules, blocked senders,
    /// drafts, outbox, and optional config files) to `dest`.
    ///
    /// - Include cached mail with [`BackupScope::Full`](crate::BackupScope::Full) (archive
    ///   size roughly matches the data directory); otherwise sync restores mail later.
    /// - Passwords are included only when `options` provides an encryption passphrase; OAuth
    ///   grants are never exported.
    /// - Runs concurrently with normal engine work. Fails with [`Error::AlreadyExists`] if
    ///   `dest` exists without overwrite enabled, or [`Error::Cancelled`] via `job`
    ///   (leaving no output file).
    pub async fn back_up(
        &self,
        dest: impl Into<PathBuf>,
        options: BackupOptions,
        job: backup::Job,
    ) -> Result<BackupManifest> {
        let storage = self.engine()?.storage();
        let dest = dest.into();
        self.shared
            .rt
            .run_blocking(move || backup::back_up(&storage, &dest, &options, &job))
            .await
    }

    /// Reads and verifies `file`, staging it to replace the data directory the next time an
    /// engine opens (typically after restarting the app).
    ///
    /// - Fails with [`Error::Backup`] if invalid, leaving current data intact.
    /// - Restored queued outbox entries become
    ///   [`OutboxStatus::Unknown`](crate::OutboxStatus::Unknown) so they do not resend
    ///   automatically. Accounts missing keyring credentials report auth failures until
    ///   re-entered ([`set_account_password`](Self::set_account_password),
    ///   [`oauth_sign_in_again`](Self::oauth_sign_in_again)).
    /// - Encrypted backups ([`backup::is_encrypted`]) take `key` from [`backup::unlock`];
    ///   extracted passwords are stored in dedicated keyring entries and cleaned up if the
    ///   restore is discarded.
    /// - Caller applies returned config files via [`StagedRestore::write_config`].
    /// - `job` tracks progress and cancels with [`Error::Cancelled`] before staging
    ///   completes.
    pub async fn stage_restore(
        &self,
        file: impl Into<PathBuf>,
        key: Option<backup::Key>,
        job: backup::Job,
    ) -> Result<StagedRestore> {
        let storage = self.engine()?.storage();
        let file = file.into();
        self.shared
            .rt
            .run_blocking(move || {
                let _one = storage.staging();
                let to = backup::Staging {
                    dir: &storage.config().restore_dir(),
                    local: Some(storage.read(|db| db.secret_uses())?),
                    secrets: Some(storage.secrets()),
                    job: &job,
                };
                backup::stage(&file, key.as_ref(), to)
            })
            .await
    }

    /// Writes `contents` to a user-only temporary file in [`Config::handoff_dir`] for an
    /// external program (such as a browser) and returns its path.
    ///
    /// Files remain readable after return and are cleaned up on next engine open or after
    /// 10 minutes on subsequent hand-offs.
    pub async fn hand_off(&self, extension: &str, contents: Vec<u8>) -> Result<PathBuf> {
        let engine = self.engine()?;
        let dir = self.config().handoff_dir();
        let suffix = format!(".{extension}");
        self.shared
            .rt
            .run_blocking(move || {
                // Keep the engine (and its data directory lock) alive while writing.
                let _engine = engine;
                builder::remove_old_files(&dir, builder::KEEP_HANDED_OFF);
                let mut file = tempfile::Builder::new()
                    .prefix("catmail-")
                    .suffix(&suffix)
                    .tempfile_in(&dir)?;
                file.write_all(&contents)?;
                let (_, path) = file.keep().map_err(|e| e.error)?;
                Ok(path)
            })
            .await
    }

    /// Like [`hand_off`](Self::hand_off), but keeps `filename` (sanitized with
    /// `safe_filename`) in a private subdirectory of [`Config::handoff_dir`] so previews and
    /// drag-out keep the attachment's original name. Old subdirectories are cleaned up and
    /// the file is marked as downloaded (`com.apple.quarantine` on macOS,
    /// `Zone.Identifier` on Windows).
    pub async fn hand_off_as(&self, filename: &str, contents: Vec<u8>) -> Result<PathBuf> {
        let engine = self.engine()?;
        let root = self.config().handoff_dir().join("attachments");
        let name = crate::safe_filename(Some(filename), "attachment");
        self.shared
            .rt
            .run_blocking(move || {
                let _engine = engine;
                catmail_store::create_private_dir(&root)?;
                cleanup_handoff_dirs(&root, builder::KEEP_HANDED_OFF);
                let dir = tempfile::Builder::new()
                    .prefix("file-")
                    .tempdir_in(&root)?
                    .keep();
                let path = dir.join(name);
                let mut file = catmail_store::private_file_options()
                    .write(true)
                    .truncate(false)
                    .open(&path)?;
                file.write_all(&contents)?;
                mark_downloaded(&path);
                Ok(path)
            })
            .await
    }
}

/// Removes handoff subdirectories older than `age`, ignoring errors from files another
/// program still holds open.
pub(super) fn cleanup_handoff_dirs(root: &std::path::Path, age: std::time::Duration) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry.metadata().is_ok_and(|meta| {
            meta.is_dir()
                && meta
                    .modified()
                    .ok()
                    .and_then(|modified| modified.elapsed().ok())
                    .is_some_and(|elapsed| elapsed > age)
        });
        if old {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Marks a handed-off file as downloaded so the OS treats it as untrusted input.
fn mark_downloaded(path: &std::path::Path) {
    #[cfg(target_os = "macos")]
    {
        use std::time::{SystemTime, UNIX_EPOCH};
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let value = format!("0081;{stamp:x};catmail;");
        match std::process::Command::new("/usr/bin/xattr")
            .args(["-w", "com.apple.quarantine"])
            .arg(&value)
            .arg(path)
            .status()
        {
            Ok(status) if status.success() => {}
            other => tracing::warn!(path = %path.display(), ?other,
                "couldn't mark the handed-off file as quarantined"),
        }
    }
    #[cfg(windows)]
    {
        let mut stream = path.as_os_str().to_os_string();
        stream.push(":Zone.Identifier");
        if let Err(e) = std::fs::write(&stream, "[ZoneTransfer]\r\nZoneId=3\r\n") {
            tracing::warn!(path = %path.display(), error = %e,
                "couldn't mark the handed-off file as downloaded");
        }
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = path;
    }
}

/// Returns each account's folder (or label on Gmail) with `role`, if present.
fn special_folders(db: &Db<'_>, role: FolderRole) -> catmail_store::Result<Vec<Folder>> {
    let mut found = Vec::new();
    for account in db.accounts().list()? {
        let folders = db.folders().list(account.id)?;
        found.extend(special_folder(&folders, role).cloned());
    }
    Ok(found)
}

/// Counts the drafts other clients left in the Drafts folder among an account's `folders`.
/// Returns the folders of each account, which a unified folder takes its parts from.
fn folders_by_account(db: &Db<'_>) -> catmail_store::Result<Vec<Vec<Folder>>> {
    let mut accounts = Vec::new();
    for account in db.accounts().list()? {
        accounts.push(db.folders().list(account.id)?);
    }
    Ok(accounts)
}

fn server_drafts(db: &Db<'_>, folders: &[Folder]) -> catmail_store::Result<usize> {
    match special_folder(folders, FolderRole::Drafts) {
        Some(folder) => db.drafts().count_from_elsewhere(folder),
        None => Ok(0),
    }
}

fn gathered_unread(db: &Db<'_>, folders: &[Folder]) -> catmail_store::Result<GatheredUnread> {
    let mut unread = GatheredUnread::default();
    for (_, part) in UnifiedFolder::gathered(folders) {
        match part {
            UnifiedPart::Folder(_) => {}
            UnifiedPart::Archived(_) => unread.archived = db.messages().count_unread(part)?,
            UnifiedPart::Flagged(_) => unread.flagged = db.messages().count_unread(part)?,
        }
    }
    Ok(unread)
}

fn inbox_ids(db: &Db<'_>) -> catmail_store::Result<Vec<FolderId>> {
    let inboxes = special_folders(db, FolderRole::Inbox)?;
    Ok(inboxes.iter().map(|f| f.id).collect())
}

/// Exclusive editor handle returned by [`MailClient::edit_draft`].
///
/// Mutations through this handle succeed while [`EditMark`] keeps other callers out.
/// Cheap to clone.
#[derive(Clone)]
pub struct DraftEditor {
    client: MailClient,
    draft: DraftId,
}

impl std::fmt::Debug for DraftEditor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DraftEditor")
            .field("draft", &self.draft)
            .finish_non_exhaustive()
    }
}

impl DraftEditor {
    pub fn draft(&self) -> DraftId {
        self.draft
    }

    /// Saves editor changes via [`MailClient::update_draft`] (editors typically pass
    /// [`DraftChanges::all`]).
    pub async fn update(&self, changes: DraftChanges) -> Result<Draft> {
        let draft = self.draft;
        self.client.update_as(draft, changes, Some(draft)).await
    }

    /// Attaches a file via [`MailClient::attach_file`] as the active editor.
    pub async fn attach_file(&self, file: impl Into<NewFile>) -> Result<DraftAttachment> {
        let draft = self.draft;
        Ok(self
            .client
            .attach_as(draft, file.into(), Some(draft), false)
            .await?
            .0)
    }

    /// Attaches an inline image for HTML rendering (`cid:`) and returns the attachment and
    /// its blob file path (as in [`images`](Self::images)).
    ///
    /// Requires an image filename extension ([`named_as_image`](crate::named_as_image)).
    /// Only images still referenced by the HTML are included when sending.
    pub async fn attach_image(
        &self,
        file: impl Into<NewFile>,
    ) -> Result<(DraftAttachment, PathBuf)> {
        let draft = self.draft;
        self.client
            .attach_as(draft, file.into(), Some(draft), true)
            .await
    }

    /// Returns `(content_id, blob_path)` pairs for inline images in this draft so the
    /// editor can display them; callers must not modify the returned files.
    pub async fn images(&self) -> Result<Vec<(String, PathBuf)>> {
        let (draft, storage) = (self.draft, self.client.engine()?.storage());
        self.client
            .read(move |db| {
                let images = db.drafts().images(draft)?;
                Ok(images
                    .into_iter()
                    .map(|(id, blob)| (id, storage.blob_path(&blob)))
                    .collect())
            })
            .await
    }

    /// Deletes inline images no longer referenced by the draft's HTML when closing or
    /// sending (kept until then so undo can restore them).
    pub async fn drop_unshown_images(&self) -> Result<()> {
        let (draft, engine) = (self.draft, self.client.engine()?);
        self.client
            .shared
            .rt
            .run(async move { drafts::drop_unshown_images(&engine, draft, Some(draft)).await })
            .await
    }

    /// Queues the draft for sending via [`MailClient::send_draft`] as the active editor.
    pub async fn send(&self) -> Result<OutboxEntry> {
        let draft = self.draft;
        self.client.send_as(draft, Some(draft), None).await
    }

    /// Removes attachment `id` via [`MailClient::remove_draft_attachment`] as the active
    /// editor (restricted to this draft's attachments).
    pub async fn remove_attachment(&self, id: DraftAttachmentId) -> Result<Draft> {
        self.client.remove_attachment_as(id, Some(self.draft)).await
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use futures_util::FutureExt as _;

    use super::fixtures::{client_with_account, draft_to_b, new_account, open_client};
    use super::*;
    use crate::test_support::TestSecrets;
    use crate::{MemorySecrets, SyncSchedule, engine::sleep};

    #[test]
    fn closed_resolves_once_the_last_handle_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let open = || {
            // Owned runtime like the GUI; background tasks hold only weak engine refs.
            MailClient::builder(Config::with_data_dir(dir.path()))
                .secrets(Arc::new(MemorySecrets::default()))
                .sync_in_background(Some(SyncSchedule::default()))
                .collect_garbage_every(Some(Duration::from_secs(3600)))
                .open()
        };
        let client = open().unwrap();
        let other = client.clone();
        let mut closed = std::pin::pin!(client.closed());
        drop(client);
        let open_meanwhile = (&mut closed).now_or_never().is_none();
        assert!(open_meanwhile, "another handle keeps it open");
        drop(other);
        let waiter = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        waiter.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), closed)
                .await
                .expect("the engine closes with its last handle");
        });
        // Closing releases the data directory lock.
        open().unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_engine_resumes_once_the_wall_clock_jumps_ahead() {
        let dir = tempfile::tempdir().unwrap();
        let client = open_client(dir.path(), Arc::new(MemorySecrets::default()));
        // Offset added to the simulated wall clock relative to monotonic time.
        let ahead = Arc::new(Mutex::new(Duration::ZERO));
        let clocks = {
            let ahead = ahead.clone();
            move || {
                let now = sleep::Clocks::now();
                let wall = now.wall + *ahead.lock().unwrap();
                sleep::Clocks { wall, ..now }
            }
        };
        let every = Duration::from_millis(10);
        let engine = client.engine().unwrap();
        tokio::spawn(sleep::run(
            Arc::downgrade(&engine),
            every,
            clocks,
            engine.closing(),
        ));

        let started = Instant::now();
        tokio::time::sleep(every * 10).await;
        assert!(engine.since_woke(started), "no sleep while both clocks run");

        *ahead.lock().unwrap() = Duration::from_secs(60 * 60);
        let resumed = async {
            while engine.since_woke(started) {
                tokio::time::sleep(every).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), resumed)
            .await
            .expect("resumed after the wall clock jumped ahead");
        let woke = Instant::now();
        tokio::time::sleep(every * 10).await;
        assert!(engine.since_woke(woke), "resumed once per jump");

        // Frontend calls `resume` first while holding the clock lock, then the wall clock
        // jumps; the sleep detector should not trigger a second resume.
        let told = {
            let mut ahead = ahead.lock().unwrap();
            engine.resume();
            *ahead *= 2;
            Instant::now()
        };
        tokio::time::sleep(every * 10).await;
        assert!(engine.since_woke(told), "not resumed again");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn asking_about_an_account_keeps_nothing_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let client = open_client(dir.path(), Arc::new(MemorySecrets::default()));
        assert_eq!(
            client.account_status(AccountId(42)),
            AccountStatus::default()
        );
        assert_eq!(client.engine().unwrap().tracked_accounts(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn drafts_are_not_held_back_without_background_sync() {
        let dir = tempfile::tempdir().unwrap();
        let client = open_client(dir.path(), Arc::new(MemorySecrets::default()));
        let account = client
            .add_account(new_account("a@example.com"), "pw".into(), Verify::Skip)
            .await
            .unwrap()
            .id;
        client
            .create_draft(account, None, DraftContent::default(), Vec::new())
            .await
            .unwrap();
        assert_eq!(client.engine().unwrap().tracked_draft_edits(account), 0);
    }

    #[test]
    fn owned_runtime_is_usable_from_a_foreign_executor() {
        // Mirrors the GUI: futures are polled by a non-tokio executor.
        let dir = tempfile::tempdir().unwrap();
        let client = MailClient::builder(Config::with_data_dir(dir.path()))
            .secrets(Arc::new(MemorySecrets::default()))
            .open()
            .unwrap();

        let accounts = pollster::block_on(async {
            client
                .add_account(new_account("a@example.com"), "pw".into(), Verify::Skip)
                .await?;
            client.list_accounts().await
        })
        .unwrap();
        assert_eq!(accounts.len(), 1);
        assert!(
            client.config().db_path().exists(),
            "database is created on disk"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_editor_sends_the_draft_it_has_open() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(MemorySecrets::default());
        let (client, account) = client_with_account(dir.path(), secrets, "a@example.com").await;
        let draft = draft_to_b(&client, account).await;
        let (editor, _mark, _) = client.edit_draft(draft.id).await.unwrap();
        let entry = editor.send().await.unwrap();
        assert_eq!(entry.recipients, ["b@example.com"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn dropping_the_caller_future_still_emits_the_event() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(TestSecrets::default());
        let client = open_client(dir.path(), secrets.clone());
        let mut events = client.subscribe();

        let held = secrets.hold_writes();
        tokio::select! {
            _ = client.add_account(new_account("a@example.com"), "pw".into(), Verify::Skip) => {
                unreachable!("set() is held up")
            }
            () = secrets.write_held() => {} // drops the add_account future
        }
        drop(held);

        let event = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
            .await
            .expect("event was not emitted")
            .unwrap();
        assert_eq!(
            event,
            Event::AccountAdded {
                account: AccountId(1)
            }
        );
    }
}
