use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use catmail_store::Db;
use catmail_types::{
    Account, AccountAuth, AccountId, AccountOverview, AccountStatus, Answer, AttachmentId,
    BackupManifest, ChangeReport, DeleteMode, Draft, DraftAttachment, DraftAttachmentId,
    DraftChanges, DraftContent, DraftId, DraftSummary, Event, Flags, FlushReport, Folder, FolderId,
    FolderRole, FolderSyncReport, Forwarding, GcReport, Identity, IdentityId, ListQuery, Message,
    MessageId, MessageSummary, NewAccount, NewFile, NewIdentity, OAuthProvider, OutboxEntry,
    OutboxId, PasswordOf, PendingOp, PendingOpId, ReplayReport, SearchQuery, SyncReport,
    special_folder,
};
use secrecy::SecretString;
use tokio::sync::broadcast;

use self::backup::{BackupOptions, StagedRestore};
use crate::body::images::RemoteImageStream;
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

/// How many events [`MailClient::subscribe`]'s receivers keep unread before the oldest
/// are dropped and they get `RecvError::Lagged`.
pub(crate) const EVENT_CAPACITY: usize = 256;

/// The only entry point frontends use. Cheap to clone; all clones share one engine, which
/// closes once they are all dropped, or [`shut_down`](MailClient::shut_down).
#[derive(Clone)]
pub struct MailClient {
    shared: Arc<Shared>,
}

/// What the clones of a client share. Tasks running on the runtime hold only the engine,
/// never this, so none of them holds the last reference to the runtime itself.
struct Shared {
    /// First, so it is shut down before the engine is let go of.
    rt: Runtime,
    /// Taken by [`MailClient::shut_down`]. Work running on the engine holds its own
    /// reference meanwhile.
    engine: Mutex<Option<Arc<Engine>>>,
    config: Config,
    /// See [`MailClient::restored`].
    restored: bool,
    /// The engine's storage, let go of once the engine and the work under way with it
    /// are: kept here to wait on.
    released: Closing,
}

impl MailClient {
    pub(crate) fn engine(&self) -> Result<Arc<Engine>> {
        lock(&self.shared.engine).clone().ok_or(Error::Closed)
    }

    /// Runs a read of the database on the engine runtime's blocking pool: what the
    /// methods that only read do.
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

    /// Whether opening this engine put a backup in the data directory's place, one an
    /// earlier engine staged ([`stage_restore`](Self::stage_restore)): for a frontend to
    /// say so, once it is up again.
    pub fn restored(&self) -> bool {
        self.shared.restored
    }

    /// Whether the engine gets through to the account's servers, as its latest attempts
    /// found (in the background, or asked for). Changes are announced with
    /// [`Event::AccountStatusChanged`].
    pub fn account_status(&self, id: AccountId) -> AccountStatus {
        self.engine().map(|e| e.status(id)).unwrap_or_default()
    }

    /// The providers this build can sign in to with OAuth, those it has a client
    /// registered with: what a frontend offers buttons for.
    pub fn oauth_providers(&self) -> Vec<OAuthProvider> {
        self.engine()
            .map(|engine| engine.oauth_providers())
            .unwrap_or_default()
    }

    /// Tells the engine the computer just woke from sleep: it starts over on new
    /// connections and syncs and sends what is due at once, rather than once its timers,
    /// which didn't count the sleep, run out. Not for an account whose server rejected
    /// the login. The engine notices a sleep on its own too, but up to half a minute
    /// late: a frontend that hears of the wake from the system calls this then.
    pub fn resume(&self) {
        tracing::info!("the frontend says the computer woke; starting over on new connections");
        if let Ok(engine) = self.engine() {
            engine.resume();
        }
    }

    /// How many calls wait for another sync of `account` to finish, for tests that hold
    /// a sync at the server and need a call queued behind it.
    #[cfg(feature = "test-support")]
    pub fn sync_waiting(&self, account: AccountId) -> usize {
        self.engine().map_or(0, |e| e.sync_waiting(account))
    }

    /// Change notifications. Receivers that fall behind get `RecvError::Lagged` and
    /// should refresh whatever they display. They get `RecvError::Closed` once the engine
    /// has closed.
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        match self.engine() {
            Ok(engine) => engine.subscribe(),
            // Closed already: one whose sender is gone.
            Err(_) => broadcast::channel(1).1,
        }
    }

    /// Resolves once the engine has closed: every handle on it dropped, or
    /// [`shut_down`](Self::shut_down), and the work under way with it. Holds no handle
    /// itself, so a frontend can let go of its own and then wait.
    pub fn closed(&self) -> impl Future<Output = ()> + Send + use<> {
        let mut released = self.shared.released.clone();
        async move { released.closed().await }
    }

    /// Closes the engine for every clone of this client, as dropping them all would, for a
    /// frontend that quits without dropping what it holds. On a runtime of the
    /// client's own the work under way stops at once, and its calls fail with
    /// [`Error::Closed`]; on a borrowed runtime it is left to finish, as when the last
    /// handle goes. Calls from now on fail with [`Error::Closed`]. Doesn't wait: see
    /// [`closed`](Self::closed).
    pub fn shut_down(&self) {
        let Some(engine) = lock(&self.shared.engine).take() else {
            return;
        };
        tracing::info!("shutting down the engine");
        // If nothing else holds it, it closes on dropping it, and closing the database may
        // checkpoint it: not on the caller's thread, the UI's. Not on the runtime either,
        // which drops what hasn't started yet as it shuts down, here.
        let closing = std::thread::Builder::new()
            .name("catmail-close".into())
            .spawn(move || drop(engine));
        if let Err(e) = closing {
            // The engine went with the closure, here.
            tracing::warn!(error = %e, "couldn't close the engine on a thread of its own");
        }
        self.shared.rt.shut_down();
    }

    pub async fn list_accounts(&self) -> Result<Vec<Account>> {
        self.read(|db| db.accounts().list()).await
    }

    /// Every account with its identities, folders, drafts and outbox, in one read: what a sidebar
    /// shows, consistent with itself. Their status is
    /// [`account_status`](Self::account_status), which isn't stored.
    pub async fn overview(&self) -> Result<Vec<AccountOverview>> {
        self.read(|db| {
            let mut outbox = db.outbox().list(None)?;
            let mut accounts = Vec::new();
            for account in db.accounts().list()? {
                let (own, rest) = outbox.into_iter().partition(|e| e.account_id == account.id);
                outbox = rest;
                accounts.push(AccountOverview {
                    identities: db.identities().list(account.id)?,
                    folders: db.folders().list(account.id)?,
                    drafts: db.drafts().count(account.id)?,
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

    /// Stores the account and its password. With [`Verify::Login`] it first connects to
    /// the IMAP and the SMTP server and logs in, storing nothing if that fails, so that a
    /// wrong password or server leaves nothing behind. It fails as a sync would:
    /// [`Error::AuthFailed`], [`Error::Unsupported`], or a network error; what the SMTP
    /// server fails with comes wrapped in [`Error::OutgoingServer`]. What the servers said
    /// about message size is kept, so that attachments are limited by it before the
    /// first send, and whether the IMAP server is Gmail's, which identities guess by
    /// whether it saves sent mail, and whether it searches text; the IMAP connection goes
    /// on to sync the account. With [`Verify::Skip`] the servers aren't contacted; the
    /// first [`sync_account`](Self::sync_account) does.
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

    /// Starts signing in to `provider` with OAuth, for an account to be added: the
    /// frontend opens [`SignIn::url`] in the browser, then waits with [`SignIn::finish`]
    /// for the browser to come back to a listener on 127.0.0.1, or takes the address it
    /// was sent back to from the user ([`SignIn::paste`]). What comes of it has the
    /// addresses the account can send as ([`OAuthGrant::addresses`]). `login_hint` fills
    /// in the address on the provider's page. [`Error::NoOAuthClient`] for a provider not
    /// among [`oauth_providers`](Self::oauth_providers).
    pub async fn oauth_sign_in(
        &self,
        provider: OAuthProvider,
        login_hint: Option<String>,
    ) -> Result<SignIn> {
        let engine = Arc::downgrade(&self.engine()?);
        SignIn::begin(engine, self.shared.rt.handle(), provider, login_hint, true).await
    }

    /// As [`oauth_sign_in`](Self::oauth_sign_in), to sign the account in again
    /// ([`reauthorize`](Self::reauthorize)): with its provider, its login name filled in.
    /// [`Error::InvalidInput`] for an account that doesn't sign in with OAuth.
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

    /// Adds the account `grant` signed in to: the provider's servers, its login name as
    /// the username, the user's name as the provider has it, sending as `email` (by
    /// default the first of [`OAuthGrant::addresses`]). As
    /// [`add_account`](Self::add_account) does, with the access token the sign-in handed
    /// out; the servers turning that down is [`Error::SignInRejected`]. The keyring
    /// holds the refresh token.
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

    /// Signs the account in again with `grant`, after its sign-in was over
    /// ([`Error::Reauthorize`], [`ServerProblem::needs_sign_in`]): the keyring gets the
    /// new refresh token, and syncing and sending start again at once.
    /// [`Error::InvalidInput`] if `grant` is for another provider or login name.
    ///
    /// [`ServerProblem::needs_sign_in`]: catmail_types::ServerProblem::needs_sign_in
    pub async fn reauthorize(&self, account: AccountId, grant: OAuthGrant) -> Result<()> {
        self.shared
            .rt
            .run(oauth::reauthorize(self.engine()?, account, grant))
            .await
    }

    /// Gives the account, which logs in with a password, its password again: the server
    /// rejected the stored one (the user changed it at the provider), or the keyring has
    /// none any more ([`Error::NoPassword`]: the data came from a backup). With
    /// [`Verify::Login`] it first logs in to the IMAP server with it, storing nothing if
    /// that fails; then the keyring entry is written over, and syncing and sending start
    /// again at once, as after [`reauthorize`](Self::reauthorize). Identities with a
    /// password of their own keep theirs
    /// ([`set_identity_password`](Self::set_identity_password)). [`Error::InvalidInput`]
    /// for an account that signs in with OAuth.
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

    /// Gives the identity its password again, as
    /// [`set_account_password`](Self::set_account_password) does an account: with
    /// [`Verify::Login`] it first logs in to the identity's SMTP server with it (a
    /// failure comes wrapped in [`Error::OutgoingServer`]), and what the outbox put off
    /// for the identity goes out at once. [`Error::InvalidInput`] for an identity that
    /// logs in as its account does ([`Identity::own_login`]).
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

    /// The account's identities: the default first, then the others oldest first.
    /// Gives a password again, the account's or a sending address's own:
    /// [`set_account_password`](Self::set_account_password) or
    /// [`set_identity_password`](Self::set_identity_password), whichever `of` is.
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

    pub async fn list_identities(&self, account: AccountId) -> Result<Vec<Identity>> {
        self.read(move |db| db.identities().list(account)).await
    }

    /// The account's identity that sends as `email`, in any case. For an address two
    /// identities send as (through different servers), the default if it is one of them,
    /// else the oldest.
    pub async fn identity_by_address(
        &self,
        account: AccountId,
        email: &str,
    ) -> Result<Option<IdentityId>> {
        let email = email.to_owned();
        self.read(move |db| db.identities().by_email(account, &email))
            .await
    }

    /// Stores another address the account sends as, with its own SMTP server and
    /// password. It isn't the default. With [`Verify::Login`] it first logs in to the SMTP
    /// server, as [`add_account`](Self::add_account) does, keeping the SIZE the server
    /// announced; the server's failure comes wrapped in [`Error::OutgoingServer`].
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

    /// Makes it the account's default: new drafts are from it.
    pub async fn set_default_identity(&self, id: IdentityId) -> Result<()> {
        self.update_identity(id, move |db| {
            Ok(db.identities().set_default(id)?.map(|account| (account, 0)))
        })
        .await
    }

    /// Records whether the identity's SMTP server saves what it sends to the account's
    /// Sent itself, so that no second copy is saved; `None` to have it guessed again
    /// (see [`Identity::server_saves_sent`]).
    pub async fn set_identity_saves_sent(&self, id: IdentityId, saves: Option<bool>) -> Result<()> {
        self.update_identity(id, move |db| {
            Ok(db
                .identities()
                .set_saves_sent(id, saves)?
                .map(|account| (account, 0)))
        })
        .await
    }

    /// Changes the name the identity sends as, the From header's; empty (or `None`) for
    /// the address alone. Its drafts are uploaded again, for their copies in Drafts to be
    /// from the new name; what is in the outbox already goes as it was written.
    pub async fn set_identity_name(&self, id: IdentityId, name: Option<&str>) -> Result<()> {
        let name = drafts::clean_name(name);
        self.update_identity(id, move |db| db.set_identity_name(id, name.as_deref()))
            .await
    }

    /// Makes a change to an identity that returns its account and how many drafts it
    /// changed, `None` if there is no such identity.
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

    /// Removes the identity and its stored password. Drafts written as it are written as
    /// the account's default. Refused with [`Error::Conflict`] for the default, and while
    /// the outbox has messages to send as it.
    pub async fn remove_identity(&self, id: IdentityId) -> Result<()> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run_blocking(move || accounts::remove_identity(&engine, id))
            .await
    }

    /// Removes the account, all local data cached for it, and its stored password.
    /// A sync of the account that is running is cancelled first.
    pub async fn remove_account(&self, id: AccountId) -> Result<()> {
        self.shared
            .rt
            .run(accounts::remove_account(self.engine()?, id))
            .await
    }

    /// Brings the account's folders and message headers up to date with the server.
    /// Other syncs of the account go in between its folders, one at a time, and a folder
    /// one of them completed since this call began isn't synced again. Progress is
    /// committed as it goes, so a sync that fails (or whose future is dropped) leaves
    /// what it fetched, and the next one resumes. A folder the server refuses is reported
    /// in its [`FolderSyncReport`]; losing the connection fails
    /// the whole call.
    pub async fn sync_account(&self, id: AccountId) -> Result<SyncReport> {
        self.shared
            .rt
            .run(sync::sync_account(self.engine()?, id))
            .await
    }

    /// Syncs every account at once, rather than when background sync next would: every
    /// folder, queued local changes first. Background sync makes it on the connection it
    /// keeps: this returns once it is asked for, and how it goes shows in the accounts'
    /// [`account_status`](Self::account_status), [`syncing`](AccountStatus::syncing)
    /// until done. Not for an account syncing already, nor for one whose server rejects
    /// the login, which waits as long as ever (see [`resume`](Self::resume)). Fails with
    /// [`Error::NoBackgroundSync`] without background sync: there
    /// [`sync_account`](Self::sync_account) syncs one.
    pub async fn sync_now(&self) -> Result<()> {
        let engine = self.engine()?;
        if engine.settings().sync_in_background.is_none() {
            return Err(Error::NoBackgroundSync);
        }
        self.shared
            .rt
            .run(async move {
                for account in engine.read(|db| db.accounts().list()).await? {
                    engine.ask_to_sync(account.id);
                }
                Ok(())
            })
            .await
    }

    /// Brings one folder up to date with the server, as [`sync_account`](Self::sync_account)
    /// does for each (queued local changes go first), unless it completed a sync less than
    /// `max_age` ago, e.g. in a sync of the account that was running. That one doesn't
    /// hold this call up for more than the folder it is syncing. `None` if it didn't sync:
    /// the folder was fresh enough or can't hold messages. For a folder the user opens:
    /// background sync keeps only INBOX current between full syncs.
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

    /// The account's folders, INBOX first.
    pub async fn list_folders(&self, account: AccountId) -> Result<Vec<Folder>> {
        self.read(move |db| db.folders().list(account)).await
    }

    pub async fn get_folder(&self, id: FolderId) -> Result<Option<Folder>> {
        self.read(move |db| db.folders().get(id)).await
    }

    /// By display name (`已发送`), server name (`&XfJT0ZAB-`), or `inbox` in any case.
    pub async fn find_folder(&self, account: AccountId, name: &str) -> Result<Option<Folder>> {
        let name = name.to_owned();
        self.read(move |db| db.folders().find_by_name(account, &name))
            .await
    }

    /// Creates a folder named `name` (on Gmail, a label) in `parent`, or with `None` at
    /// the top of the account's folders, and returns it. Made on the server at once, so
    /// it fails without a connection; the account's folders change as after a sync, with
    /// [`Event::FoldersChanged`]. `name` is one level: it
    /// can't hold the server's delimiter (see [`Folder::delimiter`]).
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

    /// Renames the folder to `name`, staying where it is, and returns it; the folders
    /// under it go along. Its messages and queued changes stay. Only for a folder
    /// [`can_change_folder`](crate::can_change_folder) allows; made on the server at
    /// once, as [`create_folder`](Self::create_folder) is.
    pub async fn rename_folder(&self, folder: FolderId, name: &str) -> Result<Folder> {
        self.shared
            .rt
            .run(folders::rename(self.engine()?, folder, name.to_owned()))
            .await
    }

    /// Deletes the folder and the folders under it, with their messages, on the server
    /// too: it can't be undone. On Gmail a label comes off its messages, which stay.
    /// Queued changes are made first, so messages moved out of it aren't lost with it;
    /// if some can't be, nothing is deleted. Only for a folder
    /// [`can_change_folder`](crate::can_change_folder) allows.
    pub async fn delete_folder(&self, folder: FolderId) -> Result<()> {
        self.shared
            .rt
            .run(folders::delete(self.engine()?, folder))
            .await
    }

    /// The page of the folder's messages `query` asks for, newest first.
    pub async fn list_messages(
        &self,
        folder: FolderId,
        query: ListQuery,
    ) -> Result<Vec<MessageSummary>> {
        self.read(move |db| db.messages().list(folder, &query))
            .await
    }

    /// The messages of the INBOX of every account (of those of `accounts`, if given) as
    /// one list, paged like [`list_messages`](Self::list_messages).
    pub async fn list_inboxes(
        &self,
        accounts: Option<Vec<AccountId>>,
        query: ListQuery,
    ) -> Result<Vec<MessageSummary>> {
        self.read(move |db| {
            let inboxes: Vec<FolderId> = inboxes(db)?
                .iter()
                .filter(|f| accounts.as_ref().is_none_or(|a| a.contains(&f.account_id)))
                .map(|f| f.id)
                .collect();
            db.messages().list_merged(&inboxes, &query)
        })
        .await
    }

    /// Of `messages`, those that exist, without their bodies, in no particular order:
    /// which account and folder each is in.
    pub async fn message_summaries(&self, messages: Vec<MessageId>) -> Result<Vec<MessageSummary>> {
        self.read(move |db| db.messages().summaries(&messages))
            .await
    }

    /// The message as stored locally; `body` is `None` until downloaded, and as an older
    /// version parsed it until [`download_message`](Self::download_message) makes it again.
    pub async fn get_message(&self, id: MessageId) -> Result<Option<Message>> {
        self.read(move |db| db.messages().get(id)).await
    }

    /// Of `messages`, which [`Event::NewMail`]s announced, those still unread in their
    /// account's INBOX, newest first: what to tell the user about. Mail read or moved
    /// since, on another device or here, is left out.
    pub async fn unread_in_inbox(&self, messages: Vec<MessageId>) -> Result<Vec<MessageSummary>> {
        self.read(move |db| db.messages().unread_in_inbox(&messages, &inbox_ids(db)?))
            .await
    }

    /// How many messages are unread in the accounts' INBOXes together (on Gmail, labelled
    /// INBOX): what the tray shows.
    pub async fn count_unread_in_inboxes(&self) -> Result<u32> {
        self.read(move |db| Ok(inboxes(db)?.iter().map(|f| f.unread_count).sum()))
            .await
    }

    /// The message with its body, downloading it first if needed (which leaves the
    /// message unread on the server). Fails with [`Error::OutOfSync`] if the server no
    /// longer has the message as it was synced.
    pub async fn download_message(&self, id: MessageId) -> Result<Message> {
        self.shared
            .rt
            .run(body::download_message(self.engine()?, id))
            .await
    }

    /// The decoded content of an attachment or inline part, downloading it first if
    /// needed.
    pub async fn attachment_content(&self, id: AttachmentId) -> Result<Vec<u8>> {
        self.shared
            .rt
            .run(body::attachment_content(self.engine()?, id))
            .await
    }

    /// Starts fetching the remote images (`http`, `https`) that a message's HTML refers
    /// to, for a reader showing them because the user asked: loading one tells the sender
    /// the message was read, and from where, so nothing calls this on its own. Images in
    /// the cache come from it at once, with no request; the others are fetched with no
    /// cookies and no referrer, a few at a time, each given up on after 30 seconds or
    /// 10 MiB, and cached. At most 200 of them. The stream gives each URL with its image, or why it couldn't be had, as it
    /// finishes; dropping it stops the rest. Fails only if the HTTP client can't be set
    /// up.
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

    /// The remote images among `urls` that were shown before and are still cached, with
    /// no request: they may show without asking the user again, as loading them tells
    /// nobody anything.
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

    /// The bytes the cache of remote images takes on disk. It keeps at most 256 MiB,
    /// dropping the images used longest ago.
    pub async fn image_cache_size(&self) -> Result<u64> {
        let storage = self.engine()?.storage();
        self.shared
            .rt
            .run_blocking(move || storage.image_cache_size())
            .await
    }

    /// Deletes every cached remote image; returns the bytes freed. Messages show their
    /// remote images again only when asked.
    pub async fn clear_image_cache(&self) -> Result<u64> {
        let storage = self.engine()?.storage();
        self.shared
            .rt
            .run_blocking(move || storage.clear_images())
            .await
    }

    /// The message exactly as the server stores it (the `.eml`), downloading it first if
    /// needed.
    pub async fn raw_message(&self, id: MessageId) -> Result<Vec<u8>> {
        self.shared
            .rt
            .run(body::raw_message(self.engine()?, id))
            .await
    }

    /// Sets `add` and clears `remove` (`\Seen`, `\Flagged`, `\Answered`) on the
    /// messages. The change is made locally at once and reaches the server at the next
    /// sync or [`replay_pending`](Self::replay_pending), or right away with
    /// [`sync_in_background`](MailClientBuilder::sync_in_background); one the server
    /// refuses is undone. Fails, changing nothing, if a message doesn't exist. Returns
    /// the accounts whose messages changed, and the ops queued for their servers
    /// ([`ChangeReport`]); so do the other changes to messages below.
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

    /// Moves the messages to `to`, a folder of their account, out of `shown_in`, the
    /// folder they are looked at in (`None` for search results). What that does is
    /// [`MovePlan::of`]: on a standard account they move to `to`; on Gmail a move between
    /// labels takes the label `shown_in` off and adds `to`, and only Trash and Spam
    /// are places to move to. They show there at once; the server follows as with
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

    /// Archives the messages ([`MovePlan::archive`] tells what that does): moves them to
    /// their account's Archive folder, those not in an Archive folder already, or on
    /// Gmail takes `\Inbox` off. Fails, changing nothing, if a standard account whose
    /// message would move has no Archive folder. The server follows as with
    /// [`set_flags`](Self::set_flags).
    ///
    /// [`MovePlan::archive`]: catmail_types::MovePlan::archive
    pub async fn archive_messages(&self, messages: Vec<MessageId>) -> Result<ChangeReport> {
        self.shared
            .rt
            .run(ops::archive_messages(self.engine()?, messages))
            .await
    }

    /// Adds the Gmail labels `add` to the messages and takes `remove` off; both are label
    /// folders of the messages' account, not Starred (that is `\Flagged`). INBOX added to
    /// a message in Trash or Spam moves it to INBOX, as Gmail does. The server follows as
    /// with [`set_flags`](Self::set_flags).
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

    /// Moves each message to its account's Trash, or deletes it for good, as `mode`
    /// says: one change, whatever accounts the messages are of. [`DeleteOutcome`] tells
    /// beforehand which go for good, to ask the user first. The server follows as with
    /// [`set_flags`](Self::set_flags).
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

    /// Makes the account's queued changes on the server now, without syncing, and saves
    /// changed drafts to its Drafts folder. Waits for a sync of the account to finish
    /// first (it does the same). A failure once it has started (not reaching the server,
    /// a lost connection) leaves the rest queued and is the report's `error`, which also
    /// counts what was done before (refusals, already undone, among it). Fails if the
    /// account is removed, or its queue can't be read to begin with.
    pub async fn replay_pending(&self, account: AccountId) -> Result<ReplayReport> {
        self.shared
            .rt
            .run(ops::replay_account(self.engine()?, account))
            .await
    }

    /// Changes not yet made on the server, and those it refused or that no longer
    /// apply, oldest first; all accounts' with `None`.
    pub async fn list_pending(&self, account: Option<AccountId>) -> Result<Vec<PendingOp>> {
        self.shared.rt.run(ops::list(self.engine()?, account)).await
    }

    /// Forgets every failed or conflicting change of the account (of every account with
    /// `None`), and returns them: what to tell the user about, once.
    pub async fn dismiss_settled(&self, account: Option<AccountId>) -> Result<Vec<PendingOp>> {
        self.shared
            .rt
            .run(ops::dismiss_settled(self.engine()?, account))
            .await
    }

    /// Forgets a failed or conflicting change. Pending ones can't be dismissed.
    pub async fn dismiss_pending(&self, id: PendingOpId) -> Result<()> {
        self.shared.rt.run(ops::dismiss(self.engine()?, id)).await
    }

    /// Searches subjects, senders and recipients of all synced messages, and the text
    /// of downloaded bodies. Newest first. Messages [`search_server`](Self::search_server)
    /// found, given in the query's `found_on_server`, are among the results too.
    pub async fn search(&self, query: SearchQuery) -> Result<Vec<MessageSummary>> {
        self.read(move |db| db.messages().search(&query)).await
    }

    /// Asks the servers about the query's text, in its account (every account with
    /// `None`) and folder, and returns the messages they found whose bodies aren't
    /// downloaded, by id: those [`search`](Self::search) can't find by their text. Put
    /// them in the query's `found_on_server`, for every page and every read again of the
    /// results.
    ///
    /// Every folder search covers is searched, one after another: this can take a while.
    /// A server that can't be reached, or won't search the text, adds nothing; no error
    /// says so. Messages a server has that aren't synced yet are left out. Dropping the
    /// future stops the search after the command at hand, leaving the connection to the
    /// next one.
    pub async fn search_server(&self, query: SearchQuery) -> Result<Vec<MessageId>> {
        let engine = self.engine()?;
        let abandoned = search::Abandoned::default();
        let _abandon = abandoned.on_drop();
        self.shared
            .rt
            .run(search::on_servers(engine, query, abandoned))
            .await
    }

    /// Logs in to the servers [`search_server`](Self::search_server) would ask about the
    /// account's messages (every account's with `None`), for a search about to start not
    /// to wait for the login: as a search box is focused. Returns
    /// once connected; does nothing for an account with a search connection open, or
    /// that a search wouldn't ask. A server that can't be reached isn't an error; it is
    /// only logged. Unused, the connection closes after a while.
    pub async fn connect_for_search(&self, account: Option<AccountId>) -> Result<()> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(search::connect_ahead(engine, account))
            .await
    }

    /// A new draft, sent as the account's identity `from` (its default with `None`).
    /// Addresses are checked as they will be needed for sending.
    ///
    /// Drafts are copied to the account's Drafts folder, the copy replaced after every
    /// change, at the next sync or [`replay_pending`](Self::replay_pending), or right
    /// away with [`sync_in_background`](MailClientBuilder::sync_in_background).
    ///
    /// `files` are attached as [`attach_file`](Self::attach_file) would, but along with
    /// the draft: if one can't be, the error ([`Error::Attach`]) names it and no draft is
    /// made. A file given by its content must have a name without directories.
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

    /// A new draft answering the message, to its sender (or Reply-To) and, with `all`,
    /// to everyone else it went to, quoting it ([`DraftContent::quote`]: its text, and its
    /// HTML with the images it shows) and threaded to it. Sent as `from`, one of the
    /// message's account's identities; with `None`, as the identity the message came from
    /// or went to (see [`identity_by_address`]), else the default. `text` is the body,
    /// sent above the quote. Downloads the body first if needed, and the images the quote
    /// shows; one that can't be had, or doesn't fit in what the attachments may add up to,
    /// is left out. `files` are attached as in [`create_draft`](Self::create_draft).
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

    /// Whether [`reply`](Self::reply) with `all` would write to anyone more than without:
    /// false when the message's sender (or Reply-To) is its only other party. Reads the
    /// message's headers only, without downloading its body.
    pub async fn can_reply_all(&self, message: MessageId) -> Result<bool> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(async move { drafts::can_reply_all(&engine, message).await })
            .await
    }

    /// A new draft forwarding the message to the recipients `forwarding` names (none with
    /// [`Forwarding::default`]): `Fwd:` and its subject, the message with its headers as
    /// the quote ([`DraftContent::quote`]) below `forwarding.text`, and copies of its
    /// attachments and of the images it shows. Addresses are checked as in
    /// [`create_draft`](Self::create_draft). Downloads the body and attachments first if
    /// needed; fails, creating nothing, if an attachment can't be had (an image is left
    /// out, as in [`reply`](Self::reply)). Sent as `from`, one of the message's account's identities, its
    /// default with `None`. `files` are attached besides the message's attachments, as in
    /// [`create_draft`](Self::create_draft).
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

    /// What making `answer` to the message ([`reply`](Self::reply),
    /// [`forward`](Self::forward)) downloads from its server, in bytes, about: nothing
    /// once all it takes is here. For a caller that keeps to a download budget.
    pub async fn answer_download_size(&self, message: MessageId, answer: Answer) -> Result<u64> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(async move { drafts::download_size(&engine, message, answer).await })
            .await
    }

    /// Changes what the draft says, and the identity it is sent as: one of
    /// [`draft_senders`](Self::draft_senders). Only the parts `changes` gives are
    /// replaced, in the draft as it is then. One of another account moves the draft
    /// there, with its copy in the Drafts folder. An identity removed meanwhile leaves it
    /// from the one it has: the default, which removing the identity made it. Fails with
    /// [`Error::Conflict`] while it is in the outbox or open in an editor (see
    /// [`edit_draft`](Self::edit_draft)), [`Error::InvalidInput`] for another account's
    /// identity if the draft is a reply.
    pub async fn update_draft(&self, id: DraftId, changes: DraftChanges) -> Result<Draft> {
        self.update_as(id, changes, None).await
    }

    /// `editor`: the draft the caller is the editor of, see [`DraftEditor`].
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

    /// Opens the draft in an editor: returns it, the [`DraftEditor`] the editor changes
    /// it through, and the [`EditMark`] that keeps everyone else from changing what it
    /// says or its attachments until dropped ([`update_draft`](Self::update_draft),
    /// [`attach_file`](Self::attach_file),
    /// [`remove_draft_attachment`](Self::remove_draft_attachment) fail with
    /// [`Error::Conflict`]): an agent changing it meanwhile would have the user send
    /// what they never saw, or the editor save over the change.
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

    /// The identities the draft can be sent as: every account's, by account and each
    /// one's default first. A reply goes from the account of the message it answers, as
    /// one of its identities.
    pub async fn draft_senders(&self, id: DraftId) -> Result<Vec<Identity>> {
        let senders = self.read(move |db| db.drafts().senders(id)).await?;
        // Every account has its default identity.
        if senders.is_empty() {
            return Err(Error::DraftNotFound(id));
        }
        Ok(senders)
    }

    pub async fn get_draft(&self, id: DraftId) -> Result<Option<Draft>> {
        self.read(move |db| db.drafts().get(id)).await
    }

    /// The account's drafts, most recently changed first, as a list shows them: without
    /// the HTML of their text and quote ([`get_draft`](Self::get_draft) has it). Drafts
    /// being sent are not among them; see [`list_outbox`](Self::list_outbox).
    pub async fn list_drafts(&self, account: AccountId) -> Result<Vec<DraftSummary>> {
        self.read(move |db| db.drafts().list(account)).await
    }

    /// How many drafts [`list_drafts`](Self::list_drafts) returns.
    pub async fn count_drafts(&self, account: AccountId) -> Result<usize> {
        self.read(move |db| db.drafts().count(account)).await
    }

    /// Deletes the draft, and its copy on the server the way changes to messages are
    /// made.
    pub async fn delete_draft(&self, id: DraftId) -> Result<()> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(async move { drafts::delete(&engine, id).await })
            .await
    }

    /// Attaches a copy of the file, or the content given: changing or deleting the file
    /// afterwards doesn't affect the draft.
    /// Fails with [`Error::Conflict`] while the draft is open in an editor (see
    /// [`edit_draft`](Self::edit_draft)).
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

    /// Returns the draft as it is now. Fails with [`Error::Conflict`] while the draft is
    /// open in an editor (see [`edit_draft`](Self::edit_draft)).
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

    /// Hands the draft to the outbox. The message is built now, exactly as it will be
    /// sent; the draft stays locked until it is sent (then it is deleted) or the send is
    /// cancelled. Sending happens in the background if the client was built with
    /// [`MailClientBuilder::send_in_background`], else on
    /// [`flush_outbox`](Self::flush_outbox). Fails with [`Error::Conflict`] while the
    /// draft is open in an editor (see [`edit_draft`](Self::edit_draft)).
    pub async fn send_draft(&self, id: DraftId) -> Result<OutboxEntry> {
        self.send_as(id, None, None).await
    }

    /// `editor`: the draft the caller is the editor of, see [`DraftEditor`].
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

    /// The draft as [`send_draft`](Self::send_draft) would send it, for the user to
    /// confirm before someone other than its editor (an agent) sends it with
    /// [`send_previewed`](Self::send_previewed). Fails where `send_draft` would, and
    /// with [`Error::Conflict`] while the draft is open in an editor.
    pub async fn preview_send(&self, id: DraftId) -> Result<SendPreview> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(async move { send::preview(&engine, id).await })
            .await
    }

    /// [`send_draft`](Self::send_draft), if the draft is still the `revision` a
    /// [`preview_send`](Self::preview_send) showed: what the user confirmed is what goes
    /// out. Fails with [`Error::Conflict`] otherwise.
    pub async fn send_previewed(
        &self,
        id: DraftId,
        revision: DraftRevision,
    ) -> Result<OutboxEntry> {
        self.send_as(id, None, Some(revision)).await
    }

    /// Every entry still in the outbox (sent ones are gone), oldest first; all
    /// accounts' with `None`.
    pub async fn list_outbox(&self, account: Option<AccountId>) -> Result<Vec<OutboxEntry>> {
        self.read(move |db| db.outbox().list(account)).await
    }

    /// Sends everything queued and saves what was sent to Sent, now, without waiting
    /// for backoff. Waits for background sending of the account to pause first. Reports
    /// the entries worked on, as they ended up, and why the SMTP server couldn't be used
    /// if it couldn't; failures are recorded there, not returned.
    pub async fn flush_outbox(&self, account: AccountId) -> Result<FlushReport> {
        self.shared
            .rt
            .run(send::flush(self.engine()?, account, false))
            .await
    }

    /// Tries a failed or unknown send again (an unknown one may then arrive twice), or
    /// saving an accepted one to Sent. Due at once.
    pub async fn retry_outbox(&self, id: OutboxId) -> Result<OutboxEntry> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(async move { send::retry(&engine, id).await })
            .await
    }

    /// For a send with an unknown outcome that the user found was delivered: it is only
    /// saved to Sent from now on.
    pub async fn mark_outbox_sent(&self, id: OutboxId) -> Result<OutboxEntry> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(async move { send::mark_sent(&engine, id).await })
            .await
    }

    /// Removes the entry. If the message never went out (queued, failed, unknown), its
    /// draft can be edited again; if it was sent, this only gives up saving it to Sent.
    /// A send of this entry in progress is waited for, and the decision applies to where
    /// it left the entry; one still waiting its turn goes at once. Returns the entry as
    /// it was.
    pub async fn cancel_outbox(&self, id: OutboxId) -> Result<OutboxEntry> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(async move { send::cancel(&engine, id).await })
            .await
    }

    /// Deletes stored bodies and attachments nothing refers to any more (after messages
    /// or accounts were removed). Safe to run at any time.
    pub async fn collect_garbage(&self) -> Result<GcReport> {
        let storage = self.engine()?.storage();
        self.shared
            .rt
            .run_blocking(move || storage.collect_garbage())
            .await
    }

    /// Writes a backup of what no server has to the new file `dest`: the accounts and
    /// sending addresses, rules, blocked senders, drafts and the outbox, with the config
    /// directory's settings if `options` names it. No mail (a sync brings it back) unless
    /// `options` ask for it ([`BackupScope::Full`](crate::BackupScope::Full)): then what
    /// is kept of it here goes along, and the file is about as large as the data
    /// directory. No sign-in with a provider; the passwords only if `options` has a
    /// passphrase, which the file is then encrypted with. Returns what the file says of
    /// itself. The engine goes on working meanwhile. Fails with
    /// [`Error::AlreadyExists`] rather than write over a file, unless `options` says to.
    ///
    /// `job` follows it and stops it: it fails with [`Error::Cancelled`] then, and no
    /// file is left.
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

    /// Reads the backup `file` and checks it, to take the place of what the data
    /// directory holds when the engine next opens: the frontend closes this engine and
    /// opens another (the app restarts). Until then nothing has changed, and what the
    /// engine does meanwhile is lost with the data replaced. Fails with
    /// [`Error::Backup`] if the file can't be restored.
    ///
    /// In the restored data, messages that were waiting to be sent are held back
    /// ([`OutboxStatus::Unknown`](crate::OutboxStatus::Unknown)): the computer the backup came from has most likely
    /// sent them. Accounts whose passwords aren't in this computer's keyring report a
    /// rejected login until given again ([`set_account_password`](Self::set_account_password),
    /// [`oauth_sign_in_again`](Self::oauth_sign_in_again)).
    ///
    /// A backup encrypted with a passphrase ([`backup::is_encrypted`]) takes it, and
    /// fails with [`Error::WrongPassphrase`] on another. The passwords in it go into the
    /// keyring now, in entries of their own, and out of it again if the restore is given
    /// up on.
    ///
    /// The backup's files of the config directory are the caller's to put back
    /// ([`StagedRestore::write_config`]).
    ///
    /// `job` follows the reading of the file (one with the mail in it takes a while),
    /// and stops it until the file is read and checked: [`Error::Cancelled`], nothing
    /// staged.
    pub async fn stage_restore(
        &self,
        file: impl Into<PathBuf>,
        passphrase: Option<SecretString>,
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
                backup::stage(&file, passphrase.as_ref(), to)
            })
            .await
    }

    /// Writes `contents` to a new file in [`Config::handoff_dir`], readable by this user
    /// only, for another program (a browser) to open, and returns its path. The file is
    /// left there: the other program reads it after this returns. It goes when the engine
    /// next opens, or when a later hand-off finds it older than ten minutes.
    pub async fn hand_off(&self, extension: &str, contents: Vec<u8>) -> Result<PathBuf> {
        let engine = self.engine()?;
        let dir = self.config().handoff_dir();
        let suffix = format!(".{extension}");
        self.shared
            .rt
            .run_blocking(move || {
                // Held until written: the engine holds the data directory's lock.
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
}

/// Each account's INBOX (on Gmail, the INBOX label), where it has one.
fn inboxes(db: &Db<'_>) -> catmail_store::Result<Vec<Folder>> {
    let mut inboxes = Vec::new();
    for account in db.accounts().list()? {
        let folders = db.folders().list(account.id)?;
        inboxes.extend(special_folder(&folders, FolderRole::Inbox).cloned());
    }
    Ok(inboxes)
}

fn inbox_ids(db: &Db<'_>) -> catmail_store::Result<Vec<FolderId>> {
    Ok(inboxes(db)?.iter().map(|f| f.id).collect())
}

/// What an editor changes the draft it has open through, from
/// [`MailClient::edit_draft`]: its changes to that draft go through while the
/// [`EditMark`] keeps everyone else's out. Cheap to clone.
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

    /// [`MailClient::update_draft`], as the editor: an editor saves everything it shows
    /// ([`DraftChanges::all`]).
    pub async fn update(&self, changes: DraftChanges) -> Result<Draft> {
        let draft = self.draft;
        self.client.update_as(draft, changes, Some(draft)).await
    }

    /// [`MailClient::attach_file`], as the editor.
    pub async fn attach_file(&self, file: impl Into<NewFile>) -> Result<DraftAttachment> {
        let draft = self.draft;
        Ok(self
            .client
            .attach_as(draft, file.into(), Some(draft), false)
            .await?
            .0)
    }

    /// An image for the draft's HTML: attached like a file
    /// ([`attach_file`](Self::attach_file)), with a Content-ID the HTML shows it by
    /// (`cid:`). Sent only while the HTML has it. The file must be named as an image
    /// ([`named_as_image`](crate::named_as_image)). Returns the attachment, and the file
    /// its content is in, as [`images`](Self::images) does.
    pub async fn attach_image(
        &self,
        file: impl Into<NewFile>,
    ) -> Result<(DraftAttachment, PathBuf)> {
        let draft = self.draft;
        self.client
            .attach_as(draft, file.into(), Some(draft), true)
            .await
    }

    /// The images of the draft's HTML, to show them: each one's Content-ID, and the file
    /// its content is in, which stays as it is while the attachment does. Not to be
    /// changed.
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

    /// Removes the images the draft's HTML no longer shows, once the editor is done with
    /// it (closing, sending): until then its undo can bring them back.
    pub async fn drop_unshown_images(&self) -> Result<()> {
        let (draft, engine) = (self.draft, self.client.engine()?);
        self.client
            .shared
            .rt
            .run(async move { drafts::drop_unshown_images(&engine, draft, Some(draft)).await })
            .await
    }

    /// [`MailClient::send_draft`], as the editor.
    pub async fn send(&self) -> Result<OutboxEntry> {
        let draft = self.draft;
        self.client.send_as(draft, Some(draft), None).await
    }

    /// [`MailClient::remove_draft_attachment`], as the editor: only one of its draft's.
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
            // Its own runtime, as the GUI's; background tasks hold the engine weakly.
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
        // Closed means the data directory is free again.
        open().unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_engine_resumes_once_the_wall_clock_jumps_ahead() {
        let dir = tempfile::tempdir().unwrap();
        let client = open_client(dir.path(), Arc::new(MemorySecrets::default()));
        // How far the wall clock is set ahead of the real one.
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

        // The frontend resumes first; the jump is noticed after. Locked, so no reading
        // falls in between.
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
