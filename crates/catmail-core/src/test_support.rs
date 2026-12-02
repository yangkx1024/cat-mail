//! Setup shared by tests against `catmail-testkit`'s local fake servers: clients and
//! accounts on them, a provider's side of signing in, and a keyring that can hold up
//! writes.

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

/// An ID token's `tid` for a Microsoft personal account.
pub const PERSONAL_TENANT: &str = crate::engine::oauth::PERSONAL_TENANT;

/// A client on `dir`, on the test's runtime, keeping its secrets in `secrets`.
pub fn client_builder(dir: &Path, secrets: Arc<dyn SecretStore>) -> MailClientBuilder {
    MailClient::builder(Config::with_data_dir(dir))
        .runtime(Handle::current())
        .secrets(secrets)
}

/// A plaintext server on localhost, for tests against `catmail-testkit`.
pub fn local_server(port: u16) -> ServerConfig {
    ServerConfig {
        host: "127.0.0.1".into(),
        port,
        security: Security::Plain,
    }
}

/// `user`@example.com on plaintext local servers, with no display name.
pub fn local_account(user: &str, imap_port: u16, smtp_port: u16) -> NewAccount {
    NewAccount {
        email: format!("{user}@example.com"),
        display_name: None,
        username: user.into(),
        imap: local_server(imap_port),
        smtp: local_server(smtp_port),
    }
}

/// Adds `account` without checking the login, syncs it once, and returns its id.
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

/// A provider's side of signing in, faked: its token endpoint, handing out [`TOKEN`]
/// and behaving as `provider`'s (Google's clients have a secret, Microsoft replaces the
/// refresh token with each refresh), and Microsoft Graph, taking [`TOKEN`] too. They run
/// on the runtime they are started on.
///
/// [`TOKEN`]: Self::TOKEN
pub struct OAuthFakes {
    pub provider: OAuthProvider,
    pub endpoint: FakeTokenEndpoint,
    pub graph: FakeGraph,
}

impl OAuthFakes {
    /// The login name in the endpoint's ID token.
    pub const USER: &str = "alice@example.com";
    /// The access token the endpoint hands out.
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

    /// A fake IMAP server's state, taking [`TOKEN`](Self::TOKEN) for
    /// [`USER`](Self::USER) as the provider's server does.
    pub fn imap() -> ServerState {
        ServerState::xoauth2(Self::USER, Self::TOKEN)
    }

    /// A fake SMTP server's state, taking [`TOKEN`](Self::TOKEN) for
    /// [`USER`](Self::USER) as the provider's server does.
    pub fn smtp() -> SmtpState {
        SmtpState::xoauth2(Self::USER, Self::TOKEN)
    }

    /// `builder`, signing in to the provider against these fakes as client `catmail`, with
    /// mail on plaintext servers on `imap_port` and `smtp_port`.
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

/// The client secret of `provider`'s client: Google's clients have one, Microsoft's
/// don't.
fn client_secret(provider: OAuthProvider) -> Option<&'static str> {
    (provider == OAuthProvider::Google).then_some("not-so-secret")
}

/// Secrets in memory, as the keyring keeps them, that can hold up writes as a keyring
/// waiting for the user to unlock it does. Writes are made on blocking threads, never on
/// the runtime's.
#[derive(Default)]
pub struct TestSecrets {
    state: Mutex<State>,
    /// Lets the writes held go on.
    opened: Condvar,
    /// A write came to the gate while it was closed.
    arrived: Notify,
}

#[derive(Default)]
struct State {
    secrets: HashMap<String, SecretString>,
    held: bool,
    /// Writes waiting for the gate to open.
    waiting: usize,
    /// Writes begun, held or not.
    writes: usize,
}

impl TestSecrets {
    /// Holds up writes until what it returns is dropped.
    pub fn hold_writes(&self) -> WritesHeld<'_> {
        self.state().held = true;
        WritesHeld(self)
    }

    /// Waits until a write is held up by [`hold_writes`](Self::hold_writes).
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

    /// How many writes were begun.
    pub fn writes(&self) -> usize {
        self.state().writes
    }

    /// What is stored under `key`.
    pub fn value(&self, key: &str) -> Option<String> {
        let state = self.state();
        Some(state.secrets.get(key)?.expose_secret().to_owned())
    }

    /// What is stored, in no order.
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

/// Writes held up by [`TestSecrets::hold_writes`]; they go on once it's dropped.
#[must_use = "the writes go on once it's dropped"]
pub struct WritesHeld<'a>(&'a TestSecrets);

impl Drop for WritesHeld<'_> {
    fn drop(&mut self) {
        self.0.state().held = false;
        self.0.opened.notify_all();
    }
}
