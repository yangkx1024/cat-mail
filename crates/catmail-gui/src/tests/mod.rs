//! The app's windows driven as a user would, headless (nsh-testing's `Headless` running
//! the app's root: `shell/headless.rs`), against the fake IMAP and SMTP servers (and the
//! fake token endpoint and Graph, signing in with a provider): reading, writing, signing
//! in, the settings, the rules and the folders. A window's selectors are scoped to it
//! ([`TestWindow::at`]) where another window could match them too.
//!
//! Each test runs the whole app on a client of its own, one test at a time (the engine
//! and the settings are the process's). The client syncs and sends in the background, as
//! the app does: what the window changes reaches the servers on its own.

mod backup;
mod folders;
mod reading;
mod rules;
mod settings;
mod sign_in;
mod updates;
mod writing;

use std::sync::Arc;

use catmail_core::test_support::{OAuthFakes, add_synced_account, local_account};
use catmail_core::{
    AccountId, Config, DraftSummary, ListQuery, MailClient, MailClientBuilder, MemorySecrets,
    MessageId, OAuthProvider, SyncSchedule,
};
use catmail_testkit::{FakeImap, FakeMailbox, FakeSmtp, ServerState, SmtpState};
use mail_parser::{Message, MessageParser};
use nsh_testing::Headless;

use crate::shell::headless::{Desktop, TestWindow, Turn, WAIT, poll_until};

/// INBOX, oldest first: (subject, text), from Bob to the account.
const INBOX: &[(&str, &str)] = &[
    ("Lunch on Friday", "Shall we try the new place?\r\n"),
    ("Quarterly report", "The numbers are in.\r\n"),
    ("Weekend plans", "Hiking, if the weather holds.\r\n"),
];

/// The server's folders besides INBOX, with their special-use attributes.
const FOLDERS: &[(&str, &str)] = &[
    ("Archive", "\\Archive"),
    ("Drafts", "\\Drafts"),
    ("Sent", "\\Sent"),
    ("Trash", "\\Trash"),
];

/// The fake servers, a client and, unless [`TestMail::without_account`], an account on
/// them that it has synced.
pub struct TestMail {
    client: MailClient,
    account: Option<AccountId>,
    pub imap: FakeImap,
    pub smtp: FakeSmtp,
    /// Signing in with [`TestMail::signing_in_with`]'s provider.
    pub provider: Option<OAuthFakes>,
    dir: tempfile::TempDir,
    // The fake servers' only; the client runs its own runtime, as in the app.
    servers: tokio::runtime::Runtime,
    // Taken first and let go of last: a test waiting for its turn holds no servers or
    // client yet.
    turn: Turn,
}

impl TestMail {
    /// alice@example.com (password "pw"), with [`INBOX`] and [`FOLDERS`], synced.
    pub fn start() -> Self {
        Self::start_with_older(0)
    }

    /// [`start`](Self::start), with `older` more messages in the INBOX ([`older_subject`]),
    /// a day before the others: a list longer than the window.
    pub fn start_with_older(older: usize) -> Self {
        Self::start_with(older, &[])
    }

    /// [`start`](Self::start), with these messages in the INBOX too, after the others.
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

    /// The servers of [`start`](Self::start), and a client with no account yet.
    pub fn without_account() -> Self {
        Self::without_account_with(0, &[], None)
    }

    /// [`without_account`](Self::without_account), the servers taking alice@example.com
    /// signed in with `provider`, and the client signing in to it against [`OAuthFakes`].
    /// Other providers are the build's.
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

    /// The subjects in the server's mailbox `name`, in UID order.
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

    /// The INBOX's message with subject `subject`, as the client has it.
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

    /// Whether the server has a mailbox `name`.
    pub fn has_folder(&self, name: &str) -> bool {
        self.imap.state().mailbox_names().iter().any(|n| n == name)
    }

    /// The messages the SMTP server delivered, in order.
    pub fn delivered(&self) -> Vec<Vec<u8>> {
        self.smtp
            .state()
            .received
            .iter()
            .map(|m| m.data.clone())
            .collect()
    }

    /// The app on this client, and its main window once it lists the INBOX.
    pub fn open(&self) -> (Desktop, TestWindow) {
        self.open_with_locale(None)
    }

    /// [`open`](Self::open), simulating the OS language `locale` when given.
    pub fn open_with_locale(&self, locale: Option<&str>) -> (Desktop, TestWindow) {
        let (mut desktop, main) = self.open_window_with_locale(locale);
        let last = INBOX.last().unwrap().0;
        desktop
            .app
            .wait_for_within(&main.at(last), WAIT)
            .unwrap_or_else(|e| panic!("{e}"));
        (desktop, main)
    }

    /// The app on this client, and its main window as it opens.
    pub fn open_window(&self) -> (Desktop, TestWindow) {
        self.open_window_with_locale(None)
    }

    fn open_window_with_locale(&self, locale: Option<&str>) -> (Desktop, TestWindow) {
        let mut desktop = Desktop::start(self.client.clone(), parts(), locale, &self.turn);
        let main = desktop.window(crate::shell::APP_NAME);
        (desktop, main)
    }

    /// The provider's page that `open` opens in the browser.
    pub fn provider_page(&self, app: &mut Headless, open: impl FnOnce(&mut Headless)) -> String {
        let before = app.screen().opened_urls().len();
        open(app);
        app.wait_until("the browser opened", WAIT, |screen| {
            screen.opened_urls().len() > before
        })
        .unwrap();
        app.screen().opened_urls()[before].clone()
    }

    /// Signs in on the provider's page at `url`, the browser going back to the app.
    pub fn sign_in_in_the_browser(&self, url: &str) {
        let provider = self.provider.as_ref().expect("a provider");
        let approved = provider.endpoint.approve_in_the_browser(url);
        self.servers.block_on(approved);
    }

    /// The accounts' addresses, as the client has them.
    pub fn account_emails(&self) -> Vec<String> {
        let accounts = pollster::block_on(self.client.list_accounts()).unwrap();
        accounts.into_iter().map(|a| a.email).collect()
    }

    /// The account's drafts, read by a client opened again on the data directory once
    /// the app has quit.
    pub fn drafts_after_quitting(&self) -> Vec<DraftSummary> {
        let client = open_client(self.dir.path(), |b| b);
        let account = self.account.expect("an account");
        pollster::block_on(client.list_drafts(account)).unwrap()
    }
}

/// A runtime for fake servers: the client runs its own, as in the app.
pub fn servers_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap()
}

/// The subject of the `n`th of [`TestMail::start_with_older`]'s messages.
pub fn older_subject(n: usize) -> String {
    format!("Older note {n}")
}

/// The main window and what a notification's press does; nothing outside the windows
/// follows the engine.
fn parts() -> crate::shell::Parts {
    crate::shell::Parts {
        main_window: |w| nsh_core::prelude::IntoElement::into_element(crate::mailbox::window(w)),
        started: || {},
        engine_opened: || {},
        engine_opened_in_app: || {},
        notification_pressed: crate::system::notification_pressed,
    }
}

/// The app on the data directory `dir`, opening its engine as the app does its own, and
/// its main window: for mail data that can't be opened. The turn comes first, to be let
/// go of last.
pub fn open_app_on(dir: &std::path::Path) -> (Turn, Desktop, TestWindow) {
    let turn = Turn::take();
    let builder =
        MailClient::builder(Config::with_data_dir(dir)).secrets(Arc::new(MemorySecrets::default()));
    let mut desktop = Desktop::start_opening(builder, parts(), &turn);
    let main = desktop.window(crate::shell::APP_NAME);
    (turn, desktop, main)
}

/// A client on `dir` that syncs and sends in the background on its own runtime, as the
/// app's does, built by `build`.
fn open_client(
    dir: &std::path::Path,
    build: impl FnOnce(MailClientBuilder) -> MailClientBuilder,
) -> MailClient {
    let builder = MailClient::builder(Config::with_data_dir(dir))
        .secrets(Arc::new(MemorySecrets::default()))
        .sync_in_background(Some(SyncSchedule::default()))
        .send_in_background(true);
    build(builder).open().unwrap()
}

pub fn parse(raw: &[u8]) -> Message<'_> {
    MessageParser::new().parse(raw).expect("a message")
}

/// Waits for `done` to hold, for what a step started outside the window (on the
/// servers).
pub fn wait_until(what: &str, done: impl FnMut() -> bool) {
    assert!(poll_until(WAIT, done), "timed out: {what}");
}

/// Opens the message `subject` from the list, and waits for the reader to show it.
pub fn open_message(app: &mut Headless, subject: &str) {
    app.press(subject).unwrap();
    app.wait_for_within(&format!("id:reader >> text:{subject}"), WAIT)
        .unwrap();
}

/// A new message's composer, opened from the main window.
pub fn compose(desktop: &mut Desktop, main: &TestWindow) -> TestWindow {
    desktop.app.press(&main.at("Compose")).unwrap();
    let composer = desktop.window("New message");
    desktop
        .app
        .wait_for_within(&composer.at("label:To"), WAIT)
        .unwrap();
    composer
}

/// A reply to "Lunch on Friday", opened from the reader.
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

/// `composer` closed, and its draft `subject` opened again from Drafts.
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
    // The draft's pane slides in as the selection changes, not at once.
    app.wait_for_within(&main.at("label:Edit"), WAIT).unwrap();
    app.press(&main.at("Edit")).unwrap();
    let again = desktop.window(subject);
    desktop
        .app
        .wait_for_within(&again.at("label:Send"), WAIT)
        .unwrap();
    again
}
