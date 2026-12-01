//! Signing in to Microsoft and Google accounts with OAuth (docs/architecture/oauth.md):
//! in the browser ([`SignIn`]), and what comes of it ([`OAuthGrant`]), an account added
//! with it or one signed in to again. What tells the providers apart, and the accounts'
//! access tokens, are the engine's (`engine::oauth`).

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

/// How long the browser has to come back, or the address to be pasted.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// A sign-in under way: the address to open in the browser, and a task on the engine's
/// runtime (not keeping the engine alive) that waits for the browser to come back to a
/// listener on 127.0.0.1, or for the address to be pasted, and trades the code for
/// tokens, once; for an account to be added, it then finds the addresses the account
/// sends as. Dropping it stops the task.
pub struct SignIn {
    provider: OAuthProvider,
    authorization: Arc<Authorization>,
    /// The task, with what signing in handed out; taken by [`finish`](Self::finish).
    answer: Mutex<Option<JoinHandle<Result<OAuthGrant>>>>,
    /// Hands the task what a pasted address says: a code, or the provider's refusal.
    pasted: SyncMutex<Option<oneshot::Sender<Result<String>>>>,
}

impl SignIn {
    /// Starts signing in to `provider`, the browser to be sent back to a listener on a
    /// port of 127.0.0.1 picked now. `login_hint` fills in the address on the provider's
    /// page. `adding`: for an account to be added, which finds the addresses it sends
    /// as; not for one signed in to again, which has them.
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
                    // Boxed: the task is copied about on its way to the runtime.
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

    /// The address to open in the browser.
    pub fn url(&self) -> &str {
        self.authorization.url()
    }

    pub fn provider(&self) -> OAuthProvider {
        self.provider
    }

    /// Waits for the browser to come back to the listener (or the address to be pasted:
    /// [`paste`](Self::paste)), and the code to be traded for tokens.
    /// [`Error::SignInTimedOut`] after ten minutes. Dropping the future stops waiting,
    /// not the task: it can be waited for again.
    pub async fn finish(&self) -> Result<OAuthGrant> {
        let mut answer = self.answer.lock().await;
        let waiting = answer
            .as_mut()
            .ok_or_else(|| Error::Conflict("the browser's answer was taken already".into()))?;
        // Gone without an answer: the runtime shut down.
        let grant = waiting.await.map_err(|_| Error::Closed);
        *answer = None;
        grant?
    }

    /// Hands the sign-in `redirected`, the address the browser was sent back to, pasted
    /// by the user where the browser can't reach the listener (another machine): checked
    /// as the listener checks it, and traded, or the provider's refusal in it answered,
    /// as [`finish`](Self::finish) then says; the listener stops. Whichever comes first,
    /// the browser or the address, is answered. An address that isn't the browser's
    /// answer (another sign-in's, cut short) is an error and hands over nothing.
    pub fn paste(&self, redirected: &str) -> Result<()> {
        let answer = match self.authorization.code_from(redirected) {
            Err(oauth::Error::NotTheAnswer) => return Err(oauth::Error::NotTheAnswer.into()),
            answer => answer.map_err(Error::from),
        };
        if let Some(pasted) = lock(&self.pasted).take() {
            // Not wanted any more if the browser came back first.
            let _ = pasted.send(answer);
        }
        Ok(())
    }
}

/// Trades the `code` the browser came back with for tokens, and reads who signed in from
/// the ID token, which comes back too.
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
    /// then the user says. A sign-in again doesn't look for them: there, the login name.
    pub fn addresses(&self) -> &[String] {
        &self.addresses
    }

    /// An access token for another service (`scope`), traded for the refresh token,
    /// which the provider may replace meanwhile (Microsoft does): the new one is kept.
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
