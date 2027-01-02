//! Headless end-to-end GUI tests driving the real app windows via `nsh-testing` (`shell/headless.rs`).
//!
//! - Runs against `catmail-testkit` fake IMAP, SMTP, OAuth, and Graph servers.
//! - Tests run serially because the engine and settings are process-wide; each test uses its
//!   own client and temp data directory.
//! - Scopes selectors with [`TestWindow::at`] when multiple windows are open.

mod accounts;
mod agents;
mod attachments;
mod backup;
mod drafts;
mod folders;
mod gmail;
mod layout;
mod marking;
mod outbox;
mod reading;
mod rules;
mod sending;
mod settings;
mod sign_in;
mod updates;
mod writing;

use std::sync::Arc;

use catmail_core::test_support::{OAuthFakes, add_fake_account, add_synced_account, local_account};
use catmail_core::{
    AccountId, Config, DraftBody, DraftContent, DraftSummary, ListQuery, MailClient,
    MailClientBuilder, MemorySecrets, MessageId, OAuthProvider, SyncSchedule,
};
use catmail_testkit::{FakeImap, FakeMailbox, FakeSmtp, ServerState, SmtpState};
use mail_parser::{Message, MessageParser};
use nsh_testing::Headless;

use crate::shell::headless::{Desktop, TestWindow, Turn, WAIT, poll_until};

/// Seed INBOX messages (oldest first) as `(subject, body)` pairs from Bob.
const INBOX: &[(&str, &str)] = &[
    ("Lunch on Friday", "Shall we try the new place?\r\n"),
    ("Quarterly report", "The numbers are in.\r\n"),
    ("Weekend plans", "Hiking, if the weather holds.\r\n"),
];

/// Additional server mailboxes beside INBOX with their IMAP special-use attributes.
const FOLDERS: &[(&str, &str)] = &[
    ("Archive", "\\Archive"),
    ("Drafts", "\\Drafts"),
    ("Sent", "\\Sent"),
    ("Trash", "\\Trash"),
];

/// Test harness owning fake IMAP/SMTP/OAuth servers, a [`MailClient`], and (except in [`TestMail::without_account`]) a synced account.
pub struct TestMail {
    client: MailClient,
    account: Option<AccountId>,
    pub imap: FakeImap,
    pub smtp: FakeSmtp,
    /// Fake OAuth/Graph servers when started via [`TestMail::signing_in_with`].
    pub provider: Option<OAuthFakes>,
    dir: tempfile::TempDir,
    // Runtime for fake servers only; `MailClient` manages its own runtime.
    servers: tokio::runtime::Runtime,
    // Acquired first and dropped last so queued tests do not hold servers or clients.
    turn: Turn,
}

impl TestMail {
    /// Starts the harness with `alice@example.com` (password `"pw"`), [`INBOX`], and [`FOLDERS`] synced.
    pub fn start() -> Self {
        Self::start_with_older(0)
    }

    /// Like [`start`](Self::start), adding `older` earlier INBOX messages ([`older_subject`]) to force a scrollable list.
    pub fn start_with_older(older: usize) -> Self {
        Self::start_with(older, &[])
    }

    /// Like [`start`](Self::start), appending `raw` RFC 822 messages to INBOX.
    pub fn start_with_messages(raw: &[&str]) -> Self {
        Self::start_with(0, raw)
    }

    fn start_with(older: usize, raw: &[&str]) -> Self {
        let mut mail = Self::without_account_with(older, raw, None);
        let mut new = local_account("alice", mail.imap.port(), mail.smtp.port());
        new.display_name = Some("Alice".into());
        let account = pollster::block_on(add_synced_account(&mail.client, new, "pw"));
        mail.account = Some(account);
        mail
    }

    /// Starts the fake servers and an unconfigured client with no accounts.
    pub fn without_account() -> Self {
        Self::without_account_with(0, &[], None)
    }

    /// Like [`without_account`](Self::without_account), configuring fake OAuth and Graph endpoints for `provider`.
    pub fn signing_in_with(provider: OAuthProvider) -> Self {
        Self::without_account_with(0, &[], Some(provider))
    }

    fn without_account_with(older: usize, raw: &[&str], oauth: Option<OAuthProvider>) -> Self {
        let turn = Turn::take();
        let (mut state, smtp) = match oauth {
            Some(_) => (OAuthFakes::imap(), OAuthFakes::smtp()),
            None => (
                ServerState::new("alice", "pw"),
                SmtpState::new("alice", "pw"),
            ),
        };
        for n in 0..older {
            let raw = format!(
                "From: Bob <bob@example.com>\r\nTo: alice@example.com\r\nSubject: {}\r\n\
                 Date: Fri, 16 Oct 2026 {:02}:{:02}:00 +0800\r\nMessage-ID: <older{n}@example.com>\r\n\
                 \r\nOlder.\r\n",
                older_subject(n),
                n / 60,
                n % 60,
            );
            state.inbox().append(raw.as_bytes(), &[]);
        }
        for (n, (subject, text)) in INBOX.iter().enumerate() {
            let raw = format!(
                "From: Bob <bob@example.com>\r\nTo: alice@example.com\r\nSubject: {subject}\r\n\
                 Date: Sat, 17 Oct 2026 09:0{n}:00 +0800\r\nMessage-ID: <{n}@example.com>\r\n\
                 \r\n{text}"
            );
            state.inbox().append(raw.as_bytes(), &[]);
        }
        for raw in raw {
            state.inbox().append(raw.as_bytes(), &[]);
        }
        for (name, attribute) in FOLDERS {
            state
                .mailboxes
                .push(FakeMailbox::new(name).with_attribute(attribute));
        }
        let servers = servers_runtime();
        let imap = servers.block_on(FakeImap::start(state));
        let smtp = servers.block_on(FakeSmtp::start(smtp));
        let provider = oauth.map(|provider| servers.block_on(OAuthFakes::start(provider)));
        let dir = tempfile::tempdir().unwrap();
        let client = open_client(dir.path(), |b| match &provider {
            Some(fakes) => fakes.sign_in_against(b, imap.port(), smtp.port()),
            None => b,
        });
        Self {
            client,
            account: None,
            imap,
            smtp,
            provider,
            dir,
            servers,
            turn,
        }
    }

    /// Leaves `raw` in Drafts as a draft another client wrote, and syncs the account.
    pub fn server_draft(&self, raw: &[u8]) -> AccountId {
        self.imap
            .state()
            .mailbox_mut("Drafts")
            .append(raw, &["\\Draft"]);
        let account = self.account.expect("an account");
        pollster::block_on(self.client.sync_account(account)).unwrap();
        account
    }

    /// Returns message subjects currently in server mailbox `name`, in UID order.
    pub fn on_server(&self, name: &str) -> Vec<String> {
        let state = self.imap.state();
        let Some(mailbox) = state.mailboxes.iter().find(|m| m.name == name) else {
            return Vec::new();
        };
        mailbox
            .messages
            .iter()
            .filter_map(|m| Some(parse(&m.raw).subject()?.to_owned()))
            .collect()
    }

    /// Looks up `(AccountId, MessageId)` in INBOX by `subject` from the local client.
    pub fn inbox_message(&self, subject: &str) -> (AccountId, MessageId) {
        let account = self.account.expect("an account");
        let messages = pollster::block_on(
            self.client
                .list_inboxes(Some(vec![account]), ListQuery::new(1000)),
        )
        .unwrap();
        let message = messages
            .iter()
            .find(|m| m.subject.as_deref() == Some(subject))
            .unwrap_or_else(|| panic!("no {subject:?} in the INBOX"));
        (account, message.id)
    }

    /// Writes a draft with `subject` on this computer and syncs the account.
    pub fn local_draft(&self, subject: &str) {
        let account = self.account.expect("an account");
        pollster::block_on(self.client.create_draft(
            account,
            None,
            DraftContent {
                subject: subject.into(),
                body: DraftBody::plain("Written here."),
                ..DraftContent::default()
            },
            Vec::new(),
        ))
        .unwrap();
        pollster::block_on(self.client.sync_account(account)).unwrap();
    }

    /// Appends the `raw` RFC 822 message to server mailbox `name` and syncs the account.
    pub fn deliver_to(&self, name: &str, raw: &str) {
        (self.imap.state().mailbox_mut(name)).append(raw.as_bytes(), &[]);
        let account = self.account.expect("an account");
        pollster::block_on(self.client.sync_account(account)).unwrap();
    }

    /// Returns the flags of the message with `subject` in server mailbox `name`.
    pub fn flags_on_server(&self, name: &str, subject: &str) -> Vec<String> {
        let state = self.imap.state();
        let mailbox = state.mailboxes.iter().find(|m| m.name == name);
        let mut messages = mailbox.into_iter().flat_map(|m| &m.messages);
        let message = messages.find(|m| parse(&m.raw).subject() == Some(subject));
        message.map(|m| m.flags.clone()).unwrap_or_default()
    }

    /// Returns `true` if the IMAP server currently contains mailbox `name`.
    pub fn has_folder(&self, name: &str) -> bool {
        self.imap.state().mailbox_names().iter().any(|n| n == name)
    }

    /// Adds and syncs another account on a fake server holding `state`. Returns the server,
    /// which must be kept alive by the caller.
    pub fn add_account(&self, state: ServerState) -> (FakeImap, AccountId) {
        let email = format!("{}@example.com", state.username);
        self.servers.block_on(add_fake_account(
            &self.client,
            state,
            &email,
            self.smtp.port(),
        ))
    }

    /// Returns raw message payloads received by the fake SMTP server in delivery order.
    pub fn delivered(&self) -> Vec<Vec<u8>> {
        self.smtp
            .state()
            .received
            .iter()
            .map(|m| m.data.clone())
            .collect()
    }

    /// Launches the headless app and waits until the main window renders INBOX.
    pub fn open(&self) -> (Desktop, TestWindow) {
        self.open_with_locale(None)
    }

    /// Launches the headless app with an optional simulated OS `locale` and waits for INBOX.
    pub fn open_with_locale(&self, locale: Option<&str>) -> (Desktop, TestWindow) {
        let (mut desktop, main) = self.open_window_with_locale(locale);
        let last = INBOX.last().unwrap().0;
        desktop
            .app
            .wait_for_within(&main.at(last), WAIT)
            .unwrap_or_else(|e| panic!("{e}"));
        (desktop, main)
    }

    /// Like [`open`](Self::open), on a clock that only the test moves
    /// ([`Desktop::start_on_held_clock`]).
    pub fn open_on_held_clock(&self) -> (Desktop, TestWindow) {
        let mut desktop = Desktop::start_on_held_clock(self.client.clone(), parts(), &self.turn);
        let main = desktop.window(crate::shell::APP_NAME);
        let last = INBOX.last().unwrap().0;
        desktop
            .app
            .wait_for_within(&main.at(last), WAIT)
            .unwrap_or_else(|e| panic!("{e}"));
        (desktop, main)
    }

    /// Launches the headless app and returns its main window immediately without waiting for INBOX.
    pub fn open_window(&self) -> (Desktop, TestWindow) {
        self.open_window_with_locale(None)
    }

    fn open_window_with_locale(&self, locale: Option<&str>) -> (Desktop, TestWindow) {
        let mut desktop = Desktop::start(self.client.clone(), parts(), locale, &self.turn);
        let main = desktop.window(crate::shell::APP_NAME);
        (desktop, main)
    }

    /// Runs `open` and returns the browser URL launched for OAuth sign-in.
    pub fn provider_page(&self, app: &mut Headless, open: impl FnOnce(&mut Headless)) -> String {
        let before = app.screen().opened_urls().len();
        open(app);
        app.wait_until("the browser opened", WAIT, |screen| {
            screen.opened_urls().len() > before
        })
        .unwrap();
        app.screen().opened_urls()[before].clone()
    }

    /// Approves OAuth sign-in at `url` so the fake provider redirects back to the app.
    pub fn sign_in_in_the_browser(&self, url: &str) {
        let provider = self.provider.as_ref().expect("a provider");
        let approved = provider.endpoint.approve_in_the_browser(url);
        self.servers.block_on(approved);
    }

    /// Returns the email addresses of all configured accounts.
    pub fn account_emails(&self) -> Vec<String> {
        let accounts = pollster::block_on(self.client.list_accounts()).unwrap();
        accounts.into_iter().map(|a| a.email).collect()
    }

    /// Reopens the data directory in a fresh client after quit and returns saved drafts.
    pub fn drafts_after_quitting(&self) -> Vec<DraftSummary> {
        let client = open_client(self.dir.path(), |b| b);
        let account = self.account.expect("an account");
        pollster::block_on(client.list_drafts(Some(account))).unwrap()
    }
}

/// Creates a single-worker Tokio runtime for fake test servers.
pub fn servers_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap()
}

/// Returns the subject string for the `n`th seeded older message.
pub fn older_subject(n: usize) -> String {
    format!("Older note {n}")
}

/// Builds headless `crate::shell::Parts` wiring the main window and notification clicks.
fn parts() -> crate::shell::Parts {
    crate::shell::Parts {
        main_window: |w| nsh_core::prelude::IntoElement::into_element(crate::mailbox::window(w)),
        started: || {},
        engine_opened: || {},
        engine_opened_in_app: || {},
        notification_pressed: crate::system::notification_pressed,
    }
}

/// Starts the app directly on `dir` without pre-opening the client, for testing corrupted-store recovery.
pub fn open_app_on(dir: &std::path::Path) -> (Turn, Desktop, TestWindow) {
    let turn = Turn::take();
    let builder =
        MailClient::builder(Config::with_data_dir(dir)).secrets(Arc::new(MemorySecrets::default()));
    let mut desktop = Desktop::start_opening(builder, parts(), &turn);
    let main = desktop.window(crate::shell::APP_NAME);
    (turn, desktop, main)
}

/// Opens a [`MailClient`] on `dir` with background sync and send enabled, once no engine holds
/// it: an app that quit closes its engine on a thread of its own (`MailClient::shut_down`), so
/// the lock on its data directory can outlive it for a moment.
fn open_client(
    dir: &std::path::Path,
    build: impl Fn(MailClientBuilder) -> MailClientBuilder,
) -> MailClient {
    let open = || {
        let builder = MailClient::builder(Config::with_data_dir(dir))
            .secrets(Arc::new(MemorySecrets::default()))
            .sync_in_background(Some(SyncSchedule::default()))
            .send_in_background(true);
        build(builder).open()
    };
    let mut opened = open();
    poll_until(WAIT, || {
        if !matches!(opened, Err(catmail_core::Error::AlreadyRunning(_))) {
            return true;
        }
        opened = open();
        false
    });
    opened.unwrap()
}

pub fn parse(raw: &[u8]) -> Message<'_> {
    MessageParser::new().parse(raw).expect("a message")
}

/// Polls `done` until it returns `true` or times out after [`WAIT`].
pub fn wait_until(what: &str, done: impl FnMut() -> bool) {
    assert!(poll_until(WAIT, done), "timed out: {what}");
}

/// The window's question dialog (`form::question_dialog`).
pub const QUESTION: &str = "role:alertdialog";

/// Waits for the window's question dialog and returns the texts on screen, one per line.
pub fn asked(app: &mut Headless) -> String {
    app.wait_for_within(QUESTION, WAIT).unwrap();
    app.screen().texts().join("\n")
}

/// Waits for the window's question dialog and presses its `button`.
pub fn answer(app: &mut Headless, button: &str) {
    app.wait_for_within(QUESTION, WAIT).unwrap();
    app.press(&format!("{QUESTION} >> role:button[{button}]"))
        .unwrap();
}

/// Clicks `subject` in the list and waits for the reading pane to display it.
pub fn open_message(app: &mut Headless, subject: &str) {
    // As a text: a subject may start like a selector's prefix ("Re: ...").
    app.press(&format!("text:{subject}")).unwrap();
    app.wait_for_within(&format!("id:reader >> text:{subject}"), WAIT)
        .unwrap();
}

/// Opens a new composer window from the main window's Compose button.
pub fn compose(desktop: &mut Desktop, main: &TestWindow) -> TestWindow {
    desktop.app.press(&main.at("Compose")).unwrap();
    let composer = desktop.window("New message");
    desktop
        .app
        .wait_for_within(&composer.at("label:To"), WAIT)
        .unwrap();
    composer
}

/// Opens "Lunch on Friday" and launches a reply composer from the reader toolbar.
pub fn reply(desktop: &mut Desktop, main: &TestWindow) -> TestWindow {
    open_message(&mut desktop.app, "Lunch on Friday");
    desktop.app.press(&main.at("label:Reply")).unwrap();
    let composer = desktop.window("Re: Lunch on Friday");
    desktop
        .app
        .wait_for_within(&composer.at("label:To"), WAIT)
        .unwrap();
    composer
}

/// Closes `composer`, selects Drafts, and reopens `subject` in a new composer window.
pub fn reopen_draft(
    desktop: &mut Desktop,
    main: &TestWindow,
    composer: &TestWindow,
    subject: &str,
) -> TestWindow {
    desktop.close(composer);
    desktop.wait_closed(composer);
    let app = &mut desktop.app;
    app.press(&main.at("Drafts")).unwrap();
    app.wait_for_within(&main.at(subject), WAIT).unwrap();
    app.press(&main.at(subject)).unwrap();
    // Wait for the draft detail pane slide-in animation to reveal Edit.
    app.wait_for_within(&main.at("label:Edit"), WAIT).unwrap();
    app.press(&main.at("Edit")).unwrap();
    let again = desktop.window(subject);
    desktop
        .app
        .wait_for_within(&again.at("label:Send"), WAIT)
        .unwrap();
    again
}
