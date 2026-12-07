//! OAuth 2.0 browser sign-in ([`SignIn`]) and grant handling ([`OAuthGrant`]) for
//! Microsoft and Google accounts (`docs/architecture/oauth.md`).
//!
//! Provider configurations and token refresh management live in `engine::oauth`.

mod addresses;

use std::sync::{Arc, Mutex as SyncMutex, Weak};
use std::time::{Duration, Instant};

use catmail_proto::Credentials;
use catmail_proto::oauth::{self, Authorization, IdToken, Loopback};
use catmail_types::{Account, AccountAuth, AccountId, NewAccount, OAuthProvider};
use secrecy::SecretString;
use tokio::runtime::Handle;
use tokio::sync::{Mutex, oneshot};
use tokio::task::JoinHandle;

use crate::engine::Engine;
use crate::engine::oauth::Provider;
use crate::engine::oauth::tokens::{expiry, store_refresh};
use crate::engine::runtime::run_on;
use crate::task::lock;
use crate::{Error, Result, Verify, accounts};

/// Maximum time to wait for the browser callback or a pasted redirect URL.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Active OAuth browser sign-in flow.
///
/// Spawns a background task on the engine runtime (holding only a weak engine reference)
/// that waits for the loopback callback on `127.0.0.1` or a pasted redirect URL,
/// exchanges the authorization code for tokens, and discovers sendable addresses when
/// adding a new account. Dropping `SignIn` aborts the task.
pub struct SignIn {
    provider: OAuthProvider,
    authorization: Arc<Authorization>,
    /// Background task producing the grant; consumed once by [`finish`](Self::finish).
    answer: Mutex<Option<JoinHandle<Result<OAuthGrant>>>>,
    /// Delivers a user-pasted redirect URL's authorization code or provider error.
    pasted: SyncMutex<Option<oneshot::Sender<Result<String>>>>,
}

impl SignIn {
    /// Starts an OAuth sign-in flow for `provider` bound to a fresh `127.0.0.1` loopback
    /// listener.
    ///
    /// `login_hint` pre-fills the provider's login field. When `adding` is true, also
    /// discovers sendable addresses for the new account (skipped during reauthorization).
    pub(crate) async fn begin(
        engine: Weak<Engine>,
        runtime: Handle,
        provider: OAuthProvider,
        login_hint: Option<String>,
        adding: bool,
    ) -> Result<Self> {
        let open = engine.upgrade().ok_or(Error::Closed)?;
        let (authorization, loopback) = run_on(&runtime, async move {
            let setup = open.oauth_setup(provider)?;
            let loopback = Loopback::bind().await?;
            let wanted = Provider::of(provider);
            let mut params = wanted.params.to_vec();
            if let Some(hint) = &login_hint {
                params.push(("login_hint", hint));
            }
            let authorization = Authorization::new(
                &setup.registration,
                loopback.redirect_uri(),
                wanted.scope,
                &params,
            )?;
            Ok((authorization, loopback))
        })
        .await?;
        let authorization = Arc::new(authorization);
        let (pasted, paste) = oneshot::channel();
        let answer = runtime.spawn({
            let authorization = authorization.clone();
            async move {
                let back = tokio::time::timeout(SIGN_IN_TIMEOUT, loopback.code(&authorization));
                let code = tokio::select! {
                    back = back => back.map_err(|_| Error::SignInTimedOut)??,
                    Ok(code) = paste => code?,
                };
                let engine = engine.upgrade().ok_or(Error::Closed)?;
                let (mut grant, id) = exchange(&engine, provider, &authorization, code).await?;
                if adding {
                    // Box the future so spawning `begin` stays compact.
                    Box::pin(addresses::find(&engine, &mut grant, &id)).await;
                }
                Ok(grant)
            }
        });
        Ok(Self {
            provider,
            authorization,
            answer: Mutex::new(Some(answer)),
            pasted: SyncMutex::new(Some(pasted)),
        })
    }

    /// Returns the authorization URL to open in a browser.
    pub fn url(&self) -> &str {
        self.authorization.url()
    }

    pub fn provider(&self) -> OAuthProvider {
        self.provider
    }

    /// Waits for the browser callback (or [`paste`](Self::paste)) and exchanges the code
    /// for an [`OAuthGrant`], timing out with [`Error::SignInTimedOut`] after 10 minutes.
    ///
    /// Dropping the returned future stops waiting without cancelling the background task, so
    /// callers can await [`finish`](Self::finish) again.
    pub async fn finish(&self) -> Result<OAuthGrant> {
        let mut answer = self.answer.lock().await;
        let waiting = answer
            .as_mut()
            .ok_or_else(|| Error::Conflict("the browser's answer was taken already".into()))?;
        // Join error indicates the runtime shut down before completion.
        let grant = waiting.await.map_err(|_| Error::Closed);
        *answer = None;
        grant?
    }

    /// Supplies a `redirected` URL pasted by the user when the browser cannot reach the
    /// loopback listener directly (for example, on another machine).
    ///
    /// Validates the URL like the loopback listener and forwards the authorization code (or
    /// provider refusal) to [`finish`](Self::finish); whichever of browser callback or
    /// `paste` arrives first wins. Rejects unrelated URLs without consuming the sign-in.
    pub fn paste(&self, redirected: &str) -> Result<()> {
        let answer = match self.authorization.code_from(redirected) {
            Err(oauth::Error::NotTheAnswer) => return Err(oauth::Error::NotTheAnswer.into()),
            answer => answer.map_err(Error::from),
        };
        if let Some(pasted) = lock(&self.pasted).take() {
            // Ignore send error if the browser callback already completed.
            let _ = pasted.send(answer);
        }
        Ok(())
    }
}

/// Exchanges authorization `code` for tokens and extracts the login username from the ID
/// token.
async fn exchange(
    engine: &Engine,
    provider: OAuthProvider,
    authorization: &Authorization,
    code: String,
) -> Result<(OAuthGrant, IdToken)> {
    let setup = engine.oauth_setup(provider)?;
    let wanted = Provider::of(provider);
    let tokens = authorization
        .exchange(&engine.token_client()?, &code, wanted.token_scope)
        .await?;
    let malformed = |what: &str| Error::from(oauth::Error::Malformed(what.into()));
    let id = tokens.id_token.ok_or_else(|| malformed("no ID token"))?;
    let username = id
        .claim(wanted.login_claim)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| malformed("no login name in the ID token"))?
        .to_owned();
    let refresh_token = tokens
        .refresh_token
        .ok_or_else(|| malformed("no refresh token"))?;
    tracing::info!(provider = provider.as_str(), token_endpoint = %setup.registration.token_url,
            "signed in");
    let grant = OAuthGrant {
        provider,
        name: id.claim("name").map(str::to_owned),
        addresses: username
            .contains('@')
            .then(|| username.clone())
            .into_iter()
            .collect(),
        username,
        refresh_token,
        access_token: tokens.access_token,
        expires: expiry(tokens.expires_in),
    };
    Ok((grant, id))
}

impl Drop for SignIn {
    fn drop(&mut self) {
        if let Some(answer) = self.answer.get_mut() {
            answer.abort();
        }
    }
}

/// Completed OAuth sign-in credentials passed to
/// [`MailClient::add_oauth_account`](crate::MailClient::add_oauth_account) or
/// [`MailClient::reauthorize`](crate::MailClient::reauthorize); tokens stay opaque in
/// `Debug`.
#[derive(Debug)]
pub struct OAuthGrant {
    provider: OAuthProvider,
    username: String,
    name: Option<String>,
    addresses: Vec<String>,
    refresh_token: SecretString,
    /// Initial access token cached so account verification skips an immediate refresh.
    access_token: SecretString,
    expires: Instant,
}

impl OAuthGrant {
    pub fn provider(&self) -> OAuthProvider {
        self.provider
    }

    /// Returns the login username used for IMAP and SMTP authentication.
    pub fn username(&self) -> &str {
        &self.username
    }

    /// Returns the user's display name from the ID token, if present.
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// Lists discovered sendable email addresses (recommended default first); empty if none
    /// were found so callers prompt the user (reauthorization populates only `username`).
    pub fn addresses(&self) -> &[String] {
        &self.addresses
    }

    /// Exchanges the refresh token for an access token scoped to `scope`, retaining any
    /// rotated refresh token returned by the provider.
    async fn trade_for(&mut self, engine: &Engine, scope: &str) -> Result<SecretString> {
        let setup = engine.oauth_setup(self.provider)?;
        let client = engine.token_client()?;
        let tokens = client
            .refresh(&setup.registration, &self.refresh_token, Some(scope))
            .await?;
        if let Some(replaced) = tokens.refresh_token {
            self.refresh_token = replaced;
        }
        Ok(tokens.access_token)
    }
}

/// Adds an OAuth account from `grant`, sending as `email` (or the first address in
/// [`OAuthGrant::addresses`]); see
/// [`MailClient::add_oauth_account`](crate::MailClient::add_oauth_account).
pub(crate) async fn add_account(
    engine: Arc<Engine>,
    grant: OAuthGrant,
    email: Option<String>,
    verify: Verify,
) -> Result<Account> {
    let setup = engine.oauth_setup(grant.provider)?;
    let email = email
        .or_else(|| grant.addresses.first().cloned())
        .ok_or_else(|| Error::InvalidInput("no address to send as; give one".into()))?;
    let mut new = NewAccount {
        email,
        display_name: grant.name,
        username: grant.username,
        imap: setup.imap.clone(),
        smtp: setup.smtp.clone(),
    };
    accounts::check_new_account(&mut new, &grant.refresh_token)?;
    let credentials = Credentials::bearer(new.username.clone(), grant.access_token);
    let auth = AccountAuth::OAuth(grant.provider);
    let (refresh, expires) = (grant.refresh_token, Some(grant.expires));
    accounts::add(engine, new, auth, refresh, credentials, verify, expires).await
}

/// See [`MailClient::reauthorize`](crate::MailClient::reauthorize).
pub(crate) async fn reauthorize(
    engine: Arc<Engine>,
    account: AccountId,
    grant: OAuthGrant,
) -> Result<()> {
    let (found, key) = engine
        .read(move |db| {
            let accounts = db.accounts();
            Ok(accounts.get(account)?.zip(accounts.secret_key(account)?))
        })
        .await?
        .ok_or_else(|| Error::AccountNotFound(account.to_string()))?;
    if found.auth != AccountAuth::OAuth(grant.provider) {
        return Err(Error::InvalidInput(format!(
            "{} doesn't sign in with {}",
            found.email,
            grant.provider.name()
        )));
    }
    if !found.username.eq_ignore_ascii_case(&grant.username) {
        return Err(Error::InvalidInput(format!(
            "signed in as {}, not as {}",
            grant.username, found.username
        )));
    }
    let slot = engine.tokens(account).await;
    if engine.removed(account) {
        return Err(Error::AccountNotFound(account.to_string()));
    }
    let mut slot = store_refresh(&engine, slot, key, &grant.refresh_token).await?;
    slot.signed_in(grant.refresh_token, grant.access_token, grant.expires);
    drop(slot);
    tracing::info!(%account, "signed in to the account again");
    engine.signed_in_again(account).await
}
