//! Setup shared by tests against `catmail-testkit`'s local fake servers.

use catmail_proto::oauth::Registration;
use catmail_types::OAuthProvider;

use crate::engine::oauth::OAuthSetup;
use crate::{AccountId, MailClient, NewAccount, Security, ServerConfig, Verify};

/// An ID token's `tid` for a Microsoft personal account.
pub const PERSONAL_TENANT: &str = crate::engine::oauth::PERSONAL_TENANT;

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

/// The client secret of `provider`'s client against a fake token endpoint: Google's
/// clients have one, Microsoft's don't.
pub fn local_client_secret(provider: OAuthProvider) -> Option<&'static str> {
    (provider == OAuthProvider::Google).then_some("not-so-secret")
}

/// Signing in to `provider` against fakes: client `catmail` at the token endpoint at
/// `token_url` (with [`local_client_secret`]), mail on plaintext servers on `imap_port`
/// and `smtp_port`, and for Microsoft, Graph at `graph_url`.
pub fn local_oauth_setup(
    provider: OAuthProvider,
    token_url: &str,
    graph_url: String,
    imap_port: u16,
    smtp_port: u16,
) -> OAuthSetup {
    OAuthSetup {
        registration: Registration {
            authorize_url: "https://login.example.com/authorize".into(),
            token_url: token_url.into(),
            client_id: "catmail".into(),
            client_secret: local_client_secret(provider).map(Into::into),
        },
        imap: local_server(imap_port),
        smtp: local_server(smtp_port),
        graph: (provider == OAuthProvider::Microsoft).then_some(graph_url),
    }
}
