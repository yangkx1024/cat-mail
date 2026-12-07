//! Manages logged-in IMAP and SMTP connections and IMAP session reuse
//! ([`with_session`], [`on_session`], [`with_session_redone`]).
//!
//! On-demand requests (bodies, attachments, saving to Sent, op replay, and opening a
//! folder) borrow a connection from the account's [`Pool`](crate::engine::pool::Pool) so
//! opening messages sequentially does not re-authenticate each time. Full sync and
//! background sync maintain dedicated connections that follow the same reuse rules.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use catmail_proto::imap::{Session, TextSearch};
use catmail_proto::{Credentials, Secret, smtp};
use catmail_store::{Db, DraftSnapshot, SmtpAnnounced};
use catmail_types::{
    Account, AccountAuth, AccountId, Address, DraftId, Event, IdentityId, ServerConfig,
};
use secrecy::SecretString;

use crate::engine::Engine;
use crate::engine::oauth::tokens::{OAuthLogin, access_token};
use crate::task::blocking;
use crate::{Error, Result};

/// Timeout per network read or write (not per IMAP/SMTP command).
pub(crate) const IO_TIMEOUT: Duration = Duration::from_secs(60);

/// Opens an IMAP connection to the account's server and logs in.
///
/// Updates stored server capabilities if they changed: `APPENDLIMIT` (which servers can
/// change over time), whether the server is Gmail (used early by identities to decide
/// whether the server auto-saves to Sent), and whether it supports text search (so
/// searches skip connecting if unsupported). If persisting capabilities fails, the
/// previous values stay in place because sending checks limits anyway and searches
/// re-detect text search support.
pub(crate) async fn connect(engine: &Arc<Engine>, account_id: AccountId) -> Result<Session> {
    let (account, mut credentials, recorded, mut bearer) =
        account_credentials(engine, account_id).await?;
    let began = Instant::now();
    let session = match login(engine, &account.imap, &credentials).await {
        Ok(session) => session,
        Err(e) => {
            another_token(engine, &mut credentials, bearer.as_mut(), e).await?;
            login(engine, &account.imap, &credentials).await?
        }
    };
    tracing::info!(account = %account_id, host = %account.imap.host, took = ?began.elapsed(),
        "logged in to IMAP");
    let announced = Announced::of(&session);
    if recorded != announced {
        match engine
            .write(move |db| announced.record(db, account_id))
            .await
        {
            Ok(true) => engine.emit(Event::AccountChanged {
                account: account_id,
            }),
            Ok(false) => {}
            Err(e) => tracing::warn!(error = %e, "couldn't record what the server announced"),
        }
    }
    Ok(session)
}

/// Server capabilities announced on connect and stored for the account (see [`connect`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Announced {
    /// Largest message accepted by `APPEND`. `APPENDLIMIT=0` means `APPEND` is disabled
    /// (RFC 7889), so neither size limit nor attachment room applies because no copy is
    /// stored.
    pub append_limit: Option<u64>,
    /// True if the server advertises `X-GM-EXT-1` ([`Account::gmail_server`]).
    pub gmail: bool,
    /// True if the server greeting does not forbid text search (see `Session::text_search`).
    pub searches_text: bool,
}

/// Default capabilities assumed before the first connection.
impl Default for Announced {
    fn default() -> Self {
        Self {
            append_limit: None,
            gmail: false,
            searches_text: true,
        }
    }
}

impl Announced {
    pub fn of(session: &Session) -> Self {
        Self {
            append_limit: session.capabilities().append_limit().filter(|&l| l > 0),
            gmail: session.is_gmail(),
            searches_text: session.text_search() != TextSearch::Unsupported,
        }
    }

    /// Saves the announced capabilities and returns whether [`Account::gmail_server`]
    /// changed.
    pub fn record(self, db: &Db<'_>, account: AccountId) -> catmail_store::Result<bool> {
        let accounts = db.accounts();
        accounts.set_append_limit(account, self.append_limit)?;
        accounts.set_searches_text(account, self.searches_text)?;
        accounts.set_gmail_server(account, self.gmail)
    }
}

/// OAuth token source metadata accompanying bearer credentials.
#[derive(Clone)]
pub(crate) struct Bearer {
    login: OAuthLogin,
    /// True if this token was just refreshed, so a server rejection is not caused by an
    /// expired cached token.
    fresh: bool,
}

/// Handles a failed login `e` when using OAuth `credentials`. If the server rejected a
/// non-fresh access token ([`Error::SignInRejected`]), refreshes the token into
/// `credentials` so the caller can retry once, because providers can revoke or expire
/// tokens early. Otherwise returns `e`.
///
/// Takes mutable references instead of a login closure because a closure borrowing
/// server config cannot be proven `Send` across `.await` (see [`with_session`]).
async fn another_token(
    engine: &Arc<Engine>,
    credentials: &mut Credentials,
    bearer: Option<&mut Bearer>,
    e: Error,
) -> Result<()> {
    let (Error::SignInRejected(text), Some(bearer)) = (&e, bearer) else {
        return Err(e);
    };
    if bearer.fresh {
        return Err(e);
    }
    tracing::info!(account = %bearer.login.account, refused = %text,
        "the server turned down the access token; refreshing it");
    let stale = match &credentials.secret {
        Secret::Bearer(token) => Some(token.clone()),
        Secret::Password(_) => None,
    };
    let (token, _) = access_token(engine, &bearer.login, stale.as_ref()).await?;
    credentials.secret = Secret::Bearer(token);
    bearer.fresh = true;
    Ok(())
}

/// Maps authentication failure on bearer credentials to [`Error::SignInRejected`] so
/// UI prompts do not blame a password.
fn refused(credentials: &Credentials, e: Error) -> Error {
    match (e, &credentials.secret) {
        (Error::AuthFailed(text), Secret::Bearer(_)) => Error::SignInRejected(text),
        (e, _) => e,
    }
}

/// Persists a server size limit with `record`, logging and ignoring database errors (see
/// [`connect`]).
async fn record_limit(
    engine: &Arc<Engine>,
    record: impl FnOnce(&Db<'_>) -> catmail_store::Result<()> + Send + 'static,
) {
    if let Err(e) = engine.write(record).await {
        tracing::warn!(error = %e, "couldn't record the server's size limit");
    }
}

/// Loads the current state of `draft` and its sender address, or `None` if deleted.
pub(crate) fn draft_sender(
    db: &Db<'_>,
    draft: DraftId,
) -> catmail_store::Result<Option<(DraftSnapshot, Address)>> {
    let Some(snapshot) = db.drafts().snapshot(draft)? else {
        return Ok(None);
    };
    let d = &snapshot.draft;
    // The composite foreign key guarantees the identity belongs to the draft's account.
    let identity = db.identities().get(d.identity)?;
    Ok(identity.map(|identity| (snapshot, identity.address())))
}

/// Group of account identities that share the same SMTP server, username, and secret,
/// such as aliases hosted at one provider.
pub(crate) struct SmtpLogin {
    /// Each identity paired with its previously recorded SMTP capabilities.
    identities: Vec<(SendAs, Option<SmtpAnnounced>)>,
    server: ServerConfig,
    credentials: Credentials,
    /// Token source for OAuth accounts using the account's own login.
    bearer: Option<Bearer>,
}

impl SmtpLogin {
    pub fn identities(&self) -> impl Iterator<Item = &SendAs> {
        self.identities.iter().map(|(identity, _)| identity)
    }

    /// Opens an SMTP connection and logs in, persisting any changed capabilities (`SIZE`,
    /// `8BITMIME`) for every identity sharing this login (mirroring [`connect`]).
    pub async fn connect(&mut self, engine: &Arc<Engine>) -> Result<smtp::Session> {
        let session = match smtp_login(engine, &self.server, &self.credentials).await {
            Ok(session) => session,
            Err(e) => {
                another_token(engine, &mut self.credentials, self.bearer.as_mut(), e).await?;
                smtp_login(engine, &self.server, &self.credentials).await?
            }
        };
        let announced = announced(&session);
        let changed: Vec<_> = self
            .identities
            .iter_mut()
            .filter(|(_, recorded)| *recorded != Some(announced))
            .map(|(identity, recorded)| {
                *recorded = Some(announced);
                identity.id
            })
            .collect();
        if !changed.is_empty() {
            record_limit(engine, move |db| {
                changed.into_iter().try_for_each(|identity| {
                    db.identities().set_smtp_announced(identity, announced)
                })
            })
            .await;
        }
        Ok(session)
    }
}

/// Extracts SMTP capabilities relevant to sending from `session`.
pub(crate) fn announced(session: &smtp::Session) -> SmtpAnnounced {
    SmtpAnnounced {
        max_size: session.max_size(),
        eight_bit_mime: session.eight_bit_mime(),
    }
}

#[derive(Clone)]
pub(crate) struct SendAs {
    pub id: IdentityId,
    pub email: String,
}

/// Groups `identities` by SMTP login in the order each login first appears. Missing
/// identities or unreadable passwords are returned as per-identity errors.
///
/// Identities that share a server and username but have different passwords stay separate
/// so one stale password does not block another identity from sending.
pub(crate) async fn smtp_logins(
    engine: &Arc<Engine>,
    account: AccountId,
    identities: Vec<IdentityId>,
) -> Result<Vec<std::result::Result<SmtpLogin, (SendAs, Error)>>> {
    let found = engine
        .read(move |db| {
            identities
                .into_iter()
                .map(|identity| Ok((identity, db.identities().sending(account, identity)?)))
                .collect::<catmail_store::Result<Vec<_>>>()
        })
        .await?;
    let mut logins: Vec<std::result::Result<SmtpLogin, _>> = Vec::new();
    // Cache keyring lookups and load the account's login at most once for all aliases
    // that share it.
    let mut passwords: HashMap<String, SecretString> = HashMap::new();
    let mut account_login: Option<(Secret, Option<Bearer>)> = None;
    for (identity, sending) in found {
        // Missing identities have no address and need none because nothing is recorded for them.
        let email = sending.as_ref().map(|s| s.identity.email.clone());
        let send_as = SendAs {
            id: identity,
            email: email.unwrap_or_default(),
        };
        let Some(sending) = sending else {
            logins.push(Err((send_as, Error::IdentityNotFound(identity))));
            continue;
        };
        let got =
            match sending.own_key {
                Some(key) => match passwords.get(&key) {
                    Some(password) => Ok(password.clone()),
                    None => password(engine, key.clone(), &sending.identity.email)
                        .await
                        .map(|password| passwords.entry(key).or_insert(password).clone()),
                }
                .map(|password| (Secret::Password(password), None)),
                None => match &account_login {
                    Some(login) => Ok(login.clone()),
                    None => account_credentials(engine, account).await.map(
                        |(_, credentials, _, bearer)| {
                            account_login.insert((credentials.secret, bearer)).clone()
                        },
                    ),
                },
            };
        let (secret, bearer) = match got {
            Ok(got) => got,
            Err(e) => {
                logins.push(Err((send_as, e)));
                continue;
            }
        };
        let server = sending.identity.smtp;
        let credentials = Credentials {
            username: sending.identity.username,
            secret,
        };
        let shared = logins.iter_mut().flatten().find(|login| {
            login.server == server
                && login.credentials.username == credentials.username
                && login.credentials.secret == credentials.secret
        });
        match shared {
            Some(login) => login.identities.push((send_as, sending.smtp)),
            None => logins.push(Ok(SmtpLogin {
                identities: vec![(send_as, sending.smtp)],
                server,
                credentials,
                bearer,
            })),
        }
    }
    Ok(logins)
}

pub(crate) async fn smtp_login(
    engine: &Engine,
    server: &ServerConfig,
    credentials: &Credentials,
) -> Result<smtp::Session> {
    let mut session = smtp::Session::connect(server, &engine.tls()?, IO_TIMEOUT).await?;
    match session.login(credentials).await {
        Ok(()) => Ok(session),
        Err(e) => Err(refused(credentials, e.into())),
    }
}

/// Loads the account row, login credentials (plus OAuth token source if applicable),
/// and the server capabilities recorded on the last connection.
async fn account_credentials(
    engine: &Arc<Engine>,
    account_id: AccountId,
) -> Result<(Account, Credentials, Announced, Option<Bearer>)> {
    let ((account, secret_key), recorded) = engine
        .read(move |db| {
            let accounts = db.accounts();
            let found = accounts
                .get(account_id)?
                .zip(accounts.secret_key(account_id)?);
            let (append_limit, searches_text) = (
                accounts.append_limit(account_id)?,
                accounts.searches_text(account_id)?,
            );
            Ok(found.map(|(account, key)| {
                let recorded = Announced {
                    append_limit,
                    gmail: account.gmail_server,
                    searches_text,
                };
                ((account, key), recorded)
            }))
        })
        .await?
        .ok_or_else(|| Error::AccountNotFound(account_id.to_string()))?;
    let username = account.username.clone();
    let (credentials, bearer) = match account.auth {
        AccountAuth::Password => {
            let password = password(engine, secret_key, &account.email).await?;
            (Credentials::password(username, password), None)
        }
        AccountAuth::OAuth(provider) => {
            let login = OAuthLogin {
                account: account_id,
                provider,
                key: secret_key,
            };
            let (token, fresh) = access_token(engine, &login, None).await?;
            let bearer = Bearer { login, fresh };
            (Credentials::bearer(username, token), Some(bearer))
        }
    };
    Ok((account, credentials, recorded, bearer))
}

/// Reads the password stored under `secret_key` for `email`, returning
/// [`Error::NoPassword`] if missing.
async fn password(engine: &Arc<Engine>, secret_key: String, email: &str) -> Result<SecretString> {
    let storage = engine.storage();
    blocking(move || storage.secret(&secret_key))
        .await?
        .ok_or_else(|| Error::NoPassword(email.to_owned()))
}

pub(crate) async fn login(
    engine: &Engine,
    server: &ServerConfig,
    credentials: &Credentials,
) -> Result<Session> {
    let mut session = Session::connect(server, &engine.tls()?, IO_TIMEOUT).await?;
    match session.login(credentials).await {
        Ok(()) => Ok(session),
        Err(e) => Err(refused(credentials, e.into())),
    }
}

/// Runs `op` using an idle pooled connection or a new one, returning healthy connections
/// to the pool afterward; see [`on_session`].
///
/// Pass an `async move` closure that owns its captures (for example, a cloned `Arc<Engine>`
/// instead of `&Engine`). Because `op` borrows `&mut Session` with a higher-ranked
/// lifetime, holding another borrowed reference across `.await` prevents rustc from
/// proving the returned future is `Send`.
pub(crate) async fn with_session<T>(
    engine: &Arc<Engine>,
    account: AccountId,
    mut op: impl AsyncFnMut(&mut Session) -> Result<T>,
) -> Result<T> {
    pooled(engine, account, false, async move |session, _| {
        op(session).await
    })
    .await
}

/// Variant of [`with_session`] for operations that might succeed on the server before the
/// response is lost. Also retries once if a fresh connection drops mid-operation, and
/// passes `again = true` on retries so `op` inspects server state before repeating work.
pub(crate) async fn with_session_redone<T>(
    engine: &Arc<Engine>,
    account: AccountId,
    op: impl AsyncFnMut(&mut Session, bool) -> Result<T>,
) -> Result<T> {
    pooled(engine, account, true, op).await
}

async fn pooled<T>(
    engine: &Arc<Engine>,
    account: AccountId,
    redo_new: bool,
    op: impl AsyncFnMut(&mut Session, bool) -> Result<T>,
) -> Result<T> {
    let pool = engine.pool(account);
    let mut slot = pool.take();
    let result = trying(engine, account, &mut slot, redo_new, op).await;
    if let Some(session) = slot
        && result.as_ref().err().is_none_or(|e| !e.breaks_connection())
    {
        pool.put(session);
    }
    result
}

/// Runs `op` on the session in `slot` (replacing stale connections that fail
/// [`Engine::usable`]) or connects a new one. If the existing session turns out to be
/// disconnected (not merely returning a server refusal), retries `op` once on a fresh
/// connection.
pub(crate) async fn on_session<T>(
    engine: &Arc<Engine>,
    account: AccountId,
    slot: &mut Option<Session>,
    mut op: impl AsyncFnMut(&mut Session) -> Result<T>,
) -> Result<T> {
    trying(engine, account, slot, false, async move |session, _| {
        op(session).await
    })
    .await
}

/// Runs `op` as [`on_session`] does, and when `redo_new` is true, retries once more if a
/// newly opened connection also disconnects. Passes `again` to `op` on any retry.
async fn trying<T>(
    engine: &Arc<Engine>,
    account: AccountId,
    slot: &mut Option<Session>,
    redo_new: bool,
    mut op: impl AsyncFnMut(&mut Session, bool) -> Result<T>,
) -> Result<T> {
    if slot.as_ref().is_some_and(|s| !engine.usable(s)) {
        tracing::info!(%account, "connection from before a sleep; reconnecting");
        *slot = None;
    }
    let mut again = false;
    if let Some(session) = slot {
        match op(session, again).await {
            // Reconnect rather than taking another idle connection, which is likely dead too.
            Err(e) if e.is_disconnected() => {
                tracing::info!(%account, error = %e, "reused connection was dead; reconnecting");
                again = true;
            }
            result => return result,
        }
    }
    *slot = None;
    let session = slot.insert(connect(engine, account).await?);
    match op(session, again).await {
        Err(e) if redo_new && e.is_disconnected() => {
            tracing::info!(%account, error = %e, "new connection broke; trying again");
            *slot = None;
            let session = slot.insert(connect(engine, account).await?);
            op(session, true).await
        }
        result => result,
    }
}
