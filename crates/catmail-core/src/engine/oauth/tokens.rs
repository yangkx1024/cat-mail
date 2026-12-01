//! An account's access tokens. The keyring holds only the refresh token; the access
//! token lives in memory ([`TokenSlot`]), and is refreshed when it has less than
//! [`MARGIN`] left, or when a server turns it down. One account refreshes one at a time:
//! its connections, syncs and sends asking at once wait for the same request.

use std::sync::Arc;
use std::time::{Duration, Instant};

use catmail_types::{AccountId, OAuthProvider};
use secrecy::{ExposeSecret, SecretString};

use super::Provider;
use crate::engine::Engine;
use crate::task::blocking;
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
    let setup = engine.oauth_setup(login.provider)?;
    let scope = Provider::of(login.provider).token_scope;
    let refreshed = engine
        .token_client()?
        .refresh(&setup.registration, &refresh, scope)
        .await;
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
    match tokens.refresh_token {
        // Microsoft hands out a new one with each refresh, and may stop taking the old.
        Some(replaced) if replaced.expose_secret() != refresh.expose_secret() => {
            let storage = engine.storage();
            let (key, kept) = (login.key.clone(), replaced.clone());
            if let Err(e) = blocking(move || storage.set_secret(&key, &kept)).await {
                tracing::warn!(account = %login.account, error = %e,
                    "couldn't store the new refresh token; keeping it in memory");
            }
            slot.refresh = Some(replaced);
        }
        _ => slot.refresh = Some(refresh),
    }
    tracing::info!(account = %login.account, "refreshed the access token");
    slot.access = Some(Access {
        token: tokens.access_token.clone(),
        expires: expiry(tokens.expires_in),
    });
    Ok((tokens.access_token, true))
}
