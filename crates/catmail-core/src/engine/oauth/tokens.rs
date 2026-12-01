//! An account's access tokens. The keyring holds only the refresh token; the access
//! token lives in memory ([`TokenSlot`]), and is refreshed when it has less than
//! [`MARGIN`] left, or when a server turns it down. One account refreshes one at a time:
//! its connections, syncs and sends asking at once wait for the same request.

use std::sync::Arc;
use std::time::{Duration, Instant};

use catmail_types::{AccountId, OAuthProvider};
use secrecy::{ExposeSecret, SecretString};
use tokio::sync::OwnedMutexGuard;

use super::Provider;
use crate::engine::Engine;
use crate::task::{blocking, join_error};
use crate::{Error, Result};

/// An access token this close to running out is refreshed rather than used: a
/// connection may log in with it a while after it was handed out.
const MARGIN: Duration = Duration::from_secs(5 * 60);
/// How long an access token is taken to last when the provider doesn't say.
const DEFAULT_LIFETIME: Duration = Duration::from_secs(60 * 60);

/// What the engine keeps of an account's sign-in, behind the account's async lock.
#[derive(Default)]
pub(crate) struct TokenSlot {
    access: Option<Access>,
    /// The refresh token once read from the keyring, or handed out since: kept, so that
    /// a replaced one is used even if writing it to the keyring failed.
    refresh: Option<SecretString>,
    /// Why the sign-in is over, once that is known: the provider isn't asked again
    /// until the user signs in again ([`signed_in`](Self::signed_in)).
    over: Option<String>,
}

struct Access {
    token: SecretString,
    expires: Instant,
}

impl TokenSlot {
    /// What a sign-in handed out: the account signs in with these from now on.
    pub fn signed_in(&mut self, refresh: SecretString, access: SecretString, expires: Instant) {
        *self = Self {
            access: Some(Access {
                token: access,
                expires,
            }),
            refresh: Some(refresh),
            over: None,
        };
    }
}

/// When a token lasting `expires_in` from now runs out.
pub(crate) fn expiry(expires_in: Option<Duration>) -> Instant {
    Instant::now() + expires_in.unwrap_or(DEFAULT_LIFETIME)
}

/// An account that signs in with OAuth, as getting it an access token takes.
#[derive(Debug, Clone)]
pub(crate) struct OAuthLogin {
    pub account: AccountId,
    pub provider: OAuthProvider,
    /// The keyring entry with its refresh token.
    pub key: String,
}

/// An access token for `login`: the one kept, unless it runs out within [`MARGIN`] or is
/// `stale` (one a server turned down), else a new one. Also whether it is new: one a
/// server turns down then isn't to blame.
///
/// [`Error::Reauthorize`] if the provider said the sign-in is over, and from then on
/// without asking it; a refresh token the provider replaced is written to the keyring
/// before the access token is used.
pub(crate) async fn access_token(
    engine: &Arc<Engine>,
    login: &OAuthLogin,
    stale: Option<&SecretString>,
) -> Result<(SecretString, bool)> {
    let mut slot = engine.tokens(login.account).await;
    // Its keyring entry goes, or went, while no one else has the slot.
    if engine.removed(login.account) {
        return Err(Error::Cancelled);
    }
    if let Some(why) = &slot.over {
        return Err(Error::Reauthorize(why.clone()));
    }
    if let Some(access) = &slot.access {
        let turned_down = stale.is_some_and(|s| s.expose_secret() == access.token.expose_secret());
        if !turned_down && access.expires > Instant::now() + MARGIN {
            return Ok((access.token.clone(), false));
        }
    }
    let refresh = match &slot.refresh {
        Some(refresh) => refresh.clone(),
        None => {
            let storage = engine.storage();
            let key = login.key.clone();
            match blocking(move || storage.secret(&key)).await? {
                Some(refresh) => refresh,
                None => {
                    let why = "the sign-in isn't stored any more".to_owned();
                    slot.over = Some(why.clone());
                    return Err(Error::Reauthorize(why));
                }
            }
        }
    };
    // A task of its own: a caller dropped while the token endpoint answers (given up on
    // after a while) mustn't lose a refresh token the provider replaced. A removal
    // doesn't wait for the token endpoint, though: that stops.
    let task = tokio::spawn(trade(engine.clone(), login.clone(), slot, refresh));
    task.await.map_err(join_error)?
}

/// Trades `refresh` for tokens, and keeps them in `slot`: see [`access_token`].
async fn trade(
    engine: Arc<Engine>,
    login: OAuthLogin,
    mut slot: OwnedMutexGuard<TokenSlot>,
    refresh: SecretString,
) -> Result<(SecretString, bool)> {
    let setup = engine.oauth_setup(login.provider)?;
    let scope = Provider::of(login.provider).token_scope;
    let client = engine.token_client()?;
    let mut removal = engine.cancellation(login.account);
    let refreshed = tokio::select! {
        refreshed = client.refresh(&setup.registration, &refresh, scope) => refreshed,
        () = removal.cancelled() => return Err(Error::Cancelled),
    };
    let tokens = match refreshed {
        Ok(tokens) => tokens,
        Err(e) if e.needs_sign_in() => {
            tracing::warn!(account = %login.account, error = %e,
                "the provider ended the sign-in; it has to be signed in to again");
            let why = e.to_string();
            slot.over = Some(why.clone());
            slot.access = None;
            return Err(Error::Reauthorize(why));
        }
        Err(e) => return Err(e.into()),
    };
    // Microsoft hands out a new one with each refresh, and may stop taking the old.
    let replaced = tokens
        .refresh_token
        .filter(|replaced| replaced.expose_secret() != refresh.expose_secret());
    // Kept before it is written: what the slot signs in with from now on, written or not.
    slot.refresh = Some(replaced.clone().unwrap_or(refresh));
    slot.access = Some(Access {
        token: tokens.access_token.clone(),
        expires: expiry(tokens.expires_in),
    });
    tracing::info!(account = %login.account, "refreshed the access token");
    if let Some(replaced) = replaced
        && let Err(e) = store_refresh(&engine, slot, login.key, &replaced).await
    {
        tracing::warn!(account = %login.account, error = %e,
            "couldn't store the new refresh token; keeping it in memory");
    }
    Ok((tokens.access_token, true))
}

/// Writes `refresh` to the keyring entry `key`, holding `slot` until it is written,
/// whatever becomes of the caller: a removal, which deletes the entry holding the slot,
/// deletes it after, never before. The slot back once written.
pub(crate) async fn store_refresh(
    engine: &Engine,
    slot: OwnedMutexGuard<TokenSlot>,
    key: String,
    refresh: &SecretString,
) -> Result<OwnedMutexGuard<TokenSlot>> {
    let (storage, refresh) = (engine.storage(), refresh.clone());
    blocking(move || {
        storage.set_secret(&key, &refresh)?;
        Ok(slot)
    })
    .await
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::store_refresh;
    use crate::client::fixtures::{GatedSecrets, client_with_account, secret_key, stored};

    #[tokio::test(flavor = "multi_thread")]
    async fn a_removal_waits_for_a_write_whose_caller_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let (secrets, release) = GatedSecrets::new();
        // The account's password goes through.
        release.send(()).unwrap();
        let (client, account) =
            client_with_account(dir.path(), secrets.clone(), "a@example.com").await;
        // What adding it left of `entered`, or the write below would seem entered at once.
        secrets.entered.notified().await;
        let (engine, key) = (client.engine().unwrap(), secret_key(&client, account));

        let (slot, rotated) = (engine.tokens(account).await, "rotated".into());
        tokio::select! {
            _ = store_refresh(&engine, slot, key.clone(), &rotated) => {
                unreachable!("set() is gated")
            }
            () = secrets.entered.notified() => {} // the caller goes, mid-write
        }
        let removal = tokio::spawn({
            let client = client.clone();
            async move { client.remove_account(account).await }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        let removed_first = removal.is_finished();
        release.send(()).unwrap();
        assert!(!removed_first, "removed while the write was under way");
        removal.await.unwrap().unwrap();
        assert_eq!(stored(&secrets.inner, &key), None, "written back");
    }
}
