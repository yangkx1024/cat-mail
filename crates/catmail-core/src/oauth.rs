//! Signing in to Microsoft and Google accounts with OAuth (docs/architecture/oauth.md):
//! in the browser ([`SignIn`]), and what comes of it ([`OAuthGrant`]), an account added
//! with it or one signed in to again. What tells the providers apart, and the accounts'
//! access tokens, are the engine's (`engine::oauth`).

use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use catmail_proto::Credentials;
use catmail_proto::oauth::{self, Authorization, Loopback};
use catmail_types::{Account, AccountAuth, AccountId, NewAccount, OAuthProvider};
use secrecy::SecretString;
use tokio::runtime::Handle;
use tokio::sync::Mutex;
use tokio::task::{AbortHandle, JoinHandle};

use crate::engine::Engine;
use crate::engine::oauth::Provider;
use crate::engine::oauth::tokens::expiry;
use crate::engine::runtime::run_on;
use crate::task::blocking;
use crate::{Error, Result, Verify, accounts};

/// How long the browser has to come back.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// A sign-in under way: the address to open in the browser, and the listener on
/// 127.0.0.1 waiting for the browser to come back (on the engine's runtime). Dropping it
/// stops the listener.
pub struct SignIn {
    /// The engine's runtime, and the engine, not kept alive by a sign-in.
    runtime: Handle,
    engine: Weak<Engine>,
    provider: OAuthProvider,
    authorization: Arc<Authorization>,
    /// The listener, with the code once the browser came back; taken by
    /// [`finish`](Self::finish).
    answer: Mutex<Option<JoinHandle<Result<String>>>>,
    listening: AbortHandle,
}

impl SignIn {
    /// Starts signing in to `provider`, the browser to be sent back to a listener on a
    /// port of 127.0.0.1 picked now. `login_hint` fills in the address on the provider's
    /// page.
    pub(crate) async fn begin(
        engine: Weak<Engine>,
        runtime: Handle,
        provider: OAuthProvider,
        login_hint: Option<String>,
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
        let answer = runtime.spawn({
            let authorization = authorization.clone();
            async move {
                let code = tokio::time::timeout(SIGN_IN_TIMEOUT, loopback.code(&authorization));
                match code.await {
                    Ok(code) => Ok(code?),
                    Err(_) => Err(Error::SignInTimedOut),
                }
            }
        });
        Ok(Self {
            runtime,
            engine,
            provider,
            authorization,
            listening: answer.abort_handle(),
            answer: Mutex::new(Some(answer)),
        })
    }

    /// The address to open in the browser.
    pub fn url(&self) -> &str {
        self.authorization.url()
    }

    pub fn provider(&self) -> OAuthProvider {
        self.provider
    }

    /// Waits for the browser to come back to the listener, then trades its code for
    /// tokens. [`Error::SignInTimedOut`] after ten minutes. Dropping the future stops
    /// waiting, not the listener: it can be waited for again, or the address pasted
    /// back instead ([`finish_with`](Self::finish_with)).
    pub async fn finish(&self) -> Result<OAuthGrant> {
        let code = {
            let mut answer = self.answer.lock().await;
            let waiting = answer
                .as_mut()
                .ok_or_else(|| Error::Conflict("the browser's answer was taken already".into()))?;
            // Gone without an answer: the runtime shut down, or the address was pasted.
            let code = waiting.await.map_err(|_| Error::Closed);
            *answer = None;
            code??
        };
        self.exchange(code).await
    }

    /// As [`finish`](Self::finish) with `redirected`, the address the browser was sent
    /// back to, pasted by the user where the browser can't reach the listener (another
    /// machine). Checked as the listener checks it; the listener stops.
    pub async fn finish_with(&self, redirected: &str) -> Result<OAuthGrant> {
        let code = self.authorization.code_from(redirected)?;
        self.listening.abort();
        self.exchange(code).await
    }

    async fn exchange(&self, code: String) -> Result<OAuthGrant> {
        let engine = self.engine.upgrade().ok_or(Error::Closed)?;
        let (provider, authorization) = (self.provider, self.authorization.clone());
        run_on(&self.runtime, async move {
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
            Ok(OAuthGrant {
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
            })
        })
        .await
    }
}

impl Drop for SignIn {
    fn drop(&mut self) {
        self.listening.abort();
    }
}

/// What signing in handed out, for
/// [`MailClient::add_oauth_account`](crate::MailClient::add_oauth_account) or
/// [`MailClient::reauthorize`](crate::MailClient::reauthorize). The tokens don't leave the engine, nor show in `Debug`.
#[derive(Debug)]
pub struct OAuthGrant {
    provider: OAuthProvider,
    username: String,
    name: Option<String>,
    addresses: Vec<String>,
    refresh_token: SecretString,
    /// Good for a while yet: logging in to check the account needn't refresh it.
    access_token: SecretString,
    expires: Instant,
}

impl OAuthGrant {
    pub fn provider(&self) -> OAuthProvider {
        self.provider
    }

    /// The login name, the IMAP and SMTP username.
    pub fn username(&self) -> &str {
        &self.username
    }

    /// The user's name, as the provider has it.
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// The addresses the account can send as, the one to suggest first. Possibly none:
    /// then the user says.
    pub fn addresses(&self) -> &[String] {
        &self.addresses
    }
}

/// Adds the account `grant` signed in to, sending as `email` (by default the first of
/// [`OAuthGrant::addresses`]): see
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
    let mut slot = engine.tokens(account).await;
    if engine.removed(account) {
        return Err(Error::AccountNotFound(account.to_string()));
    }
    let storage = engine.storage();
    let refresh = grant.refresh_token.clone();
    blocking(move || storage.set_secret(&key, &refresh)).await?;
    slot.signed_in(grant.refresh_token, grant.access_token, grant.expires);
    drop(slot);
    tracing::info!(%account, "signed in to the account again");
    engine.signed_in_again(account);
    Ok(())
}
