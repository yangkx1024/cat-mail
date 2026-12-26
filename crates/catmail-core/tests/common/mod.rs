//! Shared test fixtures and helpers for integration tests against fake IMAP and SMTP
//! servers.

use std::sync::Arc;
use std::time::Duration;

use catmail_core::test_support::{
    TestSecrets, add_fake_account, client_builder, local_account, local_server,
};
use catmail_core::{
    AccountId, Address, Draft, DraftBody, DraftChanges, DraftContent, DraftId, Event, Flags,
    Folder, FolderId, FolderSyncReport, ListQuery, MailClient, MailClientBuilder, MessageId,
    MessageSummary, ReplayReport, SearchQuery, ServerConfig, SyncReport, UnifiedFolder, Verify,
};
use catmail_testkit::{FakeImap, FakeMailbox, FakeSmtp, ServerState, SmtpState};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;

/// Gmail's answer to logging in (or a command) once the account went over its download
/// limit.
#[allow(dead_code)]
pub const GMAIL_OVER_LIMIT: &str =
    "[ALERT] Account exceeded command or bandwidth limits. (Failure)";

/// NetEase's answer to a FETCH once the account went over its daily download limit.
#[allow(dead_code)]
pub const NETEASE_OVER_LIMIT: &str = "Fetch volume limit exceed";

/// Gmail's mailbox holding every message, a location.
#[allow(dead_code)]
pub const ALL_MAIL: &str = "[Gmail]/All Mail";

/// Over the whole-message limit, with text and a 3 MiB base64 attachment: its body is
/// fetched without the attachment, which is fetched on its own when needed.
#[allow(dead_code)]
pub fn large_message() -> Vec<u8> {
    let mut raw = b"From: Bob <bob@example.com>\r\n\
        Subject: Big file\r\n\
        Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
        --b\r\n\
        Content-Type: text/plain\r\n\r\n\
        The video is attached.\r\n\
        --b\r\n\
        Content-Type: video/mp4; name=\"clip.mp4\"\r\n\
        Content-Disposition: attachment; filename=\"clip.mp4\"\r\n\
        Content-Transfer-Encoding: base64\r\n\r\n"
        .to_vec();
    // 3 MiB of 'A' encodes to zeros.
    for _ in 0..(3 * 1024 * 1024 / 76) {
        raw.extend_from_slice(&[b'A'; 76]);
        raw.extend_from_slice(b"\r\n");
    }
    raw.extend_from_slice(b"--b--\r\n");
    raw
}

/// Fake servers and a client with one account on them (alice@example.com, logging in
/// as alice / pw), not yet synced.
pub struct Env {
    pub fake: FakeImap,
    // Only the send tests look at it; the others just keep it running.
    #[allow(dead_code)]
    pub smtp: FakeSmtp,
    pub client: MailClient,
    pub account: AccountId,
    // For opening the client again.
    #[allow(dead_code)]
    pub secrets: Arc<TestSecrets>,
    #[allow(dead_code)]
    pub dir: tempfile::TempDir,
}

/// A client on a data directory of its own, built by `build` from a builder with the
/// runtime and secrets set; no account yet. Keep the directory for as long as the client.
pub fn client(
    build: impl FnOnce(MailClientBuilder) -> MailClientBuilder,
) -> (MailClient, Arc<TestSecrets>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(TestSecrets::default());
    let client = build(client_builder(dir.path(), secrets.clone()))
        .open()
        .unwrap();
    (client, secrets, dir)
}

/// Closes `client` and opens it again on the same data directory with `secrets`, built by
/// `build` as in [`client`].
#[allow(dead_code)]
pub async fn reopen(
    client: &mut MailClient,
    secrets: &Arc<TestSecrets>,
    build: impl FnOnce(MailClientBuilder) -> MailClientBuilder,
) {
    let dir = client.config().data_dir().to_owned();
    let closed = client.closed();
    client.shut_down();
    closed.await;
    *client = build(client_builder(&dir, secrets.clone())).open().unwrap();
}

/// A draft to bob@example.com saying `text`.
#[allow(dead_code)]
pub fn to_bob(subject: &str, text: &str) -> DraftContent {
    DraftContent {
        subject: subject.into(),
        to: vec![addr("bob@example.com")],
        body: DraftBody::plain(text),
        ..Default::default()
    }
}

impl Env {
    /// Creates a draft of the account saying `content`, from its default identity.
    #[allow(dead_code)]
    pub async fn new_draft(&self, content: DraftContent) -> DraftId {
        self.client
            .create_draft(self.account, None, content, Vec::new())
            .await
            .unwrap()
            .id
    }

    #[allow(dead_code)]
    pub async fn edit(&self, id: DraftId, content: DraftContent) -> catmail_core::Result<Draft> {
        let draft = self.client.get_draft(id).await?.expect("the draft");
        let changes = DraftChanges::all(draft.identity, content);
        self.client.update_draft(id, changes).await
    }

    /// Starts `f` with the server holding its answer to `command`, and waits until the
    /// server has it: what follows happens while the server is at it, until
    /// [`Held::finish`].
    #[allow(dead_code)]
    pub async fn while_held<F>(
        &self,
        command: &str,
        f: impl FnOnce(MailClient) -> F,
    ) -> Held<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send,
    {
        let (gate, before) = {
            let mut st = self.fake.state();
            (st.hold(command), st.received(command))
        };
        let task = tokio::spawn(f(self.client.clone()));
        self.fake
            .wait_until(|st| st.received(command) > before)
            .await;
        Held { task, gate }
    }

    /// Starts `f`, and waits until it waits for another sync of the account to finish:
    /// one held by [`while_held`](Self::while_held), say.
    #[allow(dead_code)]
    pub async fn queued_for_sync<F>(&self, f: impl FnOnce(MailClient) -> F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send,
    {
        let waiting = || self.client.sync_waiting(self.account);
        let before = waiting();
        let task = tokio::spawn(f(self.client.clone()));
        eventually("a call queued for the sync", async || waiting() > before).await;
        task
    }
}

/// A call the server is holding the answer to a command of, from [`Env::while_held`].
#[allow(dead_code)]
pub struct Held<T> {
    task: JoinHandle<T>,
    gate: Arc<Semaphore>,
}

#[allow(dead_code)]
impl<T> Held<T> {
    /// Lets the server answer, and waits for the call to finish.
    pub async fn finish(self) -> T {
        self.gate.add_permits(Semaphore::MAX_PERMITS);
        self.task.await.unwrap()
    }
}

pub async fn env(state: ServerState) -> Env {
    env_with(state, SmtpState::new("alice", "pw"), false).await
}

#[allow(dead_code)]
pub fn addr(email: &str) -> Address {
    Address {
        name: None,
        email: email.into(),
    }
}

/// The events received and not read yet.
#[allow(dead_code)]
pub fn drain(events: &mut tokio::sync::broadcast::Receiver<Event>) -> Vec<Event> {
    std::iter::from_fn(|| events.try_recv().ok()).collect()
}

#[allow(dead_code)]
pub fn new_mail(events: Vec<Event>) -> Vec<Vec<MessageId>> {
    events
        .into_iter()
        .filter_map(|e| match e {
            Event::NewMail { messages, .. } => Some(messages),
            _ => None,
        })
        .collect()
}

#[allow(dead_code)]
pub fn status_changes(
    events: &mut tokio::sync::broadcast::Receiver<Event>,
    account: AccountId,
) -> usize {
    drain(events)
        .into_iter()
        .filter(|e| *e == Event::AccountStatusChanged { account })
        .count()
}

#[allow(dead_code)]
pub async fn synced_env(state: ServerState) -> Env {
    let env = env(state).await;
    env.client.sync_account(env.account).await.unwrap();
    env
}

pub async fn env_with(state: ServerState, smtp: SmtpState, background: bool) -> Env {
    env_built(state, smtp, |b| b.send_in_background(background)).await
}

/// With the client built by `build`, from a builder with the data directory, runtime and
/// secrets set.
pub async fn env_built(
    state: ServerState,
    smtp: SmtpState,
    build: impl FnOnce(MailClientBuilder) -> MailClientBuilder,
) -> Env {
    env_added(state, smtp, Verify::Skip, build).await
}

pub async fn env_added(
    state: ServerState,
    smtp: SmtpState,
    verify: Verify,
    build: impl FnOnce(MailClientBuilder) -> MailClientBuilder,
) -> Env {
    let fake = FakeImap::start(state).await;
    let smtp = FakeSmtp::start(smtp).await;
    let (client, secrets, dir) = client(build);
    let account = client
        .add_account(
            local_account("alice", fake.port(), smtp.port()),
            "pw".into(),
            verify,
        )
        .await
        .unwrap()
        .id;
    Env {
        fake,
        smtp,
        client,
        account,
        secrets,
        dir,
    }
}

impl Env {
    /// Closes the client and opens it again on the same data directory, built by
    /// `build` as in [`env_built`].
    #[allow(dead_code)]
    pub async fn reopen(&mut self, build: impl FnOnce(MailClientBuilder) -> MailClientBuilder) {
        reopen(&mut self.client, &self.secrets, build).await;
    }

    /// Another account, `email`, on a fake server of its own holding `state` (logging in
    /// as its user), sending through this one's SMTP server; synced. Returns the server,
    /// which must be kept running.
    #[allow(dead_code)]
    pub async fn add_fake_account(&self, state: ServerState, email: &str) -> (FakeImap, AccountId) {
        add_fake_account(&self.client, state, email, self.smtp.port()).await
    }
}

/// Each entry a flush of the outbox worked on, as (status, attempts).
pub fn counts(report: catmail_core::FlushReport) -> Vec<(catmail_core::OutboxStatus, u32)> {
    report
        .entries
        .into_iter()
        .map(|e| (e.status, e.attempts))
        .collect()
}

/// Waits until `ready` returns true, trying every few milliseconds. Panics after 10
/// seconds.
#[allow(dead_code)]
pub async fn eventually(what: &str, mut ready: impl AsyncFnMut() -> bool) {
    let poll = async {
        while !ready().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    if tokio::time::timeout(Duration::from_secs(10), poll)
        .await
        .is_err()
    {
        panic!("timed out waiting for {what}");
    }
}

impl Env {
    /// The identity made with the account, while it is the default.
    #[allow(dead_code)]
    pub async fn own_identity(&self) -> catmail_core::Identity {
        let identities = self.client.list_identities(self.account).await.unwrap();
        assert!(identities[0].is_default);
        identities[0].clone()
    }

    #[allow(dead_code)]
    pub fn smtp_config(&self) -> ServerConfig {
        local_server(self.smtp.port())
    }

    /// Works through the outbox once: each entry worked on, as (status, attempts).
    #[allow(dead_code)]
    pub async fn flush(&self) -> Vec<(catmail_core::OutboxStatus, u32)> {
        counts(self.client.flush_outbox(self.account).await.unwrap())
    }

    /// Runs SQL on the client's database behind its back, e.g. to add a trigger that
    /// makes some writes fail, as a full disk would.
    #[allow(dead_code)]
    pub fn sql(&self, sql: &str) {
        rusqlite::Connection::open(self.client.config().db_path())
            .unwrap()
            .execute_batch(sql)
            .unwrap();
    }

    #[allow(dead_code)]
    pub fn query<T: rusqlite::types::FromSql>(&self, sql: &str) -> T {
        rusqlite::Connection::open(self.client.config().db_path())
            .unwrap()
            .query_row(sql, [], |r| r.get(0))
            .unwrap()
    }

    #[allow(dead_code)]
    pub async fn list(&self, name: &str) -> Vec<MessageSummary> {
        let folder = self.folder(name).await;
        self.client
            .list_messages(folder.id, ListQuery::new(100))
            .await
            .unwrap()
    }

    #[allow(dead_code)]
    pub async fn id_of(&self, name: &str, subject: &str) -> MessageId {
        self.list(name)
            .await
            .into_iter()
            .find(|m| m.subject.as_deref() == Some(subject))
            .unwrap_or_else(|| panic!("no {subject} in {name}"))
            .id
    }

    /// The subjects of the conversation of `subject` in folder `name`, oldest first.
    #[allow(dead_code)]
    pub async fn conversation(&self, name: &str, subject: &str) -> Vec<String> {
        let id = self.id_of(name, subject).await;
        let found = self.client.conversation(id).await.unwrap();
        (found.into_iter())
            .map(|m| m.summary.subject.unwrap())
            .collect()
    }

    /// (subject, flags) of the folder's messages, newest first.
    #[allow(dead_code)]
    pub async fn messages(&self, name: &str) -> Vec<(String, Flags)> {
        let folder = self.folder(name).await;
        self.client
            .list_messages(folder.id, ListQuery::new(10_000))
            .await
            .unwrap()
            .into_iter()
            .map(|m| (m.subject.unwrap_or_default(), m.flags))
            .collect()
    }

    /// Subjects the folder lists, newest first.
    #[allow(dead_code)]
    pub async fn subjects(&self, name: &str) -> Vec<String> {
        self.messages(name).await.into_iter().map(|m| m.0).collect()
    }

    /// Subjects a unified folder lists, sorted.
    #[allow(dead_code)]
    pub async fn unified_subjects(&self, folder: UnifiedFolder) -> Vec<String> {
        let page = self.client.list_unified(folder, ListQuery::new(50)).await;
        let mut subjects: Vec<_> = (page.unwrap().into_iter())
            .filter_map(|m| m.subject)
            .collect();
        subjects.sort();
        subjects
    }

    /// The folders of the messages a search finds, newest first.
    #[allow(dead_code)]
    pub async fn search_folders(&self, text: &str) -> Vec<FolderId> {
        let found = self.client.search(SearchQuery::new(text)).await.unwrap();
        found.into_iter().map(|m| m.folder_id).collect()
    }

    /// The one draft of another client the Drafts folder lists.
    #[allow(dead_code)]
    pub async fn server_draft(&self) -> MessageId {
        let listed = self.client.list_server_drafts(Some(self.account)).await;
        let listed = listed.unwrap();
        assert_eq!(listed.len(), 1, "{listed:?}");
        listed[0].id
    }

    /// Changes the subject of `draft`.
    #[allow(dead_code)]
    pub async fn retitle(&self, draft: DraftId, subject: &str) {
        let changes = DraftChanges {
            subject: Some(subject.into()),
            ..Default::default()
        };
        self.client.update_draft(draft, changes).await.unwrap();
    }

    /// Subjects of the drafts listed, newest first: the local ones, and those written in
    /// other clients. Checks that they are as many as counted.
    #[allow(dead_code)]
    pub async fn drafts_listed(&self) -> (Vec<String>, Vec<String>) {
        let local = self.client.list_drafts(Some(self.account)).await.unwrap();
        let server = self
            .client
            .list_server_drafts(Some(self.account))
            .await
            .unwrap();
        let count = self.client.count_drafts(self.account).await.unwrap();
        assert_eq!(count, local.len() + server.len());
        let overview = self.client.overview().await.unwrap();
        let account = overview.iter().find(|o| o.account.id == self.account);
        let counted = account.map(|o| (o.drafts, o.server_drafts));
        assert_eq!(counted, Some((local.len(), server.len())));
        (
            local.into_iter().map(|d| d.subject).collect(),
            server
                .into_iter()
                .map(|m| m.subject.unwrap_or_default())
                .collect(),
        )
    }

    #[allow(dead_code)]
    pub async fn folder(&self, name: &str) -> Folder {
        self.client
            .find_folder(self.account, name)
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("no folder {name}"))
    }

    #[allow(dead_code)]
    pub async fn replay(&self) -> ReplayReport {
        self.client.replay_pending(self.account).await.unwrap()
    }

    #[allow(dead_code)]
    pub fn examined(&self, start: usize) -> Vec<String> {
        self.commands_since(start)
            .into_iter()
            .filter_map(|c| {
                let name = c.strip_prefix("EXAMINE ")?;
                let name = match name.strip_prefix('"') {
                    Some(quoted) => quoted.split('"').next(),
                    None => name.split(' ').next(),
                };
                name.map(str::to_owned)
            })
            .collect()
    }

    #[allow(dead_code)]
    pub fn searches(&self, start: usize) -> Vec<String> {
        self.commands_since(start)
            .into_iter()
            .filter(|c| c.starts_with("UID SEARCH"))
            .collect()
    }

    /// Commands the server received from the `start`-th on, without tags.
    #[allow(dead_code)]
    pub fn commands_since(&self, start: usize) -> Vec<String> {
        self.fake.commands_since(start)
    }
}

#[allow(dead_code)]
pub fn folder_report<'a>(report: &'a SyncReport, name: &str) -> &'a FolderSyncReport {
    report.folders.iter().find(|f| f.name == name).unwrap()
}

/// One message in INBOX, a copy of it in Important and in All Mail (not marked `\\All`),
/// and an empty Trash.
#[allow(dead_code)]
pub fn copied() -> ServerState {
    let mut state = ServerState::new("alice", "pw");
    state.inbox().append_simple("copied");
    let raw = state.inbox().messages[0].raw.clone();
    for name in ["All Mail", "Important"] {
        let mut mailbox = FakeMailbox::new(name);
        mailbox.append(&raw, &[]);
        state.mailboxes.push(mailbox);
    }
    state
        .mailboxes
        .push(FakeMailbox::new("Trash").with_attribute("\\Trash"));
    state
}

/// A sparse file of `size` bytes in `dir`: only what is read gets written.
#[allow(dead_code)]
pub fn sparse(dir: &std::path::Path, name: &str, size: u64) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::File::create(&path).unwrap().set_len(size).unwrap();
    path
}

#[allow(dead_code)]
pub fn files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(self::files(&path));
        } else {
            files.push(path);
        }
    }
    files
}
