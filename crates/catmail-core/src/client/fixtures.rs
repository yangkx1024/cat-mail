//! What the unit tests of the client and the engine behind it share: clients on a
//! temporary data directory, and accounts and drafts to work on. A keyring that holds up
//! writes on cue is `test_support`'s `TestSecrets`.

use std::path::Path;
use std::sync::Arc;

use catmail_types::{
    AccountId, Address, Draft, DraftContent, NewAccount, OutboxEntry, Security, ServerConfig,
};

use crate::test_support::client_builder;
use crate::{MailClient, SecretStore, Verify};

/// A client on `dir`, on the test's runtime.
pub(crate) fn open_client(dir: &Path, secrets: Arc<dyn SecretStore>) -> MailClient {
    client_builder(dir, secrets).open().unwrap()
}

pub(crate) async fn client_with_account(
    dir: &Path,
    secrets: Arc<dyn SecretStore>,
    email: &str,
) -> (MailClient, AccountId) {
    let client = open_client(dir, secrets);
    let account = client
        .add_account(new_account(email), "pw".into(), Verify::Skip)
        .await
        .unwrap();
    (client, account.id)
}

pub(crate) fn new_account(email: &str) -> NewAccount {
    NewAccount {
        email: email.into(),
        display_name: None,
        username: email.into(),
        imap: ServerConfig {
            host: "imap.example.com".into(),
            port: 993,
            security: Security::Tls,
        },
        smtp: ServerConfig {
            host: "smtp.example.com".into(),
            port: 465,
            security: Security::Tls,
        },
    }
}

pub(crate) async fn draft_to_b(client: &MailClient, account: AccountId) -> Draft {
    let content = DraftContent {
        to: vec![Address {
            name: None,
            email: "b@example.com".into(),
        }],
        ..Default::default()
    };
    client
        .create_draft(account, None, content, Vec::new())
        .await
        .unwrap()
}

pub(crate) async fn queue_one(client: &MailClient, account: AccountId) -> OutboxEntry {
    let draft = draft_to_b(client, account).await;
    client.send_draft(draft.id).await.unwrap()
}

pub(crate) fn secret_key(client: &MailClient, id: AccountId) -> String {
    client
        .engine()
        .unwrap()
        .storage()
        .read(|db| db.accounts().secret_key(id))
        .unwrap()
        .unwrap()
}
