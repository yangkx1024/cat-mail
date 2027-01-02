//! Tests Gmail mode against the fake IMAP server: All Mail, Trash, and Spam sync as one
//! unit while other mailboxes act as message labels (see `docs/architecture/labels.md`).

use std::sync::Arc;
use std::time::Duration;

use catmail_core::{
    AccountMode, DeleteMode, Event, Flags, FolderKind, ListQuery, MessageId, OpStatus, SearchQuery,
    SyncReport, SyncSchedule, UnifiedFolder, Verify,
};
use catmail_testkit::{FakeMailbox, ServerState, SmtpState};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;

use crate::common::{
    ALL_MAIL, Env, drain, env, env_added, env_built, eventually, folder_report, new_mail,
    synced_env,
};

const TRASH: &str = "[Gmail]/Trash";

/// "one" in INBOX and Work, "two" archived (in All Mail alone), "old" in Trash.
fn gmail() -> ServerState {
    let mut state = ServerState::gmail("alice", "pw");
    state.mailboxes.push(FakeMailbox::new("Work"));
    let all = state.all_mail();
    let one = all.append_simple("one");
    all.set_labels(one, &["\\Inbox", "Work"]);
    all.append_simple("two");
    state.mailbox_mut(TRASH).append_simple("old");
    state
}

impl Env {
    /// Sends a message and waits until it is through: sent, and saved to Sent if that
    /// is for us to do.
    async fn send(&self, subject: &str) {
        let content = crate::common::to_bob(subject, "");
        let draft = self
            .client
            .create_draft(self.account, None, content, Vec::new())
            .await
            .unwrap();
        self.client.send_draft(draft.id).await.unwrap();
        self.flush().await;
        assert!(
            self.client
                .list_outbox(Some(self.account))
                .await
                .unwrap()
                .is_empty()
        );
    }

    async fn has_body(&self, id: MessageId) -> bool {
        let message = self.client.get_message(id).await.unwrap();
        message.is_some_and(|m| m.body.is_some())
    }

    fn move_on_server(&self, from: &str, uid: u32, to: &str) -> u32 {
        self.fake.state().move_message(from, uid, to)
    }

    /// Makes `change` on the server, then starts a sync and waits until its first header
    /// FETCH arrives, which it holds until the gate returned gets permits.
    async fn held_sync(
        &self,
        change: impl FnOnce(&mut ServerState),
    ) -> (Arc<Semaphore>, JoinHandle<catmail_core::Result<SyncReport>>) {
        let (gate, fetched) = {
            let mut st = self.fake.state();
            change(&mut st);
            (st.hold_fetches(), st.header_fetches())
        };
        let sync = tokio::spawn({
            let (client, account) = (self.client.clone(), self.account);
            async move { client.sync_account(account).await }
        });
        self.fake
            .wait_until(|st| st.header_fetches() > fetched)
            .await;
        (gate, sync)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_is_the_servers_thread() {
    let mut state = gmail();
    // Gmail's own grouping, which the headers of these three say nothing about: "one" with
    // "old" in Trash, "two" apart.
    for (mailbox, uid, gm_msgid, gm_thrid) in [
        (ALL_MAIL, 1, 9001, 9001),
        (ALL_MAIL, 2, 9002, 9002),
        (TRASH, 1, 9003, 9001),
    ] {
        let message = state.mailbox_mut(mailbox).message_mut(uid);
        (message.gm_msgid, message.gm_thrid) = (gm_msgid, gm_thrid);
    }
    let env = synced_env(state).await;

    // "one" and "old" have the same date: in the order they were stored.
    let mut one = env.conversation("INBOX", "one").await;
    one.sort();
    assert_eq!(one, ["old", "one"]);
    let mut old = env.conversation(TRASH, "old").await;
    old.sort();
    assert_eq!(old, ["old", "one"]);
    assert_eq!(env.conversation(ALL_MAIL, "two").await, ["two"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn labels_are_kept_with_the_messages_of_three_locations() {
    let env = env(gmail()).await;
    env.client.sync_account(env.account).await.unwrap();

    // Only the locations are opened, and their messages come with their labels.
    assert_eq!(env.examined(0), [ALL_MAIL, "[Gmail]/Spam", TRASH]);
    let commands = env.commands_since(0);
    assert!(
        commands
            .iter()
            .any(|c| c.contains("FETCH") && c.contains("X-GM-LABELS")),
        "{commands:?}"
    );
    let account = env.client.get_account(env.account).await.unwrap().unwrap();
    assert_eq!(account.mode, Some(AccountMode::Gmail));
    for (name, kind) in [
        ("INBOX", FolderKind::Label),
        ("Work", FolderKind::Label),
        ("[Gmail]/Starred", FolderKind::Label),
        (ALL_MAIL, FolderKind::Location),
        (TRASH, FolderKind::Location),
    ] {
        assert_eq!(env.folder(name).await.kind, kind, "{name}");
    }
    assert_eq!(env.subjects("INBOX").await, ["one"]);
    assert_eq!(env.subjects("Work").await, ["one"]);
    assert_eq!(env.subjects(ALL_MAIL).await, ["two", "one"]);
    assert_eq!(env.subjects(TRASH).await, ["old"]);
    assert_eq!(env.folder("INBOX").await.total_count, 1);

    // A message is one row, however many labels it has.
    let found = env.client.search(SearchQuery::new("alice")).await.unwrap();
    assert_eq!(found.len(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_moved_to_trash_and_back_keeps_its_row() {
    let env = synced_env(gmail()).await;
    let one = env.id_of("INBOX", "one").await;
    env.client.download_message(one).await.unwrap();
    let (inbox, work) = (env.folder("INBOX").await.id, env.folder("Work").await.id);
    let mut events = env.client.subscribe();

    // Another client trashes it: Gmail takes \Inbox off and keeps Work.
    let uid = env.move_on_server(ALL_MAIL, 1, TRASH);
    env.client.sync_account(env.account).await.unwrap();
    assert_eq!(env.id_of(TRASH, "one").await, one);
    assert!(env.has_body(one).await);
    assert!(env.subjects("INBOX").await.is_empty());
    assert!(env.subjects("Work").await.is_empty(), "Trash isn't shown");
    assert_eq!(env.subjects(ALL_MAIL).await, ["two"]);
    assert_eq!(env.folder("INBOX").await.total_count, 0);
    let seen = drain(&mut events);
    for folder in [inbox, work] {
        let changed = Event::MessagesChanged {
            account: env.account,
            folder,
        };
        assert!(seen.contains(&changed), "{folder}: {seen:?}");
    }

    // And back, under yet another UID.
    env.move_on_server(TRASH, uid, ALL_MAIL);
    env.client.sync_account(env.account).await.unwrap();
    assert_eq!(env.id_of(ALL_MAIL, "one").await, one);
    assert!(env.has_body(one).await);
    assert_eq!(env.subjects("Work").await, ["one"]);
    assert_eq!(env.subjects(TRASH).await, ["old"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn new_mail_is_what_arrives_in_all_mail_with_the_inbox_label() {
    let env = synced_env(gmail()).await;
    let mut events = env.client.subscribe();
    let uid = env.move_on_server(ALL_MAIL, 1, TRASH);
    env.client.sync_account(env.account).await.unwrap();
    {
        let mut st = env.fake.state();
        let all = st.all_mail();
        let three = all.append_simple("three");
        all.set_labels(three, &["\\Inbox"]);
        let work = all.append_simple("work");
        all.set_labels(work, &["Work"]);
    }
    // Restored from Trash to INBOX: it arrives in All Mail, but isn't new.
    let back = env.move_on_server(TRASH, uid, ALL_MAIL);
    env.fake.state().all_mail().set_labels(back, &["\\Inbox"]);
    env.client.sync_account(env.account).await.unwrap();

    let three = env.id_of("INBOX", "three").await;
    assert_eq!(new_mail(drain(&mut events)), [vec![three]]);
    assert_eq!(env.subjects("INBOX").await, ["three", "one"]);
}

/// A message gone from All Mail isn't deleted before Trash and Spam are synced: the
/// connection lost in between, it is still there, to be found in Trash next time.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_missed_in_one_location_waits_for_the_others() {
    let env = synced_env(gmail()).await;
    let one = env.id_of("INBOX", "one").await;
    env.client.download_message(one).await.unwrap();
    env.move_on_server(ALL_MAIL, 1, TRASH);
    {
        let mut st = env.fake.state();
        // Trash's FETCH of the message's headers; All Mail has nothing new.
        st.faults.drop_on_fetch = Some(st.header_fetches() + 1);
    }
    assert!(env.client.sync_account(env.account).await.is_err());
    assert!(env.has_body(one).await);

    env.client.sync_account(env.account).await.unwrap();
    assert_eq!(env.id_of(TRASH, "one").await, one);
    assert!(env.has_body(one).await);
    assert_eq!(env.subjects(ALL_MAIL).await, ["two"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn labels_changed_alone_come_with_the_flags() {
    let env = synced_env(gmail()).await;
    let inbox = env.folder("INBOX").await.id;
    let mut events = env.client.subscribe();
    env.fake.state().all_mail().set_labels(2, &["\\Inbox"]);

    let start = env.fake.state().log.len();
    let report = env.client.sync_account(env.account).await.unwrap();
    assert_eq!(env.subjects("INBOX").await, ["two", "one"]);
    let all_mail = folder_report(&report, ALL_MAIL);
    assert_eq!((all_mail.added, all_mail.updated), (0, 1));
    let commands = env.commands_since(start);
    assert!(
        commands
            .iter()
            .any(|c| c.contains("X-GM-LABELS") && c.contains("CHANGEDSINCE")),
        "{commands:?}"
    );
    assert!(drain(&mut events).contains(&Event::MessagesChanged {
        account: env.account,
        folder: inbox,
    }));
}

/// All Mail hidden from IMAP in Gmail's settings: the labels are synced as folders, until
/// it is shown again. Each time every location starts over, and changes not yet made on
/// the server no longer apply.
#[tokio::test(flavor = "multi_thread")]
async fn hiding_all_mail_syncs_the_labels_as_folders() {
    let env = synced_env(gmail()).await;
    let old = env.id_of(TRASH, "old").await;
    env.client
        .set_flags(
            vec![old],
            catmail_core::Flags::SEEN,
            catmail_core::Flags::empty(),
        )
        .await
        .unwrap();
    let hidden = env.fake.state().take_mailbox(ALL_MAIL);

    env.client.sync_account(env.account).await.unwrap();
    let account = env.client.get_account(env.account).await.unwrap().unwrap();
    assert_eq!(account.mode, Some(AccountMode::Standard));
    // Still Gmail's server: only All Mail is hidden.
    assert!(account.gmail_server && account.all_mail_hidden());
    assert_eq!(env.folder("INBOX").await.kind, FolderKind::Location);
    assert_eq!(env.subjects("INBOX").await, ["one"]);
    assert_eq!(env.subjects(TRASH).await, ["old"]);
    let ops = env.client.list_pending(Some(env.account)).await.unwrap();
    let statuses: Vec<_> = ops.iter().map(|op| op.status).collect();
    assert_eq!(statuses, [OpStatus::Conflict]);
    let found = env.client.search(SearchQuery::new("one")).await.unwrap();
    assert_eq!(found.len(), 2, "INBOX and Work are folders now");

    env.fake.state().mailboxes.push(hidden);
    env.client.sync_account(env.account).await.unwrap();
    let account = env.client.get_account(env.account).await.unwrap().unwrap();
    assert_eq!(account.mode, Some(AccountMode::Gmail));
    assert!(!account.all_mail_hidden());
    assert_eq!(env.folder("INBOX").await.kind, FolderKind::Label);
    assert_eq!(env.subjects("INBOX").await, ["one"]);
    assert_eq!(env.subjects(ALL_MAIL).await, ["two", "one"]);
    let found = env.client.search(SearchQuery::new("one")).await.unwrap();
    assert_eq!(found.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn background_sync_idles_on_inbox_and_syncs_the_locations() {
    const HOUR: Duration = Duration::from_secs(3600);
    let schedule = SyncSchedule {
        full_sync: HOUR,
        poll: Duration::from_millis(50),
        idle: HOUR,
        retry: Duration::from_millis(50),
        ..Default::default()
    };
    let env = env_built(gmail(), SmtpState::new("alice", "pw"), |b| {
        b.sync_in_background(Some(schedule))
    })
    .await;
    let inbox = async || {
        let found = env.client.find_folder(env.account, "INBOX").await.unwrap();
        match found {
            Some(folder) => {
                let list = env
                    .client
                    .list_messages(folder.id, ListQuery::new(10))
                    .await;
                list.unwrap()
                    .into_iter()
                    .filter_map(|m| m.subject)
                    .collect()
            }
            None => Vec::new(),
        }
    };
    eventually("INBOX to show one", async || inbox().await == ["one"]).await;
    env.fake.wait_until(|st| st.received("IDLE") >= 1).await;
    let start = env.fake.state().log.len();

    {
        let mut st = env.fake.state();
        let all = st.all_mail();
        let three = all.append_simple("three");
        all.set_labels(three, &["\\Inbox"]);
    }
    eventually("INBOX to show three", async || {
        inbox().await == ["three", "one"]
    })
    .await;
    // Woken by IDLE on INBOX, it synced the locations, and opened INBOX to IDLE again.
    env.fake.wait_until(|st| st.received("IDLE") >= 2).await;
    let examined = env.examined(start);
    assert_eq!(examined, [ALL_MAIL, "[Gmail]/Spam", TRASH, "INBOX"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn opening_a_label_syncs_the_locations() {
    let env = synced_env(gmail()).await;
    let work = env.folder("Work").await;
    {
        let mut st = env.fake.state();
        let all = st.all_mail();
        let three = all.append_simple("three");
        all.set_labels(three, &["Work"]);
    }
    // Just synced with the account.
    let hour = Duration::from_secs(3600);
    assert_eq!(env.client.sync_folder(work.id, hour).await.unwrap(), None);

    let start = env.fake.state().log.len();
    let report = env
        .client
        .sync_folder(work.id, Duration::ZERO)
        .await
        .unwrap();
    let report = report.unwrap();
    assert_eq!((report.folder, report.added), (work.id, 1));
    assert_eq!(env.examined(start), [ALL_MAIL, "[Gmail]/Spam", TRASH]);
    assert_eq!(env.subjects("Work").await, ["three", "one"]);
    assert_eq!(env.client.sync_folder(work.id, hour).await.unwrap(), None);
}

/// Asked what arrived in a location, the server doesn't answer. That isn't "nothing": the
/// location isn't marked as looked at, and the message comes with the next sync.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_search_does_not_pass_for_no_new_mail() {
    let env = synced_env(gmail()).await;
    let work = env.folder("Work").await;
    {
        let mut st = env.fake.state();
        let all = st.all_mail();
        let three = all.append_simple("three");
        all.set_labels(three, &["Work"]);
        st.faults.omit = Some("* SEARCH".into());
    }
    let start = env.fake.state().log.len();
    let lost = env.client.sync_folder(work.id, Duration::ZERO).await;
    assert!(!env.searches(start).is_empty());
    assert!(lost.unwrap().unwrap().error.is_some());
    assert_eq!(env.subjects("Work").await, ["one"]);

    let report = env
        .client
        .sync_folder(work.id, Duration::ZERO)
        .await
        .unwrap();
    assert_eq!(report.unwrap().added, 1);
    assert_eq!(env.subjects("Work").await, ["three", "one"]);
}

/// Moved back to All Mail while the sync is past it and still on its way to Trash: Trash
/// misses it, and All Mail is looked at again before that counts as gone.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_moved_back_during_the_sync_keeps_its_row() {
    let env = synced_env(gmail()).await;
    let one = env.id_of("INBOX", "one").await;
    env.client.download_message(one).await.unwrap();
    let trashed = env.move_on_server(ALL_MAIL, 1, TRASH);
    env.client.sync_account(env.account).await.unwrap();
    assert_eq!(env.id_of(TRASH, "one").await, one);

    // Spam, between All Mail and Trash, has something to fetch: hold it there.
    let (gate, sync) = env
        .held_sync(|st| {
            st.mailbox_mut("[Gmail]/Spam").append_simple("spam");
        })
        .await;
    env.move_on_server(TRASH, trashed, ALL_MAIL);
    gate.add_permits(10);
    sync.await.unwrap().unwrap();

    assert_eq!(env.id_of(ALL_MAIL, "one").await, one);
    assert!(env.has_body(one).await);
    assert_eq!(env.subjects(TRASH).await, ["old"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn local_changes_tell_the_labels_showing_the_message() {
    let env = synced_env(gmail()).await;
    let one = env.id_of("INBOX", "one").await;
    let folder = async |name| env.folder(name).await.id;
    let (inbox, work, starred) = (
        folder("INBOX").await,
        folder("Work").await,
        folder("[Gmail]/Starred").await,
    );
    let mut events = env.client.subscribe();
    let mut all_told = || {
        let seen = drain(&mut events);
        for folder in [inbox, work, starred] {
            let changed = Event::MessagesChanged {
                account: env.account,
                folder,
            };
            assert!(seen.contains(&changed), "{folder}: {seen:?}");
        }
    };

    env.client
        .set_flags(vec![one], Flags::SEEN | Flags::FLAGGED, Flags::empty())
        .await
        .unwrap();
    all_told();
    env.client
        .delete_messages(vec![one], DeleteMode::ToTrash)
        .await
        .unwrap();
    all_told();
    assert!(env.subjects("INBOX").await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn storing_a_body_tells_the_labels_showing_the_message() {
    let env = synced_env(gmail()).await;
    let one = env.id_of("INBOX", "one").await;
    env.client
        .set_flags(vec![one], Flags::FLAGGED, Flags::empty())
        .await
        .unwrap();
    let mut showing = Vec::new();
    for name in [ALL_MAIL, "INBOX", "Work", "[Gmail]/Starred"] {
        let folder = env.folder(name).await.id;
        showing.push((name, folder));
    }
    let mut events = env.client.subscribe();
    let mut all_told = |what| {
        let seen = drain(&mut events);
        for (name, folder) in &showing {
            let changed = Event::MessagesChanged {
                account: env.account,
                folder: *folder,
            };
            assert!(seen.contains(&changed), "{what}, {name}: {seen:?}");
        }
    };

    env.client.download_message(one).await.unwrap();
    all_told("downloaded");
    // As an older content version left it.
    env.sql(&format!(
        "UPDATE message_bodies SET content_version = 0 WHERE message_id = {}",
        one.0
    ));
    env.client.download_message(one).await.unwrap();
    all_told("rebuilt");
}

/// Important hidden from IMAP when a version up to 0.1.6 fetched the messages: it dropped the
/// label. Shown again, it lists them.
#[tokio::test(flavor = "multi_thread")]
async fn a_system_label_shown_again_gets_its_messages() {
    let mut state = gmail();
    state.all_mail().set_labels(2, &["\\Important"]);
    let important = state.take_mailbox("[Gmail]/Important");
    let env = synced_env(state).await;
    env.sql("DELETE FROM folders WHERE role = 'important'");

    env.fake.state().mailboxes.push(important);
    env.client.sync_account(env.account).await.unwrap();
    assert_eq!(env.subjects("[Gmail]/Important").await, ["two"]);
}

/// Sent and Drafts hidden from IMAP before the account was added: their messages aren't taken
/// for archived ones, and no drafts are uploaded to a mailbox that can't be opened.
#[tokio::test(flavor = "multi_thread")]
async fn messages_of_hidden_sent_and_drafts_are_not_archived() {
    let mut state = gmail();
    let all = state.all_mail();
    for (subject, label) in [("sent", "\\Sent"), ("written", "\\Draft")] {
        let uid = all.append_simple(subject);
        all.set_labels(uid, &[label]);
    }
    let hidden = ["[Gmail]/Sent Mail", "[Gmail]/Drafts"].map(|name| state.take_mailbox(name));
    let env = synced_env(state).await;
    // An only account has no unread count of what is archived.
    env.add_fake_account(ServerState::new("bob", "pw"), "bob@example.com")
        .await;

    let archived = async || {
        let subjects = env.unified_subjects(UnifiedFolder::ARCHIVE).await;
        let accounts = env.client.overview().await.unwrap();
        (subjects, accounts[0].gathered_unread.archived)
    };
    assert_eq!(archived().await, (vec!["two".to_owned()], 1));

    env.new_draft(crate::common::to_bob("local", "")).await;
    env.replay().await;
    assert_eq!(env.fake.state().received("APPEND"), 0);
    let drafts = (vec!["local".to_owned()], vec!["written".to_owned()]);
    assert_eq!(env.drafts_listed().await, drafts);

    // Shown again, they are the mailboxes listed, and drafts can be uploaded.
    env.fake.state().mailboxes.extend(hidden);
    env.client.sync_account(env.account).await.unwrap();
    assert_eq!(env.subjects("[Gmail]/Sent Mail").await, ["sent"]);
    assert_eq!(archived().await, (vec!["two".to_owned()], 1));
    env.replay().await;
    assert_eq!(env.fake.state().received("APPEND"), 1);
    assert_eq!(env.drafts_listed().await, drafts);
}

/// A message moved while the sync looks again at the locations (from Spam to All Mail,
/// once All Mail was looked at): it vanished during that look, so it is looked for once
/// more rather than deleted.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_moved_while_the_locations_are_looked_at_again_keeps_its_row() {
    const SPAM: &str = "[Gmail]/Spam";
    let mut state = gmail();
    let spam_uid = state.mailbox_mut(SPAM).append_simple("keep me");
    let env = synced_env(state).await;
    let kept = env.id_of(SPAM, "keep me").await;
    env.client.download_message(kept).await.unwrap();

    let (gate, sync) = env
        .held_sync(|st| {
            st.mailbox_mut(SPAM).append_simple("first pass blocker");
        })
        .await;
    // Held in Spam's first pass: something vanishes from Trash, which has the sync look
    // again, and All Mail gets something new to hold that look at.
    let fetched = {
        let mut st = env.fake.state();
        st.mailbox_mut(TRASH).expunge(1);
        st.all_mail().append_simple("recheck blocker");
        st.header_fetches()
    };
    gate.add_permits(1);
    env.fake
        .wait_until(|st| st.header_fetches() > fetched)
        .await;
    env.move_on_server(SPAM, spam_uid, ALL_MAIL);
    gate.add_permits(10);
    sync.await.unwrap().unwrap();

    assert!(env.has_body(kept).await);
    assert_eq!(env.id_of(ALL_MAIL, "keep me").await, kept);
    assert!(
        env.subjects(TRASH).await.is_empty(),
        "gone for good is deleted"
    );
}

impl Env {
    /// The location on the server of the message with this subject, and its labels,
    /// sorted.
    fn on_server(&self, subject: &str) -> (String, Vec<String>) {
        let header = format!("Subject: {subject}\r\n");
        let st = self.fake.state();
        for mb in st.mailboxes.iter().filter(|mb| mb.is_location()) {
            for msg in &mb.messages {
                if msg
                    .raw
                    .windows(header.len())
                    .any(|w| w == header.as_bytes())
                {
                    let mut labels = msg.labels.clone();
                    labels.sort();
                    return (mb.name.clone(), labels);
                }
            }
        }
        panic!("no message {subject} on the server");
    }

    /// Changes made on the server since `start`, besides what reading sends.
    fn changes_since(&self, start: usize) -> Vec<String> {
        self.commands_since(start)
            .into_iter()
            .filter(|c| {
                ["UID STORE", "UID MOVE", "UID COPY", "UID EXPUNGE"]
                    .iter()
                    .any(|p| c.starts_with(p))
            })
            .collect()
    }
}

fn gmail_later() -> ServerState {
    let mut state = gmail();
    state.mailboxes.push(FakeMailbox::new("Later"));
    state
}

#[tokio::test(flavor = "multi_thread")]
async fn moving_between_labels_changes_labels_where_the_message_is() {
    let env = synced_env(gmail_later()).await;
    let one = env.id_of("INBOX", "one").await;
    let (inbox, later) = (env.folder("INBOX").await.id, env.folder("Later").await.id);

    env.client
        .move_messages(vec![one], Some(inbox), later)
        .await
        .unwrap();
    assert!(env.subjects("INBOX").await.is_empty());
    assert_eq!(env.subjects("Later").await, ["one"]);
    let start = env.fake.state().log.len();
    assert_eq!(env.replay().await.applied, 2);
    // In All Mail, where the message is; never `\Deleted` in a label's mailbox.
    assert_eq!(
        env.changes_since(start),
        [
            "UID STORE 1 -X-GM-LABELS (\\Inbox)",
            "UID STORE 1 +X-GM-LABELS (Later)"
        ]
    );
    assert!(
        env.commands_since(start)
            .iter()
            .any(|c| c.starts_with("SELECT") && c.contains(ALL_MAIL)),
    );
    assert_eq!(
        env.on_server("one"),
        (ALL_MAIL.into(), vec!["Later".into(), "Work".into()])
    );

    // The sync finds it as it is.
    env.client.sync_account(env.account).await.unwrap();
    assert_eq!(env.id_of("Later", "one").await, one);
    assert!(env.subjects("INBOX").await.is_empty());
    assert_eq!(env.subjects("Work").await, ["one"]);

    // Labels added and taken off directly; Starred is \Flagged.
    let work = env.folder("Work").await.id;
    env.client
        .label_messages(vec![one], vec![inbox], vec![work])
        .await
        .unwrap();
    env.replay().await;
    assert_eq!(
        env.on_server("one"),
        (ALL_MAIL.into(), vec!["Later".into(), "\\Inbox".into()])
    );
    let starred = env.folder("[Gmail]/Starred").await.id;
    let refused = env
        .client
        .label_messages(vec![one], vec![starred], vec![])
        .await;
    assert!(
        matches!(refused, Err(catmail_core::Error::InvalidInput(_))),
        "{refused:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn archiving_takes_the_message_out_of_inbox() {
    let env = synced_env(gmail()).await;
    let one = env.id_of("INBOX", "one").await;
    env.client.archive_messages(vec![one]).await.unwrap();
    assert!(env.subjects("INBOX").await.is_empty());
    assert_eq!(env.subjects(ALL_MAIL).await, ["two", "one"]);
    let start = env.fake.state().log.len();
    env.replay().await;
    assert_eq!(
        env.changes_since(start),
        ["UID STORE 1 -X-GM-LABELS (\\Inbox)"]
    );
    assert_eq!(env.on_server("one"), (ALL_MAIL.into(), vec!["Work".into()]));
}

/// Gmail's INBOX label and a standard account's INBOX folder, as one list.
#[tokio::test(flavor = "multi_thread")]
async fn every_accounts_inbox_is_listed_together() {
    let env = synced_env(gmail()).await;
    let mut state = ServerState::new("bob", "pw");
    state.inbox().append_simple("three");
    state.inbox().append_simple("four");
    let mut archive = FakeMailbox::new("Archive");
    archive.append_simple("elsewhere");
    state.mailboxes.push(archive);
    let (_other, _) = env.add_fake_account(state, "bob@example.com").await;

    let subjects = |page: &[catmail_core::MessageSummary]| -> Vec<_> {
        page.iter().filter_map(|m| m.subject.clone()).collect()
    };
    // Newest first; "three" and "one" have the same date, and "three" was stored later.
    let all = env
        .client
        .list_inboxes(None, ListQuery::new(10))
        .await
        .unwrap();
    assert_eq!(subjects(&all), ["four", "three", "one"]);
    let next = env
        .client
        .list_inboxes(
            None,
            ListQuery {
                after: Some(all[0].cursor()),
                ..ListQuery::new(1)
            },
        )
        .await;
    assert_eq!(subjects(&next.unwrap()), ["three"]);

    // Archived on Gmail, it leaves.
    let one = env.id_of("INBOX", "one").await;
    env.client.archive_messages(vec![one]).await.unwrap();
    let all = env
        .client
        .list_inboxes(None, ListQuery::new(10))
        .await
        .unwrap();
    assert_eq!(subjects(&all), ["four", "three"]);
}

/// Archive gathers what Gmail has archived with other accounts' Archive folders, and Flagged
/// the flagged messages of every folder.
#[tokio::test(flavor = "multi_thread")]
async fn archived_and_flagged_messages_of_every_account_are_listed_together() {
    let mut state = gmail();
    let sent = state.all_mail().append_simple("sent");
    state.all_mail().set_labels(sent, &["\\Sent"]);
    let env = synced_env(state).await;
    let unread = async || {
        let accounts = env.client.overview().await.unwrap();
        let unread = accounts.iter().map(|a| a.gathered_unread);
        unread.map(|u| (u.archived, u.flagged)).collect::<Vec<_>>()
    };
    // An only account has no unified folders to count for.
    assert_eq!(unread().await, [(0, 0)]);
    let mut state = ServerState::new("bob", "pw");
    state.inbox().append_simple("three");
    let mut archive = FakeMailbox::new("Archive").with_attribute("\\Archive");
    archive.append_simple("four");
    state.mailboxes.push(archive);
    let (_other, _) = env.add_fake_account(state, "bob@example.com").await;

    let (archive, flagged) = (UnifiedFolder::ARCHIVE, UnifiedFolder::FLAGGED);
    assert_eq!(env.unified_subjects(archive.clone()).await, ["four", "two"]);
    assert!(env.unified_subjects(flagged.clone()).await.is_empty());
    assert_eq!(unread().await, [(1, 0), (0, 0)]);

    let all_mail = env.folder(ALL_MAIL).await;
    let mut events = env.client.subscribe();
    let one = env.id_of("INBOX", "one").await;
    env.client.archive_messages(vec![one]).await.unwrap();
    let changed = drain(&mut events);
    assert!(
        changed
            .iter()
            .any(|e| matches!(e, Event::MessagesChanged { folder, .. } if *folder == all_mail.id))
    );
    assert_eq!(env.unified_subjects(archive).await, ["four", "one", "two"]);

    let inboxes = env.client.list_inboxes(None, ListQuery::new(10)).await;
    let three = inboxes.unwrap()[0].id;
    env.client
        .set_flags(vec![one, three], Flags::FLAGGED, Flags::empty())
        .await
        .unwrap();
    assert_eq!(env.unified_subjects(flagged).await, ["one", "three"]);
    assert_eq!(unread().await, [(2, 1), (0, 1)]);
}

/// To Trash and back to INBOX, the message keeps its row (and body), as it does when
/// moved on the server.
#[tokio::test(flavor = "multi_thread")]
async fn deleted_and_moved_back_to_inbox_it_keeps_its_row() {
    let env = synced_env(gmail()).await;
    let one = env.id_of("INBOX", "one").await;
    env.client.download_message(one).await.unwrap();
    env.client
        .delete_messages(vec![one], DeleteMode::ToTrash)
        .await
        .unwrap();
    assert!(env.subjects("INBOX").await.is_empty());
    let start = env.fake.state().log.len();
    env.replay().await;
    // INBOX is taken off as Gmail does, once there (to no effect: the change is known
    // before the server makes it).
    let changes = env.changes_since(start);
    assert_eq!(changes[0], "UID MOVE 1 \"[Gmail]/Trash\"");
    assert!(
        changes[1].ends_with("-X-GM-LABELS (\\Inbox)"),
        "{changes:?}"
    );
    assert_eq!(changes.len(), 2);
    assert_eq!(env.on_server("one"), (TRASH.into(), vec!["Work".into()]));

    // Out of Trash: into All Mail, where INBOX is a label, then the label.
    let (trash, inbox) = (env.folder(TRASH).await.id, env.folder("INBOX").await.id);
    env.client
        .move_messages(vec![one], Some(trash), inbox)
        .await
        .unwrap();
    assert_eq!(env.subjects("INBOX").await, ["one"]);
    assert_eq!(env.subjects("Work").await, ["one"]);
    let start = env.fake.state().log.len();
    let report = env.replay().await;
    assert_eq!((report.applied, report.pending), (2, 0));
    let changes = env.changes_since(start);
    assert!(changes[0].starts_with("UID MOVE "), "{changes:?}");
    assert!(
        changes[0].ends_with(&format!("\"{ALL_MAIL}\"")),
        "{changes:?}"
    );
    assert!(
        changes[1].ends_with("+X-GM-LABELS (\\Inbox)"),
        "{changes:?}"
    );
    assert_eq!(
        env.on_server("one"),
        (ALL_MAIL.into(), vec!["Work".into(), "\\Inbox".into()])
    );

    env.client.sync_account(env.account).await.unwrap();
    assert_eq!(env.id_of("INBOX", "one").await, one);
    assert!(env.has_body(one).await);
    assert_eq!(env.subjects(TRASH).await, ["old"]);
}

/// Adding INBOX to a message in Trash acts as a move to INBOX, because Gmail treats
/// `+\\Inbox` in Trash as moving the message out of Trash.
#[tokio::test(flavor = "multi_thread")]
async fn inbox_added_in_trash_moves_the_message_out() {
    let env = synced_env(gmail()).await;
    let old = env.id_of(TRASH, "old").await;
    let (inbox, work) = (env.folder("INBOX").await.id, env.folder("Work").await.id);
    env.client
        .label_messages(vec![old], vec![inbox, work], Vec::new())
        .await
        .unwrap();
    assert!(env.subjects(TRASH).await.is_empty());
    assert_eq!(env.subjects("INBOX").await, ["old", "one"]);
    let start = env.fake.state().log.len();
    let report = env.replay().await;
    assert_eq!((report.applied, report.pending), (3, 0));
    let changes = env.changes_since(start);
    assert_eq!(changes.len(), 3, "{changes:?}");
    assert!(
        changes[0].starts_with("UID MOVE ") && changes[0].ends_with(&format!("\"{ALL_MAIL}\"")),
        "{changes:?}"
    );
    assert!(
        changes[1..].iter().all(|c| c.contains("+X-GM-LABELS")),
        "{changes:?}"
    );
    assert_eq!(
        env.on_server("old"),
        (ALL_MAIL.into(), vec!["Work".into(), "\\Inbox".into()])
    );
    env.client.sync_account(env.account).await.unwrap();
    assert_eq!(env.id_of("INBOX", "old").await, old);
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_label_changes_are_undone() {
    let env = synced_env(gmail_later()).await;
    let one = env.id_of("INBOX", "one").await;
    let (inbox, later) = (env.folder("INBOX").await.id, env.folder("Later").await.id);
    env.client
        .move_messages(vec![one], Some(inbox), later)
        .await
        .unwrap();
    env.fake.state().faults.refuse_changes = Some("[CANNOT] Not now".into());
    let mut events = env.client.subscribe();
    let report = env.replay().await;
    assert_eq!((report.applied, report.failed), (0, 2));
    assert_eq!(env.subjects("INBOX").await, ["one"]);
    assert!(env.subjects("Later").await.is_empty());
    assert!(drain(&mut events).contains(&Event::ChangesRefused {
        account: env.account
    }));
    let ops = env.client.list_pending(Some(env.account)).await.unwrap();
    assert!(
        ops.iter().all(|op| op.status == OpStatus::Failed),
        "{ops:?}"
    );
}

/// Consecutive edits to one label fold into one op; if the location cannot be selected,
/// both stay queued and replay stops instead of retrying the superseded op.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_location_ends_the_replay_of_folded_changes() {
    let env = synced_env(gmail_later()).await;
    let one = env.id_of("INBOX", "one").await;
    let (inbox, later) = (env.folder("INBOX").await.id, env.folder("Later").await.id);
    let moved = env.client.move_messages(vec![one], Some(inbox), later);
    moved.await.unwrap();
    let back = env.client.move_messages(vec![one], Some(later), inbox);
    back.await.unwrap();
    // Renamed on the server since the folders were listed.
    env.fake.state().mailbox_mut(ALL_MAIL).name = "[Gmail]/Renamed".into();

    let replay = env.client.replay_pending(env.account);
    let report = tokio::time::timeout(Duration::from_secs(20), replay)
        .await
        .expect("the replay ends")
        .unwrap();
    assert_eq!(report.applied, 0);
    let ops = env.client.list_pending(Some(env.account)).await.unwrap();
    assert!(!ops.is_empty(), "still queued");
}

/// Drafts is a Gmail label with no local `UIDVALIDITY`; deleting a replaced draft copy
/// still uses the generation returned by `APPENDUID`.
#[tokio::test(flavor = "multi_thread")]
async fn replaced_draft_copies_are_deleted() {
    let env = synced_env(gmail()).await;
    let content = |subject: &str| catmail_core::DraftContent {
        subject: subject.into(),
        ..Default::default()
    };
    let draft = env.new_draft(content("draft one")).await;
    env.replay().await;
    assert_eq!(env.on_server("draft one").1, ["\\Draft"]);

    env.edit(draft, content("draft two")).await.unwrap();
    let report = env.replay().await;
    assert_eq!((report.drafts_uploaded, report.pending), (1, 0));
    let drafts = env
        .fake
        .state()
        .mailbox_mut("[Gmail]/Drafts")
        .messages
        .len();
    assert_eq!(drafts, 1, "the old copy is gone");
    assert_eq!(env.on_server("draft two").1, ["\\Draft"]);
    let ops = env.client.list_pending(Some(env.account)).await.unwrap();
    assert!(ops.is_empty(), "{ops:?}");

    // Its deletion left pending, then Drafts rebuilt: the copy can't be told, and the op
    // is a conflict rather than pending for ever.
    env.edit(draft, content("draft three")).await.unwrap();
    {
        // On a new connection, which isn't tried again.
        let mut state = env.fake.state();
        state.drop_open_connections();
        state.faults.drop_before_change = true;
    }
    assert!(env.replay().await.error.is_some());
    env.fake.state().mailbox_mut("[Gmail]/Drafts").uidvalidity += 1;
    let report = env.replay().await;
    assert_eq!(report.pending, 0);
    let ops = env.client.list_pending(Some(env.account)).await.unwrap();
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].status, OpStatus::Conflict);
}

/// A draft written elsewhere is stored in All Mail with the Drafts label. Editing it
/// changes nothing on the server until the draft changes; then the new copy is uploaded
/// and the original is deleted in the Drafts label, where it is found by its X-GM-MSGID.
#[tokio::test(flavor = "multi_thread")]
async fn a_gmail_server_draft_can_be_imported_and_replaced() {
    let mut state = gmail();
    let all = state.all_mail();
    // No Message-ID: the message is told by its row.
    let phone = all.append(
        b"From: Alice <alice@example.com>\r\n\
          To: bob@example.com\r\n\
          Subject: From phone\r\n\
          \r\n\
          Written on phone\r\n",
        &[],
    );
    all.set_labels(phone, &["\\Draft"]);
    let env = synced_env(state).await;
    let message = env.server_draft().await;

    let start = env.fake.state().log.len();
    let draft = env.client.import_server_draft(message).await.unwrap().draft;
    assert_eq!(draft.content.subject, "From phone");
    assert_eq!(draft.content.to[0].email, "bob@example.com");
    assert_eq!(
        env.drafts_listed().await,
        (vec!["From phone".into()], vec![]),
        "the local draft is listed in the message's place"
    );
    // Nothing is looked up in the Drafts label to edit it, and nothing uploaded.
    let report = env.replay().await;
    assert_eq!((report.drafts_uploaded, report.drafts_failed), (0, 0));
    let examined = env.examined(start);
    assert!(
        !examined.iter().any(|name| name.contains("Drafts")),
        "{examined:?}"
    );
    assert_eq!(env.on_server("From phone").1, ["\\Draft"]);

    env.retitle(draft.id, "Edited from catmail").await;
    let report = env.replay().await;
    assert_eq!((report.drafts_uploaded, report.drafts_failed), (1, 0));
    assert_eq!(
        env.drafts_listed().await,
        (vec!["Edited from catmail".into()], vec![]),
        "the original isn't listed while it waits for the sync to find it gone"
    );
    env.client.sync_account(env.account).await.unwrap();

    let subjects = env.subjects(ALL_MAIL).await;
    assert!(
        !subjects.contains(&"From phone".to_owned()),
        "{subjects:?} should have replaced the server draft"
    );
    assert!(subjects.contains(&"Edited from catmail".to_owned()));
    assert_eq!(env.on_server("Edited from catmail").1, ["\\Draft"]);
    assert_eq!(
        env.drafts_listed().await,
        (vec!["Edited from catmail".into()], vec![])
    );
}

/// Drafts is a label: the copies are stored in All Mail, not at the UIDs the drafts record.
#[tokio::test(flavor = "multi_thread")]
async fn copies_of_local_drafts_are_not_listed_as_other_clients() {
    let mut state = gmail();
    let all = state.all_mail();
    let phone = all.append_simple("From phone");
    all.set_labels(phone, &["\\Draft"]);
    let env = synced_env(state).await;
    let elsewhere = || vec!["From phone".to_owned()];
    assert_eq!(env.drafts_listed().await, (vec![], elsewhere()));

    let content = |subject: &str| crate::common::to_bob(subject, "text");
    let draft = env.new_draft(content("draft one")).await;
    env.replay().await;
    env.client.sync_account(env.account).await.unwrap();
    assert_eq!(env.messages("[Gmail]/Drafts").await.len(), 2);
    assert_eq!(
        env.drafts_listed().await,
        (vec!["draft one".into()], elsewhere())
    );

    // Replaced, the old copy stays in All Mail until a sync finds it gone.
    env.edit(draft, content("draft two")).await.unwrap();
    env.replay().await;
    assert!(
        env.subjects(ALL_MAIL)
            .await
            .contains(&"draft one".to_owned())
    );
    assert_eq!(
        env.drafts_listed().await,
        (vec!["draft two".into()], elsewhere())
    );
    env.client.sync_account(env.account).await.unwrap();
    assert!(
        !env.subjects(ALL_MAIL)
            .await
            .contains(&"draft one".to_owned())
    );
    assert_eq!(
        env.drafts_listed().await,
        (vec!["draft two".into()], elsewhere())
    );

    // Neither does a deleted one come back, before its copy is deleted or after.
    env.client.delete_draft(draft).await.unwrap();
    assert_eq!(env.drafts_listed().await, (vec![], elsewhere()));
    env.replay().await;
    assert!(
        env.subjects(ALL_MAIL)
            .await
            .contains(&"draft two".to_owned())
    );
    assert_eq!(env.drafts_listed().await, (vec![], elsewhere()));
}

/// Drafts listed under another name, as when the Gmail language changes, with the same
/// UIDVALIDITY but other UIDs: the replaced copy of a local draft is found by its Message-ID,
/// and the draft now at its old UID is left alone.
#[tokio::test(flavor = "multi_thread")]
async fn draft_copies_are_found_again_when_drafts_has_another_name() {
    let mut state = gmail();
    let all = state.all_mail();
    let first = all.append_simple("first");
    all.set_labels(first, &["\\Draft"]);
    let env = synced_env(state).await;
    let content = |text: &str| crate::common::to_bob("mine", text);
    let draft = env.new_draft(content("one")).await;
    env.replay().await;
    let uids = |name: &str| -> Vec<u32> {
        let mut state = env.fake.state();
        let drafts = state.mailbox_mut(name);
        drafts.messages.iter().map(|m| m.uid).collect()
    };
    {
        let mut state = env.fake.state();
        let all = state.all_mail();
        let later = all.append_simple("later");
        all.set_labels(later, &["\\Draft"]);
    }
    env.client.sync_account(env.account).await.unwrap();
    assert_eq!(uids("[Gmail]/Drafts"), [1, 2, 3], "first, mine, later");

    const RENAMED: &str = "[Gmail]/Entwurf";
    {
        let mut state = env.fake.state();
        let old = state.take_mailbox("[Gmail]/Drafts");
        state.all_mail().expunge(first);
        let mut renamed = FakeMailbox::new(RENAMED).with_attribute("\\Drafts");
        renamed.uidvalidity = old.uidvalidity;
        state.mailboxes.push(renamed);
    }
    env.client.sync_account(env.account).await.unwrap();
    assert_eq!(uids(RENAMED), [1, 2], "mine, later");

    env.edit(draft, content("two")).await.unwrap();
    env.replay().await;
    env.client.sync_account(env.account).await.unwrap();
    assert_eq!(uids(RENAMED), [2, 3], "later, and mine uploaded again");
    let drafts = (vec!["mine".to_owned()], vec!["later".to_owned()]);
    assert_eq!(env.drafts_listed().await, drafts);
}

/// Gmail saves what goes out through its SMTP server to Sent itself.
#[tokio::test(flavor = "multi_thread")]
async fn sent_mail_is_not_saved_to_sent_again() {
    let env = synced_env(gmail()).await;
    env.send("hi").await;
    assert_eq!(env.smtp.state().received.len(), 1);
    assert_eq!(env.fake.state().received("APPEND"), 0);
}

/// Added without logging in, the account isn't known to be Gmail's until connected to,
/// to save the copy: then it is.
#[tokio::test(flavor = "multi_thread")]
async fn sent_mail_is_not_saved_again_before_the_first_sync() {
    let env = env(gmail()).await;
    let account = env.client.get_account(env.account).await.unwrap().unwrap();
    assert!(!account.gmail_server);
    let mut events = env.client.subscribe();
    env.send("hi").await;
    assert_eq!(env.smtp.state().received.len(), 1);
    assert_eq!(env.fake.state().received("APPEND"), 0);
    let account = env.client.get_account(env.account).await.unwrap().unwrap();
    assert!(account.gmail_server);
    assert_eq!(account.mode, None);
    assert!(drain(&mut events).contains(&Event::AccountChanged {
        account: env.account
    }));
}

/// Logging in to check the account finds the server Gmail's: it is known from the start
/// that it saves sent mail itself, and All Mail isn't taken to be hidden before a sync
/// has listed the mailboxes.
#[tokio::test(flavor = "multi_thread")]
async fn an_account_added_once_logged_in_is_known_to_be_gmails() {
    let env = env_added(gmail(), SmtpState::new("alice", "pw"), Verify::Login, |b| b).await;
    let account = env.client.get_account(env.account).await.unwrap().unwrap();
    assert!(account.gmail_server);
    assert_eq!(account.mode, None);
    assert!(!account.all_mail_hidden());
    assert!(env.own_identity().await.server_saves_sent(&account));

    env.send("hi").await;
    assert_eq!(env.fake.state().received("APPEND"), 0);

    // Once synced, the mode is known too.
    let mut events = env.client.subscribe();
    env.client.sync_account(env.account).await.unwrap();
    let account = env.client.get_account(env.account).await.unwrap().unwrap();
    assert_eq!(account.mode, Some(AccountMode::Gmail));
    assert!(drain(&mut events).contains(&Event::AccountChanged {
        account: env.account
    }));
}

/// The guess is wrong: the user says the server doesn't save it, and a copy is saved.
#[tokio::test(flavor = "multi_thread")]
async fn sent_mail_is_saved_once_the_user_says_gmail_does_not() {
    let env = synced_env(gmail()).await;
    let own = env.own_identity().await;
    env.client
        .set_identity_saves_sent(own.id, Some(false))
        .await
        .unwrap();
    env.send("hi").await;
    assert_eq!(env.fake.state().received("APPEND"), 1);
    // Not guessed again by a sync.
    env.client.sync_account(env.account).await.unwrap();
    let own = env.own_identity().await;
    assert_eq!(own.saves_sent, Some(false));
}

/// Emptying Trash deletes in Trash, the messages' location: nowhere else, and no label
/// is touched.
#[tokio::test(flavor = "multi_thread")]
async fn emptying_trash_deletes_what_is_in_it_for_good() {
    let env = synced_env(gmail()).await;
    let trash = env.folder(TRASH).await;
    let start = env.fake.state().log.len();
    env.client.empty_folders(vec![trash.id]).await.unwrap();
    assert!(env.subjects(TRASH).await.is_empty());
    let report = env.replay().await;
    assert_eq!(report.pending, 0);
    let commands = env.commands_since(start);
    let selected: Vec<_> = (commands.iter())
        .filter(|c| c.starts_with("SELECT"))
        .collect();
    assert_eq!(selected, ["SELECT \"[Gmail]/Trash\" (CONDSTORE)"]);
    assert_eq!(
        env.changes_since(start),
        ["UID STORE 1 +FLAGS.SILENT (\\Deleted)", "UID EXPUNGE 1"]
    );

    env.client.sync_account(env.account).await.unwrap();
    assert!(env.subjects(TRASH).await.is_empty());
    assert_eq!(env.subjects(ALL_MAIL).await, ["two", "one"]);
    assert_eq!(env.subjects("INBOX").await, ["one"]);
}

/// Gmail answers `\\Deleted` and an expunge in All Mail with `OK` and deletes nothing: a
/// message there is moved to Trash, and deleted in it.
#[tokio::test(flavor = "multi_thread")]
async fn deleting_for_good_outside_trash_goes_through_trash() {
    let env = synced_env(gmail()).await;
    let one = env.id_of("INBOX", "one").await;
    let start = env.fake.state().log.len();
    env.client
        .delete_messages(vec![one], DeleteMode::Permanent)
        .await
        .unwrap();
    assert!(env.subjects("INBOX").await.is_empty());
    let report = env.replay().await;
    assert_eq!(report.pending, 0);
    assert_eq!(
        env.changes_since(start),
        [
            "UID MOVE 1 \"[Gmail]/Trash\"",
            "UID STORE 2 +FLAGS.SILENT (\\Deleted)",
            "UID EXPUNGE 2"
        ]
    );

    // The server has it nowhere: a sync brings nothing back.
    env.client.sync_account(env.account).await.unwrap();
    assert!(env.subjects("INBOX").await.is_empty());
    assert_eq!(env.subjects(ALL_MAIL).await, ["two"]);
    assert_eq!(env.subjects(TRASH).await, ["old"]);
}

/// Deleted, and deleted again in Trash before the move there was made: the server still
/// has the message in All Mail, so the move is made first.
#[tokio::test(flavor = "multi_thread")]
async fn deleted_for_good_in_trash_before_it_got_there_it_is_moved_first() {
    let env = synced_env(gmail()).await;
    let one = env.id_of("INBOX", "one").await;
    let start = env.fake.state().log.len();
    for _ in 0..2 {
        env.client
            .delete_messages(vec![one], DeleteMode::ToTrash)
            .await
            .unwrap();
    }
    assert_eq!(env.subjects(TRASH).await, ["old"]);
    let report = env.replay().await;
    assert_eq!(report.pending, 0);
    assert_eq!(
        env.changes_since(start),
        [
            "UID MOVE 1 \"[Gmail]/Trash\"",
            "UID STORE 2 +FLAGS.SILENT (\\Deleted)",
            "UID EXPUNGE 2"
        ]
    );

    env.client.sync_account(env.account).await.unwrap();
    assert!(env.subjects("INBOX").await.is_empty());
    assert_eq!(env.subjects(ALL_MAIL).await, ["two"]);
    assert_eq!(env.subjects(TRASH).await, ["old"]);
}

/// Out of Trash into INBOX, then deleted for good before that was made: it is deleted in
/// Trash, without `\\Inbox` added there first, which on Gmail takes it out of Trash.
#[tokio::test(flavor = "multi_thread")]
async fn a_restore_out_of_trash_deleted_for_good_in_time_is_deleted_there() {
    let env = synced_env(gmail()).await;
    let old = env.id_of(TRASH, "old").await;
    let (trash, inbox) = (env.folder(TRASH).await.id, env.folder("INBOX").await.id);
    env.client
        .move_messages(vec![old], Some(trash), inbox)
        .await
        .unwrap();
    env.client
        .delete_messages(vec![old], DeleteMode::Permanent)
        .await
        .unwrap();
    let start = env.fake.state().log.len();
    let report = env.replay().await;
    assert_eq!(report.pending, 0);
    let changes = env.changes_since(start);
    assert!(
        changes.iter().all(|c| !c.contains("X-GM-LABELS")),
        "{changes:?}"
    );
    assert!(
        changes.iter().any(|c| c.starts_with("UID EXPUNGE")),
        "{changes:?}"
    );
    assert!(env.subjects(TRASH).await.is_empty());
    assert_eq!(env.subjects("INBOX").await, ["one"]);
}

/// Out of Trash into INBOX, then deleted again before that was made: nothing is moved, and
/// `\\Inbox` is never added to the message in Trash.
#[tokio::test(flavor = "multi_thread")]
async fn a_restore_out_of_trash_cancelled_in_time_adds_no_inbox_there() {
    let env = synced_env(gmail()).await;
    let old = env.id_of(TRASH, "old").await;
    let (trash, inbox) = (env.folder(TRASH).await.id, env.folder("INBOX").await.id);
    env.client
        .move_messages(vec![old], Some(trash), inbox)
        .await
        .unwrap();
    env.client
        .delete_messages(vec![old], DeleteMode::ToTrash)
        .await
        .unwrap();
    assert_eq!(env.subjects(TRASH).await, ["old"]);
    let start = env.fake.state().log.len();
    let report = env.replay().await;
    assert_eq!(report.pending, 0);
    let changes = env.changes_since(start);
    assert!(
        changes
            .iter()
            .all(|c| !c.contains("+X-GM-LABELS") && !c.contains("MOVE")),
        "{changes:?}"
    );
    assert_eq!(env.on_server("old"), (TRASH.into(), vec![]));
    assert_eq!(env.subjects("INBOX").await, ["one"]);
}
