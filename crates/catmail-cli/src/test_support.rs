//! Shared test fixtures for CLI unit tests.

use std::sync::Arc;

use catmail_core::test_support::{TestSecrets, add_synced_account, client_builder, local_account};
use catmail_core::{AccountId, Identity, MailClient, NewIdentity, ServerConfig, Verify};
use catmail_testkit::FakeImap;

/// Opens a client in `dir` with no accounts.
pub(crate) fn client(dir: &std::path::Path) -> (MailClient, Arc<TestSecrets>) {
    let secrets = Arc::new(TestSecrets::default());
    (
        client_builder(dir, secrets.clone()).open().unwrap(),
        secrets,
    )
}

/// Opens a client in `dir` with `alice@example.com` synced once against `fake`.
pub(crate) async fn synced(fake: &FakeImap, dir: &std::path::Path) -> (MailClient, AccountId) {
    synced_with_smtp(fake, fake.port(), dir).await
}

/// Like [`synced`], using `smtp_port` for outbound SMTP.
pub(crate) async fn synced_with_smtp(
    fake: &FakeImap,
    smtp_port: u16,
    dir: &std::path::Path,
) -> (MailClient, AccountId) {
    let (client, _) = client(dir);
    let account = add_synced(&client, fake.port(), smtp_port, "alice").await;
    (client, account)
}

/// Adds `{user}@example.com` (password `"pw"`) on `imap_port`/`smtp_port` and syncs it.
pub(crate) async fn add_synced(
    client: &MailClient,
    imap_port: u16,
    smtp_port: u16,
    user: &str,
) -> AccountId {
    add_synced_account(client, local_account(user, imap_port, smtp_port), "pw").await
}

/// Adds `news@example.org` (SMTP login `resend`) without verifying credentials.
pub(crate) async fn add_news_identity(
    client: &MailClient,
    account: AccountId,
    smtp: ServerConfig,
) -> Identity {
    let new = NewIdentity {
        email: "news@example.org".into(),
        display_name: None,
        username: "resend".into(),
        smtp,
    };
    client
        .add_identity(account, new, "key".into(), Verify::Skip)
        .await
        .unwrap()
}
