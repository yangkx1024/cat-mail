//! Manages OAuth access and refresh tokens per account.
//!
//! Only the refresh token is persisted in the keyring; the short-lived access token stays
//! in memory ([`TokenSlot`]) and is refreshed when it has less than [`MARGIN`] remaining
//! or when a server rejects it. A per-account async lock serializes refreshes so
//! concurrent syncs, connections, and sends share a single refresh request.

use std::sync::Arc;
use std::time::{Duration, Instant};

use catmail_types::{AccountId, OAuthProvider};
use secrecy::{ExposeSecret, SecretString};
use tokio::sync::OwnedMutexGuard;

use super::Provider;
use crate::engine::Engine;
use crate::task::{blocking, join_error};
use crate::{Error, Result};

/// Safety window before token expiry so a connection does not try to authenticate with an
/// access token that expires mid-handshake.
const MARGIN: Duration = Duration::from_secs(5 * 60);
/// Assumed token lifetime when the provider omits `expires_in`.
const DEFAULT_LIFETIME: Duration = Duration::from_secs(60 * 60);

/// In-memory OAuth token state for an account, protected by its async mutex.
#[derive(Default)]
pub(crate) struct TokenSlot {
    access: Option<Access>,
    /// Cached refresh token loaded from the keyring or rotated during a refresh. Keeping
    /// it in memory ensures a rotated token still works even if saving it back to the
    /// keyring fails.
    refresh: Option<SecretString>,
    /// Reason the grant is no longer valid, stopping further refresh requests until the
    /// user signs in again ([`signed_in`](Self::signed_in)).
    over: Option<String>,
}

struct Access {
    token: SecretString,
    expires: Instant,
}

impl TokenSlot {
    /// Replaces the slot with fresh tokens after a successful interactive sign-in.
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

/// Computes the expiry timestamp for a token lasting `expires_in` from now.
pub(crate) fn expiry(expires_in: Option<Duration>) -> Instant {
    Instant::now() + expires_in.unwrap_or(DEFAULT_LIFETIME)
}

/// OAuth account metadata needed to fetch or refresh an access token.
#[derive(Debug, Clone)]
pub(crate) struct OAuthLogin {
    pub account: AccountId,
    pub provider: OAuthProvider,
    /// Keyring entry holding the refresh token.
    pub key: String,
}

/// Returns a valid access token for `login` and whether it was just refreshed.
///
/// Reuses the cached token unless it expires within [`MARGIN`] or matches `stale` (rejected
/// by a server). Returns [`Error::Reauthorize`] if the provider revoked the grant, and
/// persists any rotated refresh token to the keyring before returning the access token.
pub(crate) async fn access_token(
    engine: &Arc<Engine>,
    login: &OAuthLogin,
    stale: Option<&SecretString>,
) -> Result<(SecretString, bool)> {
    let mut slot = engine.tokens(login.account).await;
    // Account removal deletes the keyring entry only after taking this slot.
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
    // Run the refresh in a dedicated task so dropping the caller mid-request cannot
    // discard a rotated refresh token, while account removal can still cancel it.
    let task = tokio::spawn(trade(engine.clone(), login.clone(), slot, refresh));
    task.await.map_err(join_error)?
}

/// Exchanges `refresh` for new tokens and updates `slot` (see [`access_token`]).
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
    // Microsoft rotates the refresh token on every refresh and may invalidate the old one.
    let replaced = tokens
        .refresh_token
        .filter(|replaced| replaced.expose_secret() != refresh.expose_secret());
    // Update the in-memory token before persisting so future requests use it even if disk
    // persistence fails.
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

/// Writes `refresh` to keyring entry `key` while holding `slot` until the write finishes,
/// regardless of whether the caller cancels. Account removal also acquires `slot`, so it
/// always deletes the keyring entry after this write finishes. Returns `slot` on success.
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
    use std::sync::Arc;
    use std::time::Duration;

    use super::store_refresh;
    use crate::client::fixtures::{client_with_account, secret_key};
    use crate::test_support::TestSecrets;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_removal_waits_for_a_write_whose_caller_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(TestSecrets::default());
        let (client, account) =
            client_with_account(dir.path(), secrets.clone(), "a@example.com").await;
        let (engine, key) = (client.engine().unwrap(), secret_key(&client, account));

        let (slot, rotated) = (engine.tokens(account).await, "rotated".into());
        let held = secrets.hold_writes();
        tokio::select! {
            _ = store_refresh(&engine, slot, key.clone(), &rotated) => {
                unreachable!("set() is held up")
            }
            () = secrets.write_held() => {} // the caller goes, mid-write
        }
        let removal = tokio::spawn({
            let client = client.clone();
            async move { client.remove_account(account).await }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        let removed_first = removal.is_finished();
        drop(held);
        assert!(!removed_first, "removed while the write was under way");
        removal.await.unwrap().unwrap();
        assert_eq!(secrets.value(&key), None, "written back");
    }
}
