//! Shared test fixtures for CLI unit tests.

use std::sync::{Arc, Mutex};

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

tokio::task_local! {
    /// Where the command that [`Printed::during`] runs writes, in place of the test's own
    /// stdout and stderr.
    static PRINTED: Printed;
}

/// What a command wrote to stdout and to stderr, for a test to look at.
#[derive(Clone, Default)]
pub(crate) struct Printed {
    out: Arc<Mutex<Vec<u8>>>,
    err: Arc<Mutex<String>>,
}

impl Printed {
    /// Runs `command`, keeping what it writes from then on. What it writes from a task it
    /// spawns is not kept.
    pub(crate) fn during<F: Future>(&self, command: F) -> impl Future<Output = F::Output> + use<F> {
        PRINTED.scope(self.clone(), command)
    }

    /// What went to stdout so far.
    pub(crate) fn out(&self) -> String {
        String::from_utf8(self.out.lock().unwrap().clone()).expect("the output is text")
    }

    /// What went to stderr so far.
    pub(crate) fn err(&self) -> String {
        self.err.lock().unwrap().clone()
    }

    /// Keeps `bytes` written to stdout. False when no test is looking: they are then
    /// written as usual.
    pub(crate) fn keep_out(bytes: &[u8]) -> bool {
        PRINTED
            .try_with(|printed| printed.out.lock().unwrap().extend_from_slice(bytes))
            .is_ok()
    }

    /// Like [`keep_out`](Self::keep_out), for stderr.
    pub(crate) fn keep_err(text: &str) -> bool {
        PRINTED
            .try_with(|printed| printed.err.lock().unwrap().push_str(text))
            .is_ok()
    }
}

/// What `command` prints to stdout; it has to succeed.
pub(crate) async fn printed(command: impl Future<Output = anyhow::Result<()>>) -> String {
    let printed = Printed::default();
    if let Err(err) = printed.during(command).await {
        panic!("{err:#}\nafter printing:\n{}", printed.out());
    }
    printed.out()
}

/// What `command` prints with `--json`.
pub(crate) async fn printed_json(
    command: impl Future<Output = anyhow::Result<()>>,
) -> serde_json::Value {
    let text = printed(command).await;
    serde_json::from_str(&text).unwrap_or_else(|err| panic!("{err}: {text}"))
}
