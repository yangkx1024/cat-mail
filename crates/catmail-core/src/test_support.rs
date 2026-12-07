//! Shared test fixtures for `catmail-testkit` fake servers: client builders, local accounts,
//! fake OAuth providers, and a controllable in-memory secret store.

use std::collections::HashMap;
use std::path::Path;
use std::pin::pin;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use catmail_proto::oauth::Registration;
use catmail_testkit::{FakeGraph, FakeTokenEndpoint, ServerState, SmtpState};
use catmail_types::OAuthProvider;
use secrecy::{ExposeSecret, SecretString};
use tokio::runtime::Handle;
use tokio::sync::Notify;

use crate::engine::oauth::OAuthSetup;
use crate::{
    AccountId, Config, MailClient, MailClientBuilder, NewAccount, Result, SecretStore, Security,
    ServerConfig, Verify,
};

/// Tenant ID (`tid`) present in Microsoft personal account ID tokens.
pub const PERSONAL_TENANT: &str = crate::engine::oauth::PERSONAL_TENANT;

/// Returns a [`MailClientBuilder`] configured for `dir`, the current Tokio runtime, and
/// `secrets`.
pub fn client_builder(dir: &Path, secrets: Arc<dyn SecretStore>) -> MailClientBuilder {
    MailClient::builder(Config::with_data_dir(dir))
        .runtime(Handle::current())
        .secrets(secrets)
}

/// Builds a plaintext localhost [`ServerConfig`] for tests against `catmail-testkit`.
pub fn local_server(port: u16) -> ServerConfig {
    ServerConfig {
        host: "127.0.0.1".into(),
        port,
        security: Security::Plain,
    }
}

/// Builds a [`NewAccount`] for `user@example.com` on local plaintext IMAP and SMTP ports.
pub fn local_account(user: &str, imap_port: u16, smtp_port: u16) -> NewAccount {
    NewAccount {
        email: format!("{user}@example.com"),
        display_name: None,
        username: user.into(),
        imap: local_server(imap_port),
        smtp: local_server(smtp_port),
    }
}

/// Adds `account` with [`Verify::Skip`], syncs it once, and returns its [`AccountId`].
pub async fn add_synced_account(
    client: &MailClient,
    account: NewAccount,
    password: &str,
) -> AccountId {
    let id = client
        .add_account(account, password.into(), Verify::Skip)
        .await
        .unwrap()
        .id;
    client.sync_account(id).await.unwrap();
    id
}

/// Fake OAuth provider endpoints running on the current Tokio runtime.
///
/// The token endpoint issues [`TOKEN`](Self::TOKEN) and mimics `provider` rules (Google
/// uses a client secret; Microsoft rotates refresh tokens and pairs with a fake Graph
/// server).
pub struct OAuthFakes {
    pub provider: OAuthProvider,
    pub endpoint: FakeTokenEndpoint,
    pub graph: FakeGraph,
}

impl OAuthFakes {
    /// Login email encoded in the fake endpoint's ID token.
    pub const USER: &str = "alice@example.com";
    /// Static access token issued by the fake endpoint.
    pub const TOKEN: &str = "good-token";

    pub async fn start(provider: OAuthProvider) -> Self {
        let endpoint = FakeTokenEndpoint::start("catmail", client_secret(provider)).await;
        {
            let mut state = endpoint.state();
            state.access_token = Some(Self::TOKEN.into());
            state.rotate = provider == OAuthProvider::Microsoft;
        }
        let graph = FakeGraph::start(Self::TOKEN).await;
        Self {
            provider,
            endpoint,
            graph,
        }
    }

    /// Builds a fake IMAP [`ServerState`] accepting [`USER`](Self::USER) with
    /// [`TOKEN`](Self::TOKEN).
    pub fn imap() -> ServerState {
        ServerState::xoauth2(Self::USER, Self::TOKEN)
    }

    /// Builds a fake SMTP [`SmtpState`] accepting [`USER`](Self::USER) with
    /// [`TOKEN`](Self::TOKEN).
    pub fn smtp() -> SmtpState {
        SmtpState::xoauth2(Self::USER, Self::TOKEN)
    }

    /// Configures `builder` to sign in to `self.provider` against these fake endpoints and
    /// local plaintext ports.
    pub fn sign_in_against(
        &self,
        builder: MailClientBuilder,
        imap_port: u16,
        smtp_port: u16,
    ) -> MailClientBuilder {
        let setup = OAuthSetup {
            registration: Registration {
                authorize_url: "https://login.example.com/authorize".into(),
                token_url: self.endpoint.url().into(),
                client_id: "catmail".into(),
                client_secret: client_secret(self.provider).map(Into::into),
            },
            imap: local_server(imap_port),
            smtp: local_server(smtp_port),
            graph: (self.provider == OAuthProvider::Microsoft).then(|| self.graph.url()),
        };
        builder.oauth_setup(self.provider, setup)
    }
}

/// Returns the test client secret for `provider` (present for Google, absent for Microsoft).
fn client_secret(provider: OAuthProvider) -> Option<&'static str> {
    (provider == OAuthProvider::Google).then_some("not-so-secret")
}

/// In-memory [`SecretStore`] that can block writes on demand to simulate a locked OS keyring.
///
/// Because `set` uses a `Condvar`, callers must invoke it on a blocking thread rather than an
/// async runtime worker.
#[derive(Default)]
pub struct TestSecrets {
    state: Mutex<State>,
    /// Releases blocked `set` calls.
    opened: Condvar,
    /// Signals when a `set` call blocks while the gate is closed.
    arrived: Notify,
}

#[derive(Default)]
struct State {
    secrets: HashMap<String, SecretString>,
    held: bool,
    /// Number of `set` calls currently waiting on the gate.
    waiting: usize,
    /// Total number of `set` calls started.
    writes: usize,
}

impl TestSecrets {
    /// Blocks subsequent [`SecretStore::set`] calls until the returned guard is dropped.
    pub fn hold_writes(&self) -> WritesHeld<'_> {
        self.state().held = true;
        WritesHeld(self)
    }

    /// Waits until at least one write is blocked by [`hold_writes`](Self::hold_writes).
    pub async fn write_held(&self) {
        loop {
            let mut arrived = pin!(self.arrived.notified());
            arrived.as_mut().enable();
            if self.state().waiting > 0 {
                return;
            }
            arrived.await;
        }
    }

    /// Returns the total number of [`SecretStore::set`] calls started.
    pub fn writes(&self) -> usize {
        self.state().writes
    }

    /// Returns the secret stored under `key`, if any.
    pub fn value(&self, key: &str) -> Option<String> {
        let state = self.state();
        Some(state.secrets.get(key)?.expose_secret().to_owned())
    }

    /// Returns all stored secret values in arbitrary order.
    pub fn values(&self) -> Vec<String> {
        let state = self.state();
        let secrets = state.secrets.values();
        secrets.map(|s| s.expose_secret().to_owned()).collect()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }
}

impl SecretStore for TestSecrets {
    fn set(&self, key: &str, secret: &SecretString) -> Result<()> {
        let mut state = self.state();
        state.writes += 1;
        if state.held {
            state.waiting += 1;
            self.arrived.notify_waiters();
            state = self.opened.wait_while(state, |s| s.held).unwrap();
            state.waiting -= 1;
        }
        state.secrets.insert(key.into(), secret.clone());
        Ok(())
    }

    fn get(&self, key: &str) -> Result<Option<SecretString>> {
        Ok(self.state().secrets.get(key).cloned())
    }

    fn delete(&self, key: &str) -> Result<()> {
        self.state().secrets.remove(key);
        Ok(())
    }
}

/// Guard that keeps [`TestSecrets`] writes blocked until dropped.
#[must_use = "the writes go on once it's dropped"]
pub struct WritesHeld<'a>(&'a TestSecrets);

impl Drop for WritesHeld<'_> {
    fn drop(&mut self) {
        self.0.state().held = false;
        self.0.opened.notify_all();
    }
}
