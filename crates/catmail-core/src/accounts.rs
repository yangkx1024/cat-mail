//! Account and sending-identity lifecycle: creation, verification, credential updates,
//! and removal.
//!
//! Account creation writes the keyring entry before inserting the database row that names
//! it ([`Storage::insert_with_secret`](crate::engine::storage::Storage::insert_with_secret)).
//! Removal deletes the row (`RETURNING secret_key`) before deleting the keyring entry.
//! Replacing a password overwrites the entry named by the row and never writes after
//! removal.

use std::sync::Arc;
use std::time::Instant;

use catmail_proto::imap::Session;
use catmail_proto::{Credentials, Secret};
use catmail_store::{Db, SmtpAnnounced};
use catmail_types::{
    Account, AccountAuth, AccountId, Event, Identity, IdentityId, NewAccount, NewIdentity,
    ServerConfig,
};
use secrecy::{ExposeSecret, SecretString};

use crate::engine::Engine;
use crate::engine::connection::Announced;
use crate::engine::oauth::Provider;
use crate::engine::oauth::tokens::TokenSlot;
use crate::task::{blocking, now};
use crate::{
    Error, Result, body::prefetch, drafts, drafts::addresses, engine::connection, sync::watch,
};

/// Controls whether [`MailClient::add_account`](crate::MailClient::add_account) and
/// [`MailClient::add_identity`](crate::MailClient::add_identity) verify credentials against
/// the mail servers before storing anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verify {
    /// Log in to the servers first; fail without storing anything if login fails.
    Login,
    /// Store the account or identity without contacting the servers (for offline use or
    /// unready servers).
    Skip,
}

/// Starts per-account background tasks (sync and body prefetch) after adding an account or
/// recovering from a failed removal.
///
/// Must be called from inside the engine runtime.
fn spawn_background(engine: &Arc<Engine>, account: AccountId) {
    watch::spawn(engine, account);
    prefetch::spawn(engine, account);
}

/// Normalizes and validates a new account before storing it or contacting servers.
pub(crate) fn check_new_account(new: &mut NewAccount, password: &SecretString) -> Result<()> {
    new.display_name = drafts::clean_name(new.display_name.as_deref());
    validate_new_account(new)?;
    check_password(password)
}

/// Normalizes and validates a new sending identity before storing it or contacting servers.
pub(crate) fn check_new_identity(new: &mut NewIdentity, password: &SecretString) -> Result<()> {
    new.display_name = drafts::clean_name(new.display_name.as_deref());
    validate_new_identity(new)?;
    check_password(password)
}

/// Stores a validated account and its password; see
/// [`MailClient::add_account`](crate::MailClient::add_account).
pub(crate) async fn add_account(
    engine: Arc<Engine>,
    new: NewAccount,
    password: SecretString,
    verify: Verify,
) -> Result<Account> {
    let credentials = Credentials::password(new.username.clone(), password.clone());
    add(
        engine,
        new,
        AccountAuth::Password,
        password,
        credentials,
        verify,
        None,
    )
    .await
}

/// Stores a validated account using `auth` and writes `secret` to the keyring.
///
/// When `verify` is [`Verify::Login`], logs in with `credentials` first. If `credentials`
/// holds an access token with `expires`, caches it so the engine does not refresh right
/// away.
pub(crate) async fn add(
    engine: Arc<Engine>,
    new: NewAccount,
    auth: AccountAuth,
    secret: SecretString,
    credentials: Credentials,
    verify: Verify,
    expires: Option<Instant>,
) -> Result<Account> {
    let (smtp, session) = match verify {
        Verify::Login => {
            let checked = check_account(&engine, &new, &credentials).await;
            let (smtp, session) = checked.inspect_err(|e| {
                tracing::warn!(
                    imap = %server(&new.imap),
                    smtp = %server(&new.smtp),
                    error = %e,
                    "couldn't sign in to a new account"
                );
            })?;
            (Some(smtp), Some(session))
        }
        Verify::Skip => (None, None),
    };
    let announced = session.as_ref().map(Announced::of).unwrap_or_default();
    let refresh = secret.clone();
    let saves_sent = match auth {
        AccountAuth::OAuth(provider) => Provider::of(provider).saves_sent,
        AccountAuth::Password => false,
    };
    let inserted = blocking({
        let storage = engine.storage();
        move || {
            storage.insert_with_secret("account", &new.email, &secret, |key| {
                storage.write(|db| {
                    let account = db.insert_account(&new, auth, key)?;
                    announced.record(db, account.id)?;
                    db.accounts()
                        .set_server_saves_sent(account.id, saves_sent)?;
                    if let Some(own) = db.identities().default_of(account.id)?
                        && let Some(smtp) = smtp
                    {
                        db.identities().set_smtp_announced(own, smtp)?;
                    }
                    Ok(Account {
                        gmail_server: announced.gmail,
                        server_saves_sent: saves_sent,
                        ..account
                    })
                })
            })
        }
    })
    .await;
    let account = match inserted {
        Ok(account) => account,
        Err(e) => {
            if let Some(session) = session {
                session.logout().await;
            }
            return Err(e);
        }
    };
    if let (Some(expires), Secret::Bearer(access)) = (expires, credentials.secret) {
        let mut tokens = engine.tokens(account.id).await;
        tokens.signed_in(refresh, access, expires);
    }
    engine.emit(Event::AccountAdded {
        account: account.id,
    });
    // Leave the verified session in the pool for background sync or the next request.
    if let Some(session) = session {
        engine.pool(account.id).put(session);
    }
    spawn_background(&engine, account.id);
    Ok(account)
}

/// Stores an additional sending identity for `account`; see
/// [`MailClient::add_identity`](crate::MailClient::add_identity).
pub(crate) async fn add_identity(
    engine: Arc<Engine>,
    account: AccountId,
    new: NewIdentity,
    password: SecretString,
    verify: Verify,
) -> Result<Identity> {
    let smtp = match verify {
        Verify::Login => check_identity(&engine, &new, &password)
            .await
            .inspect_err(|e| {
                tracing::warn!(
                    %account,
                    smtp = %server(&new.smtp),
                    error = %e,
                    "couldn't sign in for a new sending address"
                );
            })
            .map(Some)?,
        Verify::Skip => None,
    };
    let identity = blocking({
        let storage = engine.storage();
        move || {
            storage.insert_with_secret("identity", &new.email, &password, |key| {
                storage
                    .write(|db| db.identities().insert(account, &new, key, smtp))?
                    .ok_or_else(|| Error::AccountNotFound(account.to_string()))
            })
        }
    })
    .await?;
    engine.emit(Event::AccountChanged { account });
    Ok(identity)
}

/// See [`MailClient::set_account_password`](crate::MailClient::set_account_password).
pub(crate) async fn set_account_password(
    engine: Arc<Engine>,
    account: AccountId,
    password: SecretString,
    verify: Verify,
) -> Result<()> {
    let (found, key) = engine
        .read(move |db| {
            let accounts = db.accounts();
            Ok(accounts.get(account)?.zip(accounts.secret_key(account)?))
        })
        .await?
        .ok_or_else(|| Error::AccountNotFound(account.to_string()))?;
    if let AccountAuth::OAuth(provider) = found.auth {
        return Err(Error::InvalidInput(format!(
            "{} signs in with {}, not with a password",
            found.email,
            provider.name()
        )));
    }
    let session = match verify {
        Verify::Login => {
            let credentials = Credentials::password(found.username.clone(), password.clone());
            let login = connection::login(&engine, &found.imap, &credentials).await;
            Some(login.inspect_err(|e| {
                tracing::warn!(
                    %account,
                    imap = %server(&found.imap),
                    error = %e,
                    "couldn't sign in with the password given again"
                );
            })?)
        }
        Verify::Skip => None,
    };
    // Password accounts never undergo background token refresh, so no refresh lock is needed.
    let stored = blocking({
        let storage = engine.storage();
        move || storage.replace_secret(&key, &password, |db| db.accounts().secret_key(account))
    });
    let stored = stored.await.and_then(|kept| {
        let gone = || Error::AccountNotFound(account.to_string());
        kept.then_some(()).ok_or_else(gone)
    });
    if let Err(e) = stored {
        if let Some(session) = session {
            session.logout().await;
        }
        return Err(e);
    }
    tracing::info!(%account, "the account's password was given again");
    // Leave the verified session in the pool for background sync or the next request.
    if let Some(session) = session {
        engine.pool(account).put(session);
    }
    engine.signed_in_again(account).await
}

/// See [`MailClient::set_identity_password`](crate::MailClient::set_identity_password).
pub(crate) async fn set_identity_password(
    engine: Arc<Engine>,
    id: IdentityId,
    password: SecretString,
    verify: Verify,
) -> Result<()> {
    let sending = engine
        .read(move |db| {
            let identities = db.identities();
            let Some(identity) = identities.get(id)? else {
                return Ok(None);
            };
            identities.sending(identity.account_id, id)
        })
        .await?
        .ok_or(Error::IdentityNotFound(id))?;
    let identity = sending.identity;
    let Some(key) = sending.own_key else {
        return Err(Error::InvalidInput(format!(
            "{} sends with its account's login; change the account's password",
            identity.email
        )));
    };
    let account = identity.account_id;
    if verify == Verify::Login {
        let credentials = Credentials::password(identity.username.clone(), password.clone());
        let checked = check_smtp(&engine, &identity.smtp, &credentials).await;
        checked.inspect_err(|e| {
            tracing::warn!(
                %account,
                smtp = %server(&identity.smtp),
                error = %e,
                "couldn't sign in with a sending address's password given again"
            );
        })?;
    }
    let kept = blocking({
        let storage = engine.storage();
        move || {
            storage.replace_secret(&key, &password, |db| {
                let sending = db.identities().sending(account, id)?;
                Ok(sending.and_then(|sending| sending.own_key))
            })
        }
    })
    .await?;
    if !kept {
        return Err(Error::IdentityNotFound(id));
    }
    tracing::info!(%account, identity = %id, "a sending address's password was given again");
    engine.identity_signed_in_again(account, id).await
}

/// Applies `change` to an identity and emits change events, returning
/// [`Error::IdentityNotFound`] if the identity does not exist (blocking).
pub(crate) fn update_identity(
    engine: &Engine,
    id: IdentityId,
    change: impl FnOnce(&Db<'_>) -> catmail_store::Result<Option<(AccountId, usize)>>,
) -> Result<()> {
    let (account, drafts) = engine
        .storage()
        .write(change)?
        .ok_or(Error::IdentityNotFound(id))?;
    engine.emit(Event::AccountChanged { account });
    if drafts > 0 {
        drafts::changed(engine, account);
    }
    Ok(())
}

/// See [`MailClient::remove_identity`](crate::MailClient::remove_identity) (blocking).
pub(crate) fn remove_identity(engine: &Engine, id: IdentityId) -> Result<()> {
    let storage = engine.storage();
    let deleted = storage
        .write(|db| db.delete_identity(id, now()))?
        .ok_or(Error::IdentityNotFound(id))?;
    if let Some(key) = &deleted.secret_key {
        storage.forget_secret(key);
    }
    let account = deleted.account;
    engine.forget_identity(account, id);
    engine.emit(Event::AccountChanged { account });
    if deleted.drafts > 0 {
        drafts::changed(engine, account);
    }
    Ok(())
}

/// See [`MailClient::remove_account`](crate::MailClient::remove_account).
pub(crate) async fn remove_account(engine: Arc<Engine>, id: AccountId) -> Result<()> {
    let _stopped = engine.start_removal(id).await;
    // Hold the token slot while deleting keyring entries so an in-flight refresh cannot
    // recreate them.
    let mut tokens = engine.tokens(id).await;
    let result = blocking({
        let engine = engine.clone();
        move || {
            let storage = engine.storage();
            let deleted = storage.write(|db| {
                // Deleting the account cascades to its identities and rules.
                let identities = db.identities().secret_keys(id)?;
                let had_rules = !db.rules().list(Some(id))?.is_empty();
                Ok((db.accounts().delete(id)?).map(|key| (key, identities, had_rules)))
            })?;
            let Some((secret_key, identities, had_rules)) = deleted else {
                return Err(Error::AccountNotFound(id.to_string()));
            };
            for key in std::iter::once(secret_key).chain(identities) {
                storage.forget_secret(&key);
            }
            engine.emit(Event::AccountRemoved { account: id });
            if had_rules {
                engine.emit(Event::RulesChanged { account: id });
            }
            Ok(())
        }
    })
    .await;
    if result.is_ok() {
        *tokens = TokenSlot::default();
    }
    if let Err(e) = &result {
        // Removal failed before deleting anything; restore background sync.
        engine.cancel_removal(id);
        if !matches!(e, Error::AccountNotFound(_)) {
            spawn_background(&engine, id);
        }
    }
    result
}

pub(crate) fn check_password(password: &SecretString) -> Result<()> {
    if password.expose_secret().is_empty() {
        return Err(Error::InvalidInput("password must not be empty".into()));
    }
    Ok(())
}

/// Logs in to the account's IMAP and SMTP servers concurrently, quits SMTP, and returns
/// the announced SMTP capabilities alongside the open IMAP session.
async fn check_account(
    engine: &Engine,
    new: &NewAccount,
    credentials: &Credentials,
) -> Result<(SmtpAnnounced, Session)> {
    // Report the IMAP failure if both fail, without waiting for SMTP.
    let mut imap = std::pin::pin!(connection::login(engine, &new.imap, credentials));
    let mut smtp = std::pin::pin!(check_smtp(engine, &new.smtp, credentials));
    let (session, smtp) = tokio::select! {
        session = &mut imap => (session?, smtp.await),
        smtp = &mut smtp => (imap.await?, smtp),
    };
    match smtp {
        Ok(smtp) => Ok((smtp, session)),
        Err(e) => {
            session.logout().await;
            Err(e)
        }
    }
}

async fn check_identity(
    engine: &Engine,
    new: &NewIdentity,
    password: &SecretString,
) -> Result<SmtpAnnounced> {
    let credentials = Credentials::password(new.username.clone(), password.clone());
    check_smtp(engine, &new.smtp, &credentials).await
}

/// Formats a server endpoint for logs without exposing email addresses or usernames.
fn server(server: &ServerConfig) -> String {
    format!("{}:{} {}", server.host, server.port, server.security)
}

/// Logs in to `server`, records its announced capabilities, and quits; wraps failures in
/// [`Error::OutgoingServer`].
async fn check_smtp(
    engine: &Engine,
    server: &ServerConfig,
    credentials: &Credentials,
) -> Result<SmtpAnnounced> {
    let session = connection::smtp_login(engine, server, credentials)
        .await
        .map_err(|e| Error::OutgoingServer(Box::new(e)))?;
    let announced = connection::announced(&session);
    session.quit().await;
    Ok(announced)
}

fn validate_new_identity(new: &NewIdentity) -> Result<()> {
    // Validated as a header/envelope address because it goes into `MAIL FROM` and `From`.
    addresses::check_address(&new.email)?;
    if new.username.is_empty() {
        return Err(Error::InvalidInput("username must not be empty".into()));
    }
    validate_server("SMTP", &new.smtp)
}

fn validate_new_account(new: &NewAccount) -> Result<()> {
    let invalid = |msg: &str| Err(Error::InvalidInput(msg.into()));
    // Only check basic syntax here; non-ASCII addresses can still read mail and are rejected
    // at send time.
    let Some((local, domain)) = new.email.split_once('@') else {
        return invalid("email must contain `@`");
    };
    if local.is_empty() || domain.is_empty() {
        return invalid("email must have a local part and a domain");
    }
    if new.username.is_empty() {
        return invalid("username must not be empty");
    }
    validate_server("IMAP", &new.imap)?;
    validate_server("SMTP", &new.smtp)
}

fn validate_server(proto: &str, server: &ServerConfig) -> Result<()> {
    if server.host.is_empty() {
        return Err(Error::InvalidInput(format!(
            "{proto} host must not be empty"
        )));
    }
    if server.port == 0 {
        return Err(Error::InvalidInput(format!("{proto} port must not be 0")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use tokio::runtime::Handle;

    use super::*;
    use crate::client::fixtures::{client_with_account, new_account, open_client, secret_key};
    use crate::test_support::TestSecrets;
    use crate::{Config, MailClient, MemorySecrets, SecretStore};

    struct FailingSecrets;

    impl SecretStore for FailingSecrets {
        fn set(&self, _: &str, _: &SecretString) -> Result<()> {
            Err(Error::Secrets("locked".into()))
        }
        fn get(&self, _: &str) -> Result<Option<SecretString>> {
            Ok(None)
        }
        fn delete(&self, _: &str) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn account_lifecycle_on_shared_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(TestSecrets::default());
        let client = MailClient::builder(Config::with_data_dir(dir.path()))
            .runtime(Handle::current())
            .secrets(secrets.clone())
            .open()
            .unwrap();
        let mut events = client.subscribe();

        let account = client
            .add_account(new_account("a@example.com"), "hunter2".into(), Verify::Skip)
            .await
            .unwrap();
        assert_eq!(
            events.recv().await.unwrap(),
            Event::AccountAdded {
                account: account.id
            }
        );
        let key = secret_key(&client, account.id);
        assert_eq!(secrets.value(&key).as_deref(), Some("hunter2"));
        assert_eq!(client.list_accounts().await.unwrap(), vec![account.clone()]);

        client.remove_account(account.id).await.unwrap();
        assert_eq!(
            events.recv().await.unwrap(),
            Event::AccountRemoved {
                account: account.id
            }
        );
        assert_eq!(secrets.value(&key), None);
        assert!(matches!(
            client.remove_account(account.id).await,
            Err(Error::AccountNotFound(_))
        ));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn identity_passwords_are_kept_apart_and_removed_with_them() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(TestSecrets::default());
        let client = open_client(dir.path(), secrets.clone());
        let account = client
            .add_account(new_account("a@example.com"), "imap-pw".into(), Verify::Skip)
            .await
            .unwrap();
        let new = identity_at("news@example.com");
        let identity = client
            .add_identity(account.id, new.clone(), "api-key".into(), Verify::Skip)
            .await
            .unwrap();
        let key = |id| {
            client
                .engine()
                .unwrap()
                .storage()
                .read(|db| db.identities().sending(account.id, id))
                .unwrap()
                .unwrap()
                .own_key
                .unwrap()
        };
        assert_eq!(secrets.value(&key(identity.id)).as_deref(), Some("api-key"));
        assert_eq!(secrets.values().len(), 2);

        // Duplicate or missing-account failures must not leave an orphaned password.
        let again = client
            .add_identity(account.id, new.clone(), "other".into(), Verify::Skip)
            .await;
        assert!(matches!(again, Err(Error::AlreadyExists(_))), "{again:?}");
        let missing = client
            .add_identity(AccountId(99), new.clone(), "other".into(), Verify::Skip)
            .await;
        assert!(
            matches!(missing, Err(Error::AccountNotFound(_))),
            "{missing:?}"
        );
        assert_eq!(secrets.values().len(), 2);

        client.remove_identity(identity.id).await.unwrap();
        assert_eq!(secrets.values().len(), 1);
        assert!(matches!(
            client.remove_identity(identity.id).await,
            Err(Error::IdentityNotFound(_))
        ));

        client
            .add_identity(account.id, new, "api-key".into(), Verify::Skip)
            .await
            .unwrap();
        assert_eq!(secrets.values().len(), 2);
        client.remove_account(account.id).await.unwrap();
        assert!(
            secrets.values().is_empty(),
            "the identity's went with the account"
        );
    }

    fn identity_at(email: &str) -> NewIdentity {
        NewIdentity {
            email: email.into(),
            display_name: None,
            username: "resend".into(),
            smtp: new_account(email).smtp,
        }
    }

    /// Adds `news@example.com` to the account with its own SMTP login.
    async fn add_news(client: &MailClient, account: AccountId) -> Identity {
        client
            .add_identity(
                account,
                identity_at("news@example.com"),
                "api-key".into(),
                Verify::Skip,
            )
            .await
            .unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_password_given_again_is_written_over_its_entry() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(TestSecrets::default());
        let (client, account) =
            client_with_account(dir.path(), secrets.clone(), "a@example.com").await;
        let key = secret_key(&client, account);

        let set =
            |password: &str| client.set_account_password(account, password.into(), Verify::Skip);
        set("newer").await.unwrap();
        assert_eq!(secrets.value(&key).as_deref(), Some("newer"));
        assert_eq!(secrets.values().len(), 1, "the same entry");
        assert!(matches!(set("").await, Err(Error::InvalidInput(_))));
        let missing = client
            .set_account_password(AccountId(99), "pw".into(), Verify::Skip)
            .await;
        assert!(matches!(missing, Err(Error::AccountNotFound(_))));

        // The default identity shares the account's login.
        let own = client.list_identities(account).await.unwrap().remove(0);
        assert!(!own.own_login);
        let set_identity =
            |id, password: &str| client.set_identity_password(id, password.into(), Verify::Skip);
        let err = set_identity(own.id, "x").await.unwrap_err();
        assert!(err.to_string().contains("account's login"), "{err}");
        assert!(matches!(err, Error::InvalidInput(_)));

        let identity = add_news(&client, account).await;
        assert!(identity.own_login);
        set_identity(identity.id, "newer-key").await.unwrap();
        let mut stored = secrets.values();
        stored.sort();
        assert_eq!(stored, ["newer", "newer-key"]);
        assert!(matches!(
            set_identity(identity.id, "").await,
            Err(Error::InvalidInput(_))
        ));
        assert!(matches!(
            set_identity(IdentityId(99), "x").await,
            Err(Error::IdentityNotFound(_))
        ));

        // Refuse password updates once the account or identity has been removed.
        client.remove_account(account).await.unwrap();
        assert!(matches!(set("pw").await, Err(Error::AccountNotFound(_))));
        assert!(matches!(
            set_identity(identity.id, "x").await,
            Err(Error::IdentityNotFound(_))
        ));
        assert!(secrets.values().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_password_written_after_its_identity_went_goes_again() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(TestSecrets::default());
        let (client, account) =
            client_with_account(dir.path(), secrets.clone(), "a@example.com").await;
        let identity = add_news(&client, account).await;

        let held = secrets.hold_writes();
        let set = tokio::spawn({
            let client = client.clone();
            async move {
                client
                    .set_identity_password(identity.id, "newer".into(), Verify::Skip)
                    .await
            }
        });
        // While the write is paused, delete the row and its keyring entry.
        secrets.write_held().await;
        client.remove_identity(identity.id).await.unwrap();
        drop(held);
        let set = set.await.unwrap();
        assert!(matches!(set, Err(Error::IdentityNotFound(_))), "{set:?}");
        assert_eq!(secrets.values(), ["pw"], "only the account's");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_password_written_after_its_account_went_goes_again() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(TestSecrets::default());
        let (client, account) =
            client_with_account(dir.path(), secrets.clone(), "a@example.com").await;

        let held = secrets.hold_writes();
        let set = tokio::spawn({
            let client = client.clone();
            async move {
                client
                    .set_account_password(account, "newer".into(), Verify::Skip)
                    .await
            }
        });
        // While the write is paused, delete the row and its keyring entry.
        secrets.write_held().await;
        client.remove_account(account).await.unwrap();
        drop(held);
        let set = set.await.unwrap();
        assert!(matches!(set, Err(Error::AccountNotFound(_))), "{set:?}");
        assert!(secrets.values().is_empty(), "no orphaned credential");
    }

    #[test]
    fn secret_store_failure_rolls_back_account() {
        let dir = tempfile::tempdir().unwrap();
        let client = MailClient::builder(Config::with_data_dir(dir.path()))
            .secrets(Arc::new(FailingSecrets))
            .open()
            .unwrap();

        let result = pollster::block_on(client.add_account(
            new_account("a@example.com"),
            "pw".into(),
            Verify::Skip,
        ));
        assert!(matches!(result, Err(Error::Secrets(_))));
        assert!(
            pollster::block_on(client.list_accounts())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn rejects_invalid_input() {
        let dir = tempfile::tempdir().unwrap();
        let client = MailClient::builder(Config::with_data_dir(dir.path()))
            .secrets(Arc::new(MemorySecrets::default()))
            .open()
            .unwrap();

        let mut bad = new_account("no-at-sign");
        let r = pollster::block_on(client.add_account(bad.clone(), "pw".into(), Verify::Skip));
        assert!(matches!(r, Err(Error::InvalidInput(_))));

        bad.email = "a@example.com".into();
        bad.imap.port = 0;
        let r = pollster::block_on(client.add_account(bad, "pw".into(), Verify::Skip));
        assert!(matches!(r, Err(Error::InvalidInput(_))));

        let r = pollster::block_on(client.add_account(
            new_account("a@example.com"),
            "".into(),
            Verify::Skip,
        ));
        assert!(matches!(r, Err(Error::InvalidInput(_))));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn data_dirs_do_not_share_credentials() {
        let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let secrets = Arc::new(TestSecrets::default());
        let a = open_client(dir_a.path(), secrets.clone());
        let b = open_client(dir_b.path(), secrets.clone());

        let acc_a = a
            .add_account(new_account("a@example.com"), "pw-a".into(), Verify::Skip)
            .await
            .unwrap();
        let acc_b = b
            .add_account(new_account("b@example.com"), "pw-b".into(), Verify::Skip)
            .await
            .unwrap();
        assert_eq!(acc_a.id, acc_b.id, "both databases start at the same id");

        b.remove_account(acc_b.id).await.unwrap();
        assert_eq!(
            secrets.value(&secret_key(&a, acc_a.id)).as_deref(),
            Some("pw-a")
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn remove_during_add_leaves_no_orphaned_secret() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(TestSecrets::default());
        let client = open_client(dir.path(), secrets.clone());
        let held = secrets.hold_writes();

        let add = tokio::spawn({
            let client = client.clone();
            async move {
                client
                    .add_account(new_account("a@example.com"), "pw".into(), Verify::Skip)
                    .await
            }
        });
        // While the password write is paused, the database row must not be visible yet.
        secrets.write_held().await;
        let id = AccountId(1);
        assert!(matches!(
            client.remove_account(id).await,
            Err(Error::AccountNotFound(_))
        ));
        drop(held);
        assert_eq!(add.await.unwrap().unwrap().id, id);
        assert!(
            !client.engine().unwrap().cancellation(id).is_cancelled(),
            "the failed removal must not leave the new account marked removed"
        );

        client.remove_account(id).await.unwrap();
        assert!(secrets.values().is_empty(), "no orphaned credential");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn failed_insert_deletes_the_new_secret() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(TestSecrets::default());
        let client = open_client(dir.path(), secrets.clone());

        client
            .add_account(new_account("a@example.com"), "pw".into(), Verify::Skip)
            .await
            .unwrap();
        let dup = client
            .add_account(new_account("A@example.com"), "pw".into(), Verify::Skip)
            .await;
        assert!(matches!(dup, Err(Error::AlreadyExists(_))), "{dup:?}");
        assert_eq!(secrets.values().len(), 1);
    }
}
