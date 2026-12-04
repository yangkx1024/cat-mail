//! Sync engine against the fake IMAP server, including injected faults.

use std::time::Duration;

use catmail_core::{
    EngineTuning, Error, ErrorKind, Event, Flags, FolderRole, ListQuery, RuleActions, RuleCriteria,
    RuleSpec, RuleState, SyncReport, Verify,
};
use catmail_testkit::{FakeMailbox, Previews, ServerState, SmtpState};

mod common;

use common::{
    ALL_MAIL, Env, GMAIL_OVER_LIMIT, NETEASE_OVER_LIMIT, drain, env, env_added, env_built,
    folder_report, new_mail, status_changes,
};

fn state_with(inbox_subjects: &[&str]) -> ServerState {
    let mut state = ServerState::new("alice", "pw");
    for subject in inbox_subjects {
        state.inbox().append_simple(subject);
    }
    state
}

impl Env {
    async fn sync(&self) -> SyncReport {
        self.client.sync_account(self.account).await.unwrap()
    }
}

/// The fake's messages share one Date, so they sort by UID, later first.
fn newest_first(subjects: &[&str]) -> Vec<String> {
    subjects.iter().rev().map(|s| s.to_string()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn initial_sync_fetches_folders_and_headers() {
    let mut state = state_with(&["one", "two", "three"]);
    state.inbox().set_flags(1, &["\\Seen"]);
    state.mailboxes.push(FakeMailbox::new("Sent Items"));
    state
        .mailboxes
        .push(FakeMailbox::new("&V4NXPpCuTvY-").with_attribute("\\Junk"));
    state
        .mailboxes
        .push(FakeMailbox::new("Parent").with_attribute("\\Noselect"));
    let env = env(state).await;
    let mut events = env.client.subscribe();

    let report = env.sync().await;
    assert_eq!(folder_report(&report, "INBOX").added, 3);
    assert_eq!(
        report.folders.len(),
        3,
        "the \\Noselect folder is not synced"
    );
    assert!(
        report
            .folders
            .iter()
            .all(|f| f.error.is_none() && !f.uidvalidity_changed)
    );

    let folders = env.client.list_folders(env.account).await.unwrap();
    let summary: Vec<_> = folders
        .iter()
        .map(|f| {
            (
                f.name.as_str(),
                f.role,
                f.selectable,
                f.unread_count,
                f.total_count,
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("INBOX", Some(FolderRole::Inbox), true, 2, 3),
            ("Parent", None, false, 0, 0),
            ("Sent Items", Some(FolderRole::Sent), true, 0, 0),
            ("垃圾邮件", Some(FolderRole::Junk), true, 0, 0),
        ]
    );
    assert!(folders[0].last_synced_at.is_some());
    assert_eq!(
        env.subjects("INBOX").await,
        newest_first(&["one", "two", "three"])
    );
    assert_eq!(env.messages("inbox").await[2].1, Flags::SEEN);

    let inbox = env.folder("INBOX").await.id;
    let seen = drain(&mut events);
    assert!(seen.contains(&Event::FoldersChanged {
        account: env.account
    }));
    assert!(seen.contains(&Event::MessagesChanged {
        account: env.account,
        folder: inbox
    }));
}

/// NetEase (163, 126, yeah.net) opens no mailbox for a client that hasn't sent ID.
#[tokio::test(flavor = "multi_thread")]
async fn syncs_servers_that_want_the_client_to_introduce_itself() {
    let mut state = state_with(&["one", "two"]);
    state.faults.require_id = true;
    let env = env(state).await;

    let report = env.sync().await;
    assert!(folder_report(&report, "INBOX").error.is_none());
    assert_eq!(env.subjects("INBOX").await, newest_first(&["one", "two"]));
    // A change goes out under SELECT, on whichever connection carries it.
    let one = env.id_of("INBOX", "one").await;
    env.client
        .set_flags(vec![one], Flags::SEEN, Flags::empty())
        .await
        .unwrap();
    assert_eq!(env.replay().await.applied, 1);
    let mut state = env.fake.state();
    assert_eq!(state.inbox().messages[0].flags, ["\\Seen"]);
    assert_eq!(state.received("ID "), state.connections);
}

#[tokio::test(flavor = "multi_thread")]
async fn incremental_sync_applies_new_changed_and_vanished() {
    let env = env(state_with(&["one", "two", "three"])).await;
    env.sync().await;

    // Nothing changed: CONDSTORE lets the engine skip both SEARCH and FETCH.
    let start = env.fake.state().log.len();
    let report = env.sync().await;
    assert_eq!(folder_report(&report, "INBOX").added, 0);
    let commands = env.commands_since(start);
    assert!(
        !commands.iter().any(|c| c.starts_with("UID")),
        "unexpected commands: {commands:?}"
    );

    {
        let mut st = env.fake.state();
        let inbox = st.inbox();
        inbox.set_flags(2, &["\\Seen", "\\Flagged"]);
        inbox.expunge(1);
        inbox.append_simple("four");
    }
    let start = env.fake.state().log.len();
    let report = env.sync().await;
    let inbox = folder_report(&report, "INBOX");
    assert_eq!((inbox.added, inbox.updated, inbox.removed), (1, 1, 1));
    assert!(
        env.commands_since(start)
            .iter()
            .any(|c| c.contains("CHANGEDSINCE")),
        "flags are fetched incrementally"
    );
    assert_eq!(
        env.messages("INBOX").await,
        [
            ("four".into(), Flags::empty()),
            ("three".into(), Flags::empty()),
            ("two".into(), Flags::SEEN | Flags::FLAGGED),
        ]
    );
    let folder = env.folder("INBOX").await;
    assert_eq!((folder.unread_count, folder.total_count), (2, 3));
}

#[tokio::test(flavor = "multi_thread")]
async fn new_mail_is_what_arrives_in_inbox_unread() {
    let mut state = state_with(&["one"]);
    state.mailboxes.push(FakeMailbox::new("Archive"));
    let env = env(state).await;
    let mut events = env.client.subscribe();
    env.sync().await;
    assert!(
        new_mail(drain(&mut events)).is_empty(),
        "not the first sync"
    );

    {
        let mut st = env.fake.state();
        st.inbox().append_simple("two");
        let read = st.inbox().append_simple("read");
        st.inbox().set_flags(read, &["\\Seen"]);
        st.mailbox_mut("Archive").append_simple("elsewhere");
    }
    env.sync().await;
    let two = env.id_of("INBOX", "two").await;
    assert_eq!(new_mail(drain(&mut events)), [vec![two]]);
    env.sync().await;
    assert!(new_mail(drain(&mut events)).is_empty(), "announced once");

    // Still new until it is read.
    let still_new = async || -> Vec<_> {
        let found = env.client.unread_in_inbox(vec![two]).await;
        found.unwrap().into_iter().map(|m| m.id).collect()
    };
    assert_eq!(still_new().await, [two]);
    env.client
        .set_flags(vec![two], Flags::SEEN, Flags::empty())
        .await
        .unwrap();
    assert!(still_new().await.is_empty());

    // Every message of a new UIDVALIDITY is new to the engine, not to the user.
    {
        let mut st = env.fake.state();
        st.inbox().append_simple("three");
        st.inbox().reset_uidvalidity(99);
    }
    env.sync().await;
    assert_eq!(env.subjects("INBOX").await.len(), 4);
    assert!(new_mail(drain(&mut events)).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_unread_in_inboxes_are_counted() {
    let mut state = state_with(&["one", "two"]);
    let mut archive = FakeMailbox::new("Archive");
    archive.append_simple("elsewhere");
    state.mailboxes.push(archive);
    let env = env(state).await;
    assert_eq!(env.client.count_unread_in_inboxes().await.unwrap(), 0);
    env.sync().await;
    assert_eq!(env.client.count_unread_in_inboxes().await.unwrap(), 2);

    let one = env.id_of("INBOX", "one").await;
    env.client
        .set_flags(vec![one], Flags::SEEN, Flags::empty())
        .await
        .unwrap();
    assert_eq!(env.client.count_unread_in_inboxes().await.unwrap(), 1);
}

/// Also where EXAMINE leaves out UIDNEXT, as NetEase does: the cursor is then one past
/// the highest stored UID.
#[tokio::test(flavor = "multi_thread")]
async fn new_mail_alone_does_not_list_every_uid() {
    for no_uidnext in [false, true] {
        let mut state = state_with(&["one", "two", "three"]);
        state.faults.no_uidnext = no_uidnext;
        let env = env(state).await;
        let mut events = env.client.subscribe();
        env.sync().await;
        assert!(new_mail(drain(&mut events)).is_empty());

        env.fake.state().inbox().append_simple("four");
        let start = env.fake.state().log.len();
        let report = env.sync().await;
        assert_eq!(folder_report(&report, "INBOX").added, 1);
        assert_eq!(env.searches(start), ["UID SEARCH UID 4:*"], "{no_uidnext}");
        let four = env.id_of("INBOX", "four").await;
        assert_eq!(new_mail(drain(&mut events)), [vec![four]], "{no_uidnext}");

        // An expunge as well: the counts no longer add up, so the full list is needed.
        {
            let mut st = env.fake.state();
            st.inbox().expunge(2);
            st.inbox().append_simple("five");
        }
        let report = env.sync().await;
        let inbox = folder_report(&report, "INBOX");
        assert_eq!((inbox.added, inbox.removed), (1, 1), "{no_uidnext}");
        let five = env.id_of("INBOX", "five").await;
        assert_eq!(new_mail(drain(&mut events)), [vec![five]], "{no_uidnext}");

        // With the highest expunged, the cursor without UIDNEXT falls behind the
        // server's; what arrives next is above both.
        env.fake.state().inbox().expunge(5);
        env.sync().await;
        env.fake.state().inbox().append_simple("six");
        let start = env.fake.state().log.len();
        env.sync().await;
        let six = env.id_of("INBOX", "six").await;
        assert_eq!(new_mail(drain(&mut events)), [vec![six]], "{no_uidnext}");
        let cursor = if no_uidnext { 5 } else { 6 };
        assert_eq!(env.searches(start), [format!("UID SEARCH UID {cursor}:*")]);
        assert_eq!(
            env.subjects("INBOX").await,
            ["six", "four", "three", "one"],
            "{no_uidnext}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_without_condstore_refetches_all_flags() {
    let mut state = state_with(&["one", "two"]);
    state.faults.condstore = false;
    let env = env(state).await;
    env.sync().await;

    env.fake.state().inbox().set_flags(1, &["\\Seen"]);
    let start = env.fake.state().log.len();
    let report = env.sync().await;
    assert_eq!(folder_report(&report, "INBOX").updated, 1);
    let commands = env.commands_since(start);
    assert!(
        !commands
            .iter()
            .any(|c| c.contains("CONDSTORE") || c.contains("CHANGEDSINCE"))
    );
    assert!(
        !commands.iter().any(|c| c.starts_with("UID SEARCH")),
        "UIDNEXT and the count are unchanged, so no SEARCH: {commands:?}"
    );
    assert_eq!(env.messages("INBOX").await[1], ("one".into(), Flags::SEEN));
}

#[tokio::test(flavor = "multi_thread")]
async fn new_messages_are_fetched_in_batches_of_the_tuned_size() {
    let subjects = ["a", "b", "c", "d", "e"];
    let env = env_built(state_with(&subjects), SmtpState::new("alice", "pw"), |b| {
        b.tuning(EngineTuning {
            fetch_batch: 2,
            ..EngineTuning::default()
        })
    })
    .await;
    let start = env.fake.state().log.len();
    assert_eq!(folder_report(&env.sync().await, "INBOX").added, 5);
    let fetches: Vec<_> = env
        .commands_since(start)
        .into_iter()
        .filter(|c| c.starts_with("UID FETCH"))
        .map(|c| c.split(' ').nth(2).unwrap().to_owned())
        .collect();
    // Newest first.
    assert_eq!(fetches, ["4:5", "2:3", "1"]);
    assert_eq!(env.subjects("INBOX").await, newest_first(&subjects));
}

impl Env {
    /// (subject, snippet) of the folder's messages, newest first.
    async fn snippets(&self, name: &str) -> Vec<(String, Option<String>)> {
        self.list(name)
            .await
            .into_iter()
            .map(|m| (m.subject.unwrap_or_default(), m.snippet))
            .collect()
    }

    /// The UID sets of the FETCHes of previews since `start`, made without LAZY.
    fn preview_fetches(&self, start: usize) -> Vec<String> {
        self.commands_since(start)
            .into_iter()
            .filter(|c| c.starts_with("UID FETCH") && c.ends_with("(PREVIEW)"))
            .map(|c| c.split(' ').nth(2).unwrap().to_owned())
            .collect()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn previews_the_server_makes_fill_in_snippets_a_batch_per_sync() {
    let mut state = ServerState::new("alice", "pw");
    state.faults.preview = Some(Previews::OnDemand);
    let inbox = state.inbox();
    inbox.append_text("empty", "");
    // Cleaned as a snippet made here is: the link's address is left out.
    inbox.append_text(
        "link",
        "Hello Bob,\r\nthe meeting moved. <https://example.com/x>\r\n",
    );
    inbox.append_text("fill", "Sale\u{200c}\u{34f}\u{200c} now\r\n");
    let env = env_built(state, SmtpState::new("alice", "pw"), |b| {
        b.tuning(EngineTuning {
            fetch_batch: 2,
            ..EngineTuning::default()
        })
    })
    .await;

    // The headers ask lazily, and the server has none at hand: then the newest batch is
    // asked for, the next one by the next sync.
    let start = env.fake.state().log.len();
    env.sync().await;
    let commands = env.commands_since(start);
    assert!(
        commands
            .iter()
            .any(|c| c.starts_with("UID FETCH 2:3") && c.contains(" PREVIEW (LAZY)")),
        "{commands:?}"
    );
    assert_eq!(env.preview_fetches(start), ["2:3"]);
    let snippet = |s: &str| Some(s.to_owned());
    assert_eq!(
        env.snippets("INBOX").await,
        [
            ("fill".into(), snippet("Sale now")),
            ("link".into(), snippet("Hello Bob, the meeting moved.")),
            ("empty".into(), None),
        ]
    );

    let start = env.fake.state().log.len();
    env.sync().await;
    assert_eq!(env.preview_fetches(start), ["1"]);
    // None is asked for again, the one the server had none of included.
    let start = env.fake.state().log.len();
    env.sync().await;
    assert!(env.preview_fetches(start).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn previews_at_hand_come_with_the_headers() {
    let mut state = state_with(&["one"]);
    state.faults.preview = Some(Previews::AtHand);
    let env = env(state).await;
    let start = env.fake.state().log.len();
    env.sync().await;
    assert!(env.preview_fetches(start).is_empty());
    assert_eq!(
        env.snippets("INBOX").await,
        [("one".into(), Some("Hello".into()))]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn previews_are_asked_for_only_where_the_server_makes_them() {
    let env = env(state_with(&["one"])).await;
    let start = env.fake.state().log.len();
    env.sync().await;
    let commands = env.commands_since(start);
    assert!(
        !commands.iter().any(|c| c.contains("PREVIEW")),
        "{commands:?}"
    );
    assert_eq!(env.snippets("INBOX").await, [("one".into(), None)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn previews_refused_leave_the_sync_complete() {
    let mut state = state_with(&["one"]);
    state.faults.preview = Some(Previews::Refused);
    let env = env(state).await;
    let report = env.sync().await;
    assert!(folder_report(&report, "INBOX").error.is_none());
    assert_eq!(env.snippets("INBOX").await, [("one".into(), None)]);

    // Asked for again next time, and given then.
    env.fake.state().faults.preview = Some(Previews::OnDemand);
    let start = env.fake.state().log.len();
    env.sync().await;
    assert_eq!(env.preview_fetches(start), ["1"]);
    assert_eq!(
        env.snippets("INBOX").await,
        [("one".into(), Some("Hello".into()))]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn flags_of_a_large_folder_are_fetched_in_windows_without_condstore() {
    let mut state = ServerState::new("alice", "pw");
    state.faults.condstore = false;
    for i in 0..12_000 {
        state.inbox().append_simple(&format!("m{i}"));
    }
    // Sparse UIDs: the windows count stored messages (5000), not UIDs.
    for uid in (2..=4000).step_by(2) {
        state.inbox().expunge(uid);
    }
    let env = env(state).await;
    assert_eq!(folder_report(&env.sync().await, "INBOX").added, 10_000);

    env.fake.state().inbox().set_flags(11_999, &["\\Seen"]);
    env.fake.state().inbox().set_flags(3, &["\\Flagged"]);
    let start = env.fake.state().log.len();
    assert_eq!(folder_report(&env.sync().await, "INBOX").updated, 2);
    let fetches: Vec<_> = env
        .commands_since(start)
        .into_iter()
        .filter(|c| c.starts_with("UID FETCH"))
        .collect();
    assert_eq!(
        fetches,
        [
            "UID FETCH 1:7000 (UID FLAGS)",
            "UID FETCH 7001:12000 (UID FLAGS)"
        ]
    );
    let messages = env.messages("INBOX").await;
    assert!(messages.contains(&("m11998".into(), Flags::SEEN)));
    assert!(messages.contains(&("m2".into(), Flags::FLAGGED)));
}

#[tokio::test(flavor = "multi_thread")]
async fn uidvalidity_change_refetches_the_folder() {
    let env = env(state_with(&["one", "two", "three"])).await;
    env.sync().await;
    let old_ids: Vec<_> = {
        let folder = env.folder("INBOX").await;
        env.client
            .list_messages(folder.id, ListQuery::new(10))
            .await
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect()
    };

    {
        let mut st = env.fake.state();
        let inbox = st.inbox();
        inbox.expunge(2);
        inbox.reset_uidvalidity(99); // "one" → UID 1, "three" → UID 2
    }
    let report = env.sync().await;
    let inbox = folder_report(&report, "INBOX");
    assert!(inbox.uidvalidity_changed);
    assert_eq!(inbox.added, 2);
    assert_eq!(env.subjects("INBOX").await, ["three", "one"]);
    let folder = env.folder("INBOX").await;
    let new_ids: Vec<_> = env
        .client
        .list_messages(folder.id, ListQuery::new(10))
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.id)
        .collect();
    assert!(
        new_ids.iter().all(|id| !old_ids.contains(id)),
        "rows of the old generation are gone"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn interrupted_sync_resumes_without_duplicates() {
    let subjects: Vec<String> = (1..=450).map(|i| format!("m{i:03}")).collect();
    let refs: Vec<&str> = subjects.iter().map(String::as_str).collect();
    let mut state = state_with(&refs);
    // The second batch of headers never arrives.
    state.faults.drop_on_fetch = Some(2);
    let env = env(state).await;

    let err = env.client.sync_account(env.account).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Network, "{err:?}");
    let partial = env.subjects("INBOX").await;
    assert_eq!(partial.len(), 200, "the first batch was committed");
    assert_eq!(partial[0], "m450", "newest first");

    let report = env.sync().await;
    assert_eq!(folder_report(&report, "INBOX").added, 250);
    assert_eq!(env.subjects("INBOX").await, newest_first(&refs));
    assert_eq!(env.folder("INBOX").await.total_count, 450);
}

#[tokio::test(flavor = "multi_thread")]
async fn tolerates_misbehaving_responses() {
    let mut state = state_with(&["one", "two", "three"]);
    state.faults.duplicate_fetch = true;
    state.faults.reverse_fetch = true;
    state.faults.unsolicited = true;
    let env = env(state).await;
    let report = env.sync().await;
    assert_eq!(folder_report(&report, "INBOX").added, 3);
    env.fake.state().inbox().set_flags(3, &["\\Seen"]);
    let report = env.sync().await;
    assert_eq!(folder_report(&report, "INBOX").updated, 1);
    assert_eq!(
        env.subjects("INBOX").await,
        newest_first(&["one", "two", "three"])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn folders_removed_on_the_server_are_removed_locally() {
    let mut state = state_with(&["one"]);
    let mut archive = FakeMailbox::new("Archive");
    archive.append_simple("old");
    state.mailboxes.push(archive);
    let env = env(state).await;
    env.sync().await;
    assert_eq!(env.subjects("Archive").await, ["old"]);

    env.fake.state().mailboxes.retain(|m| m.name != "Archive");
    let mut events = env.client.subscribe();
    env.sync().await;
    assert!(
        env.client
            .find_folder(env.account, "Archive")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        events.try_recv().unwrap(),
        Event::FoldersChanged {
            account: env.account
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_password_is_an_auth_error() {
    let mut state = state_with(&[]);
    state.faults.reject_login = true;
    let env = env(state).await;
    let err = env.client.sync_account(env.account).await.unwrap_err();
    assert!(matches!(err, Error::AuthFailed(_)), "{err:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_is_added_only_once_logged_in() {
    let env = env(state_with(&[])).await;
    let account = env.client.get_account(env.account).await.unwrap().unwrap();
    let new = catmail_core::NewAccount {
        email: "alice@example.org".into(),
        display_name: None,
        username: account.username,
        imap: account.imap,
        smtp: env.smtp_config(),
    };
    let add = async |new: &catmail_core::NewAccount, password: &str| {
        env.client
            .add_account(new.clone(), password.into(), Verify::Login)
            .await
    };

    let err = add(&new, "wrong").await.unwrap_err();
    assert!(matches!(err, Error::AuthFailed(_)), "{err:?}");
    let err = add(&new, "").await.unwrap_err();
    assert!(matches!(err, Error::InvalidInput(_)), "{err:?}");
    // The SMTP server is tried too, and its failure told apart; the IMAP login that
    // worked is logged out of.
    env.smtp.state().faults.reject_login = true;
    let start = env.fake.state().log.len();
    let err = add(&new, "pw").await.unwrap_err();
    assert!(matches!(err, Error::OutgoingServer(_)), "{err:?}");
    assert_eq!(err.kind(), catmail_core::ErrorKind::Auth);
    let commands = env.commands_since(start);
    assert!(
        commands
            .iter()
            .any(|c| c.starts_with("AUTHENTICATE") || c.starts_with("LOGIN"))
    );
    assert_eq!(commands.last().map(String::as_str), Some("LOGOUT"));
    // So is one whose account can't be stored.
    env.smtp.state().faults.reject_login = false;
    let start = env.fake.state().log.len();
    let taken = catmail_core::NewAccount {
        email: "alice@example.com".into(),
        ..new
    };
    let err = add(&taken, "pw").await.unwrap_err();
    assert!(matches!(err, Error::AlreadyExists(_)), "{err:?}");
    let commands = env.commands_since(start);
    assert_eq!(commands.last().map(String::as_str), Some("LOGOUT"));

    let accounts = env.client.list_accounts().await.unwrap();
    assert_eq!(accounts.len(), 1, "only the account the test set up");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_added_once_logged_in_keeps_that_connection() {
    let env = env_added(
        state_with(&[]),
        SmtpState::new("alice", "pw"),
        Verify::Login,
        |b| b,
    )
    .await;
    assert_eq!(env.fake.state().connections, 1);
    // A whole sync logs in on a connection of its own; the next request takes the one
    // the check left.
    env.client.sync_account(env.account).await.unwrap();
    let inbox = env.folder("INBOX").await;
    env.client
        .sync_folder(inbox.id, Duration::ZERO)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(env.fake.state().connections, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_syncs_of_one_account_are_serialized() {
    let env = env(state_with(&["one", "two", "three"])).await;
    let (a, b) = tokio::join!(
        env.client.sync_account(env.account),
        env.client.sync_account(env.account)
    );
    let added =
        folder_report(&a.unwrap(), "INBOX").added + folder_report(&b.unwrap(), "INBOX").added;
    assert_eq!(added, 3);
    assert_eq!(env.subjects("INBOX").await.len(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_the_account_cancels_its_sync() {
    let mut state = state_with(&["one"]);
    state.faults.hang_on_fetch = true;
    let env = env(state).await;
    let sync = tokio::spawn({
        let client = env.client.clone();
        let account = env.account;
        async move { client.sync_account(account).await }
    });
    // Wait until the sync is stuck on the header FETCH.
    while !env
        .fake
        .state()
        .log
        .iter()
        .any(|c| c.line.contains("HEADER.FIELDS"))
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    tokio::time::timeout(
        Duration::from_secs(5),
        env.client.remove_account(env.account),
    )
    .await
    .expect("removal must not wait for the network timeout")
    .unwrap();
    assert!(matches!(sync.await.unwrap(), Err(Error::Cancelled)));
    assert!(matches!(
        env.client.sync_account(env.account).await,
        Err(Error::AccountNotFound(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn unparsable_answers_never_delete_local_state() {
    let mut state = state_with(&["one", "two"]);
    state.mailboxes.push(FakeMailbox::new("Archive"));
    let env = env(state).await;
    env.sync().await;

    // A lost LIST line must not look like a deleted folder.
    env.fake.state().faults.garble = Some("\"Archive\"".into());
    let err = env.client.sync_account(env.account).await.unwrap_err();
    assert!(
        err.kind() == ErrorKind::Refused && err.to_string().contains("LIST"),
        "{err:?}"
    );
    assert!(
        env.client
            .find_folder(env.account, "Archive")
            .await
            .unwrap()
            .is_some()
    );

    // A lost SEARCH line must not look like everything was expunged. New mail and an
    // expunge force the full SEARCH.
    {
        let mut st = env.fake.state();
        st.inbox().expunge(1);
        st.inbox().append_simple("three");
        st.faults.garble = Some("* SEARCH".into());
    }
    let report = env.sync().await;
    let inbox = folder_report(&report, "INBOX");
    let error = inbox.error.as_ref().unwrap();
    assert!(
        error.kind == ErrorKind::Refused && error.message.contains("SEARCH"),
        "{inbox:?}"
    );
    assert_eq!(
        env.subjects("INBOX").await,
        ["two", "one"],
        "nothing removed"
    );

    // A lost flag change must not be skipped over by the advancing HIGHESTMODSEQ.
    env.fake.state().inbox().set_flags(2, &["\\Seen"]);
    env.fake.state().faults.garble = Some("FETCH (UID 2 FLAGS".into());
    let report = env.sync().await;
    let inbox = folder_report(&report, "INBOX");
    assert!(
        inbox.error.as_ref().unwrap().message.contains("FETCH"),
        "{inbox:?}"
    );
    assert_eq!(
        inbox.removed, 1,
        "the expunge itself was applied before the flags"
    );
    let report = env.sync().await;
    let inbox = folder_report(&report, "INBOX");
    assert_eq!((inbox.error.as_ref(), inbox.updated), (None, 1));
    assert_eq!(
        env.messages("INBOX").await,
        [
            ("three".into(), Flags::empty()),
            ("two".into(), Flags::SEEN)
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn headers_in_raw_bytes_are_read_in_the_charset_of_the_text() {
    // 报告 and 张三 in raw GBK bytes, as some mail programs write them, beside GBK text.
    let mut state = ServerState::new("alice", "pw");
    state.inbox().append(
        b"Subject: \xb1\xa8\xb8\xe6\r\n\
        From: \xd5\xc5\xc8\xfd <zhang@example.com>\r\n\
        Content-Type: text/plain; charset=gb2312\r\n\r\n\
        \xc7\xeb\xb2\xe9\xca\xd5\r\n",
        &[],
    );
    let env = env(state).await;
    env.sync().await;
    let inbox = env.folder("INBOX").await;
    let list = env
        .client
        .list_messages(inbox.id, ListQuery::new(10))
        .await
        .unwrap();
    assert_eq!(list[0].subject.as_deref(), Some("报告"));
    assert_eq!(list[0].from[0].name.as_deref(), Some("张三"));
}

#[tokio::test(flavor = "multi_thread")]
async fn unparsable_bodystructure_does_not_hide_the_message() {
    let mut state = state_with(&["one", "two", "three"]);
    state.inbox().message_mut(2).raw = b"Subject: two\r\nContent-Type: multipart/mixed; \
        boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nHello\r\n--b\r\n\
        Content-Type: application/pdf; name=a.pdf\r\n\r\n%PDF\r\n--b--\r\n"
        .to_vec();
    state.faults.broken_bodystructure = vec![2];
    let env = env(state).await;
    let report = env.sync().await;
    let inbox = folder_report(&report, "INBOX");
    assert_eq!((inbox.added, inbox.error.as_ref()), (3, None));
    assert_eq!(
        env.subjects("INBOX").await,
        newest_first(&["one", "two", "three"])
    );

    // Complete, so the cursor moved: nothing new means no SEARCH and no FETCH.
    let start = env.fake.state().log.len();
    env.sync().await;
    let commands = env.commands_since(start);
    assert!(
        !commands
            .iter()
            .any(|c| c.starts_with("UID SEARCH") || c.starts_with("UID FETCH")),
        "{commands:?}"
    );

    // Unknown until the body is downloaded, which doesn't need the BODYSTRUCTURE.
    let inbox = env.folder("INBOX").await;
    let list = env
        .client
        .list_messages(inbox.id, ListQuery::new(10))
        .await
        .unwrap();
    let two = list
        .iter()
        .find(|m| m.subject.as_deref() == Some("two"))
        .unwrap();
    assert!(!two.has_attachments);
    let message = env.client.download_message(two.id).await.unwrap();
    assert!(message.summary.has_attachments);
}

#[tokio::test(flavor = "multi_thread")]
async fn split_fetch_responses_keep_their_flags() {
    let mut state = state_with(&["one"]);
    state.inbox().set_flags(1, &["\\Seen", "\\Flagged"]);
    state.faults.split_fetch = true;
    let env = env(state).await;
    env.sync().await;
    assert_eq!(
        env.messages("INBOX").await,
        [("one".into(), Flags::SEEN | Flags::FLAGGED)]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn preauth_server_syncs_without_login() {
    let mut state = state_with(&["one"]);
    state.faults.preauth = true;
    let env = env(state).await;
    env.sync().await;
    assert_eq!(env.subjects("INBOX").await, ["one"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn mailbox_deleted_under_its_children_is_emptied() {
    let mut state = state_with(&[]);
    let mut parent = FakeMailbox::new("Parent");
    parent.append_simple("old");
    state.mailboxes.push(parent);
    state.mailboxes.push(FakeMailbox::new("Parent/Child"));
    let env = env(state).await;
    env.sync().await;
    assert_eq!(env.subjects("Parent").await, ["old"]);

    {
        let mut st = env.fake.state();
        let parent = st.mailbox_mut("Parent");
        parent.messages.clear();
        parent.attributes.push("\\Noselect".into());
    }
    env.sync().await;
    let parent = env.folder("Parent").await;
    assert!(!parent.selectable);
    assert_eq!(parent.total_count, 0);
    assert!(env.subjects("Parent").await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn listing_without_inbox_deletes_nothing() {
    let mut state = state_with(&["one"]);
    state.mailboxes.push(FakeMailbox::new("Archive"));
    let env = env(state).await;
    env.sync().await;

    // A LIST answer missing its INBOX line, from a server that has one.
    env.fake.state().faults.omit = Some("INBOX".into());
    let failed = env.client.sync_account(env.account).await;
    assert!(failed.is_err(), "{failed:?}");
    assert_eq!(env.subjects("INBOX").await, ["one"]);
    env.folder("Archive").await;

    env.sync().await;
    assert_eq!(env.subjects("INBOX").await, ["one"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn account_without_inbox_syncs() {
    // RFC 3501 §6.3.8: a user the server keeps no INBOX for gets none listed.
    let mut state = ServerState::new("alice", "pw");
    state.mailboxes = vec![FakeMailbox::new("Archive")];
    state.mailbox_mut("Archive").append_simple("kept");
    let env = env(state).await;
    let report = env.sync().await;
    assert_eq!(folder_report(&report, "Archive").added, 1);
    assert_eq!(env.subjects("Archive").await, ["kept"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn incomplete_examine_never_deletes_local_messages() {
    // EXISTS drives both the no-change fast path and the empty-mailbox shortcut; a
    // lost or missing EXISTS line read as 0 would empty the folder.
    let exists = || Some(" EXISTS".to_string());
    for (fault, garble, omit) in [("garble", exists(), None), ("omit", None, exists())] {
        let env = env(state_with(&["one", "two"])).await;
        env.sync().await;
        {
            let mut st = env.fake.state();
            st.inbox().append_simple("three"); // so the fast path doesn't hide it
            (st.faults.garble, st.faults.omit) = (garble, omit);
        }
        let report = env.sync().await;
        let inbox = folder_report(&report, "INBOX");
        assert!(inbox.error.is_some(), "{fault}: {inbox:?}");
        assert_eq!(inbox.removed, 0, "{fault}");
        assert_eq!(env.subjects("INBOX").await, ["two", "one"], "{fault}");

        let report = env.sync().await;
        assert_eq!(
            folder_report(&report, "INBOX").added,
            1,
            "{fault}: recovers"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_folder_brings_one_folder_up_to_date() {
    let mut state = state_with(&["one"]);
    state.mailboxes.push(FakeMailbox::new("Archive"));
    state.mailbox_mut("Archive").append_simple("old");
    let env = env(state).await;
    env.sync().await;
    let archive = env.folder("Archive").await.id;
    {
        let mut st = env.fake.state();
        st.inbox().append_simple("two");
        st.mailbox_mut("Archive").append_simple("new");
    }
    // A change made here goes to the server first, as in a full sync.
    let old = env.id_of("Archive", "old").await;
    env.client
        .set_flags(vec![old], Flags::SEEN, Flags::empty())
        .await
        .unwrap();

    let report = env
        .client
        .sync_folder(archive, Duration::ZERO)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (report.added, report.ops_applied, report.error),
        (1, 1, None)
    );
    assert_eq!(env.subjects("Archive").await, ["new", "old"]);
    assert_eq!(
        env.fake.state().mailbox_mut("Archive").messages[0].flags,
        ["\\Seen"]
    );
    assert_eq!(
        env.subjects("INBOX").await,
        ["one"],
        "only the folder asked for"
    );

    // Synced just now: nothing to do, not even a connection's worth.
    let start = env.fake.state().log.len();
    let skipped = env
        .client
        .sync_folder(archive, Duration::from_secs(60))
        .await;
    assert_eq!(skipped.unwrap(), None);
    assert!(env.commands_since(start).is_empty());

    let missing = catmail_core::FolderId(archive.0 + 100);
    assert!(matches!(
        env.client.sync_folder(missing, Duration::ZERO).await,
        Err(Error::FolderNotFound(id)) if id == missing
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_folder_reports_a_folder_the_server_refuses() {
    let mut state = state_with(&["one"]);
    state.mailboxes.push(FakeMailbox::new("Archive"));
    let env = env(state).await;
    env.sync().await;
    let archive = env.folder("Archive").await.id;
    // Deleted on the server since the last LIST: EXAMINE fails, the call doesn't.
    env.fake.state().mailboxes.retain(|m| m.name != "Archive");

    let report = env
        .client
        .sync_folder(archive, Duration::ZERO)
        .await
        .unwrap()
        .unwrap();
    assert!(report.error.is_some(), "{report:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_skipped_folder_sync_leaves_the_account_status_alone() {
    let mut state = state_with(&["one"]);
    state.mailboxes.push(FakeMailbox::new("Archive"));
    let env = env(state).await;
    env.sync().await;
    let archive = env.folder("Archive").await.id;
    env.fake.state().faults.reject_login = true;
    assert!(env.client.sync_account(env.account).await.is_err());
    assert!(env.client.account_status(env.account).sync.is_some());

    // Synced just now, so not looked at: that says nothing about the server.
    let skipped = env
        .client
        .sync_folder(archive, Duration::from_secs(60))
        .await;
    assert_eq!(skipped.unwrap(), None);
    let problem = env.client.account_status(env.account).sync;
    assert!(problem.is_some_and(|p| p.login_rejected()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_login_over_the_servers_limit_is_not_a_rejected_login() {
    let env = env(state_with(&["one"])).await;
    env.sync().await;
    env.fake.state().faults.login_refusal = Some(GMAIL_OVER_LIMIT.into());

    let err = env.client.sync_account(env.account).await.unwrap_err();
    assert!(matches!(err, Error::OverLimit(_)), "{err:?}");
    assert_eq!(err.kind(), ErrorKind::OverLimit);
    let problem = env.client.account_status(env.account).sync.unwrap();
    assert!(
        problem.over_limit() && !problem.login_rejected(),
        "{problem:?}"
    );
    assert!(problem.error.transient, "{problem:?}");

    env.fake.state().faults.login_refusal = None;
    env.client.sync_account(env.account).await.unwrap();
    assert_eq!(env.client.account_status(env.account), Default::default());
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_folder_goes_in_between_the_folders_of_a_full_sync() {
    let mut state = state_with(&["one"]);
    state.mailboxes.push(FakeMailbox::new("Archive"));
    state.mailboxes.push(FakeMailbox::new("Later"));
    let env = env(state).await;
    env.sync().await;
    let (later, account) = (env.folder("Later").await.id, env.account);
    env.fake.state().mailbox_mut("Later").append_simple("new");
    let start = env.fake.state().log.len();

    // Held in its first folder until the folder sync is waiting.
    let full = env
        .while_held("EXAMINE INBOX", move |client| async move {
            client.sync_account(account).await
        })
        .await;
    let folder_sync = env
        .queued_for_sync(
            move |client| async move { client.sync_folder(later, Duration::ZERO).await },
        )
        .await;
    let full = full.finish().await.unwrap();
    let report = folder_sync.await.unwrap().unwrap().unwrap();
    assert_eq!(report.added, 1);
    assert_eq!(
        env.examined(start),
        ["INBOX", "Later", "Archive"],
        "the opened folder went next, and the full sync left it alone after"
    );
    assert_eq!(full.folders.len(), 3, "{full:?}");
    assert_eq!(folder_report(&full, "Later").added, 0);
    assert_eq!(env.subjects("Later").await, ["new"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_sync_doesnt_skip_a_folder_whose_sync_began_before_it() {
    let mut state = state_with(&[]);
    // Without CONDSTORE every sync fetches the flags, which is where it is held up.
    state.faults.condstore = false;
    state.mailboxes.push(FakeMailbox::new("Archive"));
    state.mailbox_mut("Archive").append_simple("old");
    let env = env(state).await;
    env.sync().await;
    let (archive, account) = (env.folder("Archive").await.id, env.account);

    // Past its EXAMINE: what arrives now is news to it.
    let folder_sync = env
        .while_held("UID FETCH", move |client| async move {
            client.sync_folder(archive, Duration::ZERO).await
        })
        .await;
    {
        let mut st = env.fake.state();
        // The FETCH already held stays held; the full sync's needn't be.
        st.faults.gate = None;
        st.mailbox_mut("Archive").append_simple("new");
    }

    // Asked for while the folder sync runs, so it has to see the new message.
    let full = env
        .queued_for_sync(move |client| async move { client.sync_account(account).await })
        .await;
    folder_sync.finish().await.unwrap();
    let full = full.await.unwrap().unwrap();
    assert_eq!(folder_report(&full, "Archive").added, 1, "{full:?}");
    assert_eq!(env.subjects("Archive").await, ["new", "old"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clock_set_back_doesnt_make_a_full_sync_skip_folders() {
    let mut state = state_with(&["one"]);
    state.mailboxes.push(FakeMailbox::new("Archive"));
    let env = env(state).await;
    env.sync().await;
    // Synced before the clock was set back a day: stamped in what is now the future.
    env.sql(
        "UPDATE folders SET last_synced_at = last_synced_at + 86400
         WHERE remote_name = 'Archive'",
    );
    env.fake.state().mailbox_mut("Archive").append_simple("new");

    let report = env.sync().await;
    assert_eq!(folder_report(&report, "Archive").added, 1, "{report:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clock_set_back_doesnt_make_an_opened_folder_look_fresh() {
    let mut state = state_with(&["one"]);
    state.mailboxes.push(FakeMailbox::new("Archive"));
    let env = env(state).await;
    env.sync().await;
    let archive = env.folder("Archive").await.id;
    // Synced before the clock was set back a day: stamped in what is now the future.
    env.sql(
        "UPDATE folders SET last_synced_at = last_synced_at + 86400
         WHERE remote_name = 'Archive'",
    );
    env.fake.state().mailbox_mut("Archive").append_simple("new");

    let report = env
        .client
        .sync_folder(archive, Duration::ZERO)
        .await
        .unwrap()
        .expect("synced");
    assert_eq!(report.added, 1, "{report:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn after_resuming_an_opened_folder_is_synced_again() {
    let mut state = state_with(&["one"]);
    state.mailboxes.push(FakeMailbox::new("Archive"));
    let env = env(state).await;
    env.sync().await;
    let archive = env.folder("Archive").await.id;
    let fresh = Duration::from_secs(3600);
    assert_eq!(env.client.sync_folder(archive, fresh).await.unwrap(), None);

    // The time since it was synced, by the clock that didn't count the sleep, says
    // nothing of how old it is.
    env.client.resume();
    let report = env.client.sync_folder(archive, fresh).await.unwrap();
    assert!(report.is_some(), "synced");
}

#[tokio::test(flavor = "multi_thread")]
async fn syncing_now_needs_background_sync() {
    let env = env(state_with(&["one"])).await;
    let mut events = env.client.subscribe();
    let error = env.client.sync_now().await.unwrap_err();
    assert!(matches!(error, Error::NoBackgroundSync), "{error}");
    // Nothing shows as syncing, with nobody to end it.
    assert_eq!(env.client.account_status(env.account), Default::default());
    assert_eq!(status_changes(&mut events, env.account), 0);
    assert_eq!(env.fake.state().connections, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_s_limit_on_messages_per_command_loses_nothing() {
    // RFC 9738: SEARCH and FETCH get to the 3 highest UIDs, and the rest is asked for
    // below where they stopped. Taken for whole answers, the 7 older messages would read
    // as deleted, and changes to their flags would be missed.
    for condstore in [true, false] {
        let state = |message_limit| {
            let mut state = ServerState::new("alice", "pw");
            state.faults.condstore = condstore;
            state.faults.message_limit = message_limit;
            for i in 1..=10 {
                state.inbox().append_simple(&format!("m{i}"));
            }
            state
        };
        let env = env(state(None)).await;
        assert_eq!(folder_report(&env.sync().await, "INBOX").added, 10);

        {
            let mut st = env.fake.state();
            st.faults.message_limit = Some(3);
            let inbox = st.inbox();
            inbox.set_flags(1, &["\\Seen"]);
            inbox.expunge(2);
            inbox.append_simple("m11");
        }
        let start = env.fake.state().log.len();
        let report = env.sync().await;
        let inbox = folder_report(&report, "INBOX");
        assert_eq!(
            (inbox.added, inbox.updated, inbox.removed),
            (1, 1, 1),
            "condstore: {condstore}"
        );
        let messages = env.messages("INBOX").await;
        assert_eq!(messages.len(), 10, "condstore: {condstore}");
        assert!(messages.contains(&("m1".into(), Flags::SEEN)));
        assert!(!messages.iter().any(|(subject, _)| subject == "m2"));
        let commands = env.commands_since(start);
        assert!(
            commands.contains(&"UID SEARCH ALL UID 1:8".to_owned()),
            "{commands:?}"
        );

        // And a folder synced from scratch.
        let fresh = common::env(state(Some(3))).await;
        assert_eq!(folder_report(&fresh.sync().await, "INBOX").added, 10);
    }
}

// Rules and blocked senders, run as sync stores arriving mail, with the bodies their
// words may be in; and drafted rules waiting for the user (see `docs/architecture/rules.md`).

/// INBOX with "one", and Archive, Junk and Shopping beside it.
fn rules_state() -> ServerState {
    let mut state = ServerState::new("alice", "pw");
    state.inbox().append_simple("one");
    state
        .mailboxes
        .push(FakeMailbox::new("Archive").with_attribute("\\Archive"));
    state
        .mailboxes
        .push(FakeMailbox::new("Junk").with_attribute("\\Junk"));
    state.mailboxes.push(FakeMailbox::new("Shopping"));
    state
}

/// A message from `from`, its body `text`.
fn mail(from: &str, subject: &str, text: &str) -> Vec<u8> {
    format!(
        "From: {from}\r\nTo: alice@example.com\r\nSubject: {subject}\r\n\
         Date: Sat, 17 Oct 2026 10:00:00 +0800\r\nMessage-ID: <{subject}@example.com>\r\n\r\n\
         {text}\r\n"
    )
    .into_bytes()
}

fn rule(
    criteria: impl FnOnce(&mut RuleCriteria),
    actions: impl FnOnce(&mut RuleActions),
) -> RuleSpec {
    let mut spec = RuleSpec::default();
    criteria(&mut spec.criteria);
    actions(&mut spec.actions);
    spec
}

impl Env {
    /// Subjects of the server's mailbox, in UID order.
    fn on_server(&self, mailbox: &str) -> Vec<String> {
        let st = self.fake.state();
        let mailbox = st.mailboxes.iter().find(|m| m.name == mailbox).unwrap();
        mailbox
            .messages
            .iter()
            .filter(|m| !m.flags.iter().any(|f| f == "\\Deleted"))
            .map(|m| {
                let raw = String::from_utf8_lossy(&m.raw);
                let subject = raw.lines().find_map(|l| l.strip_prefix("Subject: "));
                subject.unwrap_or_default().to_owned()
            })
            .collect()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn arriving_mail_is_sorted_and_only_the_rest_is_news() {
    let env = env(rules_state()).await;
    env.sync().await;
    let shopping = env.folder("Shopping").await.id;
    let c = &env.client;
    c.create_rule(
        env.account,
        rule(
            |c| c.from = "shop.example".into(),
            |a| (a.folder, a.mark_read) = (Some(shopping), true),
        ),
    )
    .await
    .unwrap();
    // Its word is only in the body, which sync fetches before the rules run.
    c.create_rule(
        env.account,
        rule(|c| c.has_words = "invoice".into(), |a| a.archive = true),
    )
    .await
    .unwrap();
    assert!(c.block_address("Spam@Bad.example".into()).await.unwrap());
    let mut events = c.subscribe();
    {
        let mut st = env.fake.state();
        let inbox = st.inbox();
        inbox.append(&mail("deals@shop.example", "Deals", "Buy"), &[]);
        inbox.append(
            &mail(
                "billing@acme.example",
                "Your bill",
                "The invoice is attached",
            ),
            &[],
        );
        inbox.append(&mail("spam@bad.example", "Win", "Click"), &[]);
        inbox.append(&mail("bob@example.com", "Hello", "Hi"), &[]);
    }
    let report = env.sync().await;
    assert_eq!(folder_report(&report, "INBOX").sorted, 3);
    let events = drain(&mut events);
    let hello = env.id_of("INBOX", "Hello").await;
    assert_eq!(new_mail(events), [vec![hello]]);

    assert_eq!(env.subjects("INBOX").await, ["Hello", "one"]);
    assert_eq!(
        env.messages("Shopping").await,
        [("Deals".into(), Flags::SEEN)]
    );
    assert_eq!(env.subjects("Archive").await, ["Your bill"]);
    assert_eq!(env.subjects("Junk").await, ["Win"]);
    // Made on the server by the same sync.
    assert_eq!(env.on_server("Shopping"), ["Deals"]);
    assert_eq!(env.on_server("Archive"), ["Your bill"]);
    assert_eq!(env.on_server("Junk"), ["Win"]);
    assert_eq!(env.on_server("INBOX"), ["one", "Hello"]);
    let rules = c.rules(Some(env.account)).await.unwrap();
    let hits: Vec<u64> = rules.iter().map(|r| r.hits).collect();
    assert_eq!(hits, [1, 1]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rules_move_the_server_refuses_fails_the_sync() {
    let env = env(rules_state()).await;
    env.sync().await;
    let shopping = env.folder("Shopping").await.id;
    env.client
        .create_rule(
            env.account,
            rule(
                |c| c.from = "shop.example".into(),
                |a| a.folder = Some(shopping),
            ),
        )
        .await
        .unwrap();
    {
        let mut st = env.fake.state();
        st.faults.refuse_changes = Some("[CANNOT] Permission denied".into());
        st.inbox()
            .append(&mail("deals@shop.example", "Deals", "Buy"), &[]);
    }
    let report = env.sync().await;
    assert_eq!(report.changes_refused(), 1);
    // Undone: back where the server has it.
    assert_eq!(env.subjects("INBOX").await, ["Deals", "one"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn rules_leave_mail_already_there_to_the_user() {
    let env = env(rules_state()).await;
    // Before the first sync: everything it brings was there already.
    env.client
        .create_rule(
            env.account,
            rule(|c| c.subject = "one".into(), |a| a.mark_read = true),
        )
        .await
        .unwrap();
    env.sync().await;
    assert_eq!(
        env.messages("INBOX").await,
        [("one".into(), Flags::empty())]
    );

    // Nor a new UIDVALIDITY's.
    {
        let mut st = env.fake.state();
        st.inbox().append_simple("one");
        st.inbox().reset_uidvalidity(99);
    }
    env.sync().await;
    let flags: Vec<Flags> = env
        .messages("INBOX")
        .await
        .into_iter()
        .map(|m| m.1)
        .collect();
    assert_eq!(flags, [Flags::empty(), Flags::empty()]);

    // What the user asks for is done.
    let id = env.client.rules(None).await.unwrap()[0].id;
    let subject = RuleCriteria {
        subject: "one".into(),
        ..Default::default()
    };
    let preview = env.client.preview_rule(env.account, subject, 10, false);
    assert_eq!(preview.await.unwrap().total, 2);
    env.client.apply_rule(id).await.unwrap();
    let flags: Vec<Flags> = env
        .messages("INBOX")
        .await
        .into_iter()
        .map(|m| m.1)
        .collect();
    assert_eq!(flags, [Flags::SEEN, Flags::SEEN]);
}

#[tokio::test(flavor = "multi_thread")]
async fn rule_previews_ask_the_server_about_bodies() {
    let mut state = rules_state();
    state.inbox().append(
        &mail(
            "billing@acme.example",
            "Your bill",
            "The invoice is attached",
        ),
        &[],
    );
    let env = env(state).await;
    env.sync().await;
    let words = RuleCriteria {
        has_words: "invoice".into(),
        ..Default::default()
    };
    let preview = |ask| env.client.preview_rule(env.account, words.clone(), 10, ask);
    assert_eq!(
        preview(false).await.unwrap().total,
        0,
        "the body isn't downloaded"
    );
    let found = preview(true).await.unwrap();
    assert_eq!(found.total, 1);
    assert_eq!(found.messages[0].subject.as_deref(), Some("Your bill"));
    let not = RuleCriteria {
        subject: "bill".into(),
        not_words: "invoice".into(),
        ..Default::default()
    };
    let none = env.client.preview_rule(env.account, not, 10, true).await;
    assert_eq!(none.unwrap().total, 0);
    // A word not to have that the server didn't look for may be in the body: a rule
    // leaves the message alone, rather than act on it for want of an answer.
    let not_there = RuleCriteria {
        subject: "bill".into(),
        not_words: "refund".into(),
        ..Default::default()
    };
    let preview = |ask| {
        env.client
            .preview_rule(env.account, not_there.clone(), 10, ask)
    };
    assert_eq!(preview(true).await.unwrap().total, 1);
    assert_eq!(preview(false).await.unwrap().total, 0);
}

/// Arriving mail's bodies are fetched before the rules run, which find words in them as
/// a local search would, Chinese ones included: the server isn't asked, which here
/// can't search text at all.
#[tokio::test(flavor = "multi_thread")]
async fn rules_read_arriving_bodies_without_asking_the_server() {
    let mut state = rules_state();
    state.faults.coremail = true;
    let env = env(state).await;
    env.sync().await;
    let shopping = env.folder("Shopping").await.id;
    let c = &env.client;
    c.create_rule(
        env.account,
        rule(|c| c.has_words = "对账单".into(), |a| a.archive = true),
    )
    .await
    .unwrap();
    c.create_rule(
        env.account,
        rule(
            |c| (c.subject, c.not_words) = ("bill".into(), "statement".into()),
            |a| a.folder = Some(shopping),
        ),
    )
    .await
    .unwrap();
    let start = env.fake.state().log.len();
    {
        let mut st = env.fake.state();
        let inbox = st.inbox();
        inbox.append(&mail("bank@example.com", "Notice", "本月对账单已生成"), &[]);
        inbox.append(
            &mail("bank@example.com", "Bill", "Your statement is ready"),
            &[],
        );
        inbox.append(
            &mail("shop@example.com", "Old bill", "Payment received"),
            &[],
        );
    }
    let report = env.sync().await;
    assert_eq!(folder_report(&report, "INBOX").sorted, 2);
    assert_eq!(env.subjects("Archive").await, ["Notice"]);
    assert_eq!(env.subjects("Shopping").await, ["Old bill"]);
    assert_eq!(env.subjects("INBOX").await, ["Bill", "one"]);
    let searched = env.fake.state().log[start..]
        .iter()
        .any(|c| c.line.starts_with("UID SEARCH") && c.line.contains("TEXT"));
    assert!(!searched, "the server was asked about the words");
    // Stored with them, as when opened.
    let bill = env.id_of("INBOX", "Bill").await;
    let message = c.get_message(bill).await.unwrap().unwrap();
    assert!(message.body.is_some());
}

/// A body the server won't hand out leaves the rules its headers: one with words not to
/// have doesn't take the message, which may have them; the mail is stored all the same.
#[tokio::test(flavor = "multi_thread")]
async fn rules_go_without_a_body_the_server_refuses() {
    let env = env(rules_state()).await;
    env.sync().await;
    let shopping = env.folder("Shopping").await.id;
    let c = &env.client;
    c.create_rule(
        env.account,
        rule(
            |c| (c.subject, c.not_words) = ("bill".into(), "statement".into()),
            |a| a.folder = Some(shopping),
        ),
    )
    .await
    .unwrap();
    c.create_rule(
        env.account,
        rule(|c| c.has_words = "payment".into(), |a| a.archive = true),
    )
    .await
    .unwrap();
    {
        let mut st = env.fake.state();
        st.faults.refuse_body_fetch = vec![2];
        let inbox = st.inbox();
        inbox.append(
            &mail("shop@example.com", "Old bill", "Payment received"),
            &[],
        );
        inbox.append(&mail("shop@example.com", "New bill", "Payment due"), &[]);
    }
    let report = env.sync().await;
    assert!(folder_report(&report, "INBOX").error.is_none());
    // UID 3, fetched, has the word to have and not the one not to: moved first.
    assert_eq!(env.subjects("Shopping").await, ["New bill"]);
    assert_eq!(env.subjects("INBOX").await, ["Old bill", "one"]);
}

/// The server saying the account went over its download limit stops the fetching, and
/// the prefetch, for a day: what arrived is stored without bodies, the rules going by its
/// headers, and the sync then fails as the connection does.
#[tokio::test(flavor = "multi_thread")]
async fn rules_go_without_bodies_past_the_servers_limit() {
    let env = env(rules_state()).await;
    env.sync().await;
    let shopping = env.folder("Shopping").await.id;
    env.client
        .create_rule(
            env.account,
            rule(
                |c| (c.subject, c.not_words) = ("bill".into(), "statement".into()),
                |a| a.folder = Some(shopping),
            ),
        )
        .await
        .unwrap();
    {
        let mut st = env.fake.state();
        st.faults.body_fetch_refusal = Some(NETEASE_OVER_LIMIT.into());
        let inbox = st.inbox();
        inbox.append(
            &mail("shop@example.com", "Old bill", "Payment received"),
            &[],
        );
        inbox.append(&mail("shop@example.com", "New bill", "Payment due"), &[]);
    }
    let synced = env.client.sync_account(env.account).await;
    let error = match synced {
        Ok(report) => folder_report(&report, "INBOX")
            .error
            .clone()
            .map(|e| e.kind),
        Err(e) => Some(e.kind()),
    };
    assert_eq!(error, Some(ErrorKind::OverLimit));
    assert_eq!(env.subjects("INBOX").await, ["New bill", "Old bill", "one"]);
    assert_eq!(env.fake.state().body_fetches(), 1, "not tried again");
    let paused: Option<i64> = env.query("SELECT max(paused_until) FROM prefetch_usage");
    assert!(paused.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn rules_leave_alone_mail_the_server_search_missed() {
    let mut state = rules_state();
    let archive = state.mailboxes.iter_mut().find(|m| m.name == "Archive");
    let raw = mail("legal@acme.example", "Contract", "Strictly confidential");
    archive.unwrap().append(&raw, &[]);
    let env = env(state).await;
    env.sync().await;
    let contract = env.id_of("Archive", "Contract").await;
    let (inbox, archive) = (env.folder("INBOX").await.id, env.folder("Archive").await.id);
    let c = &env.client;
    c.move_messages(vec![contract], Some(archive), inbox)
        .await
        .unwrap();
    let lacking = |word: &str| RuleCriteria {
        subject: "contract".into(),
        not_words: word.into(),
        ..Default::default()
    };
    let total = async |word| {
        let preview = c.preview_rule(env.account, lacking(word), 10, true);
        preview.await.unwrap().total
    };
    // In INBOX here, still in Archive on the server: searching INBOX there says nothing
    // about it, so it may have either word.
    assert_eq!(total("confidential").await, 0);
    assert_eq!(total("refund").await, 0);
    // Once it is there, the search covers it.
    env.replay().await;
    env.sync().await;
    assert_eq!(total("confidential").await, 0);
    assert_eq!(total("refund").await, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn drafted_rules_wait_for_the_user() {
    let env = env(rules_state()).await;
    env.sync().await;
    let c = &env.client;
    let spec = rule(|c| c.subject = "news".into(), |a| a.mark_read = true);
    let draft = c
        .draft_rule(env.account, spec.clone(), "agent".into(), None)
        .await
        .unwrap();
    assert_eq!(draft.state, RuleState::Draft);
    env.fake.state().inbox().append_simple("news 1");
    env.sync().await;
    assert_eq!(
        env.messages("INBOX").await[0],
        ("news 1".into(), Flags::empty())
    );

    // Another token's draft isn't there for it.
    let theirs = c
        .update_rule_draft(draft.id, "other".into(), spec.clone())
        .await;
    assert!(matches!(theirs, Err(Error::RuleNotFound(_))));
    // Changed after the user looked: looked at again.
    let mut renamed = spec.clone();
    renamed.name = "News read".into();
    c.update_rule_draft(draft.id, "agent".into(), renamed)
        .await
        .unwrap();
    let stale = c.activate_rule(draft.id, 0, None, false).await;
    assert!(matches!(stale, Err(Error::Conflict(_))));
    let (active, applied) = c.activate_rule(draft.id, 1, None, true).await.unwrap();
    assert_eq!(active.state, RuleState::Active);
    assert!(applied.is_some());
    assert_eq!(
        env.messages("INBOX").await[0],
        ("news 1".into(), Flags::SEEN)
    );

    env.fake.state().inbox().append_simple("news 2");
    env.sync().await;
    assert_eq!(
        env.messages("INBOX").await[0],
        ("news 2".into(), Flags::SEEN)
    );
}

/// Mail moved back to INBOX (restored from Trash or Junk by another client, say) gets a
/// new UID there but keeps the time it was delivered: rules and blocks, which ran when it
/// arrived, don't run on it again. A copy delivered again is mail like any other.
#[tokio::test(flavor = "multi_thread")]
async fn mail_moved_back_to_inbox_is_not_sorted_again() {
    let mut state = rules_state();
    for (mailbox, from, subject) in [
        ("Shopping", "deals@shop.example", "Bargains"),
        ("Shopping", "deals@shop.example", "Deals"),
        ("Junk", "spam@bad.example", "Rescued"),
    ] {
        state
            .mailbox_mut(mailbox)
            .append(&mail(from, subject, "Hi"), &[]);
    }
    let env = env(state).await;
    env.sync().await;
    let shopping = env.folder("Shopping").await.id;
    let c = &env.client;
    c.create_rule(
        env.account,
        rule(
            |c| c.from = "shop.example".into(),
            |a| a.folder = Some(shopping),
        ),
    )
    .await
    .unwrap();
    assert!(c.block_address("spam@bad.example".into()).await.unwrap());
    {
        let mut st = env.fake.state();
        for (mailbox, subject) in [("Shopping", "Bargains"), ("Junk", "Rescued")] {
            let from = st.mailbox_mut(mailbox);
            let at = from
                .messages
                .iter()
                .position(|m| String::from_utf8_lossy(&m.raw).contains(subject))
                .unwrap();
            let moved = from.messages.remove(at);
            let inbox = st.inbox();
            let uid = inbox.append(&moved.raw, &[]);
            inbox.message_mut(uid).internal_date = moved.internal_date;
        }
        // The same message again, as a mailing list might deliver it: delivered now.
        st.inbox()
            .append(&mail("deals@shop.example", "Deals", "Hi"), &[]);
    }
    let report = env.sync().await;
    assert_eq!(folder_report(&report, "INBOX").sorted, 1);
    assert_eq!(env.subjects("Shopping").await, ["Deals", "Deals"]);
    let mut inbox = env.subjects("INBOX").await;
    inbox.sort();
    assert_eq!(inbox, ["Bargains", "Rescued", "one"]);
    assert!(env.subjects("Junk").await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn blocking_a_sender_moves_the_message_to_junk() {
    let mut state = rules_state();
    state
        .inbox()
        .append(&mail("Spam <spam@bad.example>", "Win", "Click"), &[]);
    state
        .inbox()
        .append(&mail("Cron <root@localhost>", "Backup done", "ok"), &[]);
    let env = env(state).await;
    env.sync().await;
    // A sender without a domain can't be blocked: nothing is done.
    let cron = env.id_of("INBOX", "Backup done").await;
    let refused = env.client.block_sender(cron).await;
    assert!(
        matches!(refused, Err(Error::InvalidInput(_))),
        "{refused:?}"
    );
    assert!(env.client.blocked_senders().await.unwrap().is_empty());
    assert_eq!(env.subjects("Junk").await, Vec::<String>::new());
    let win = env.id_of("INBOX", "Win").await;
    env.client.block_sender(win).await.unwrap();
    let blocked = env.client.blocked_senders().await.unwrap();
    assert_eq!(blocked[0].address, "spam@bad.example");
    assert_eq!(env.subjects("Junk").await, ["Win"]);
    env.replay().await;
    assert_eq!(env.on_server("Junk"), ["Win"]);
    assert!(
        env.client
            .unblock_address("SPAM@bad.example".into())
            .await
            .unwrap()
    );
    assert!(env.client.blocked_senders().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn gmail_rules_label_and_archive() {
    let mut state = ServerState::gmail("alice", "pw");
    state.mailboxes.push(FakeMailbox::new("Shopping"));
    let env = env(state).await;
    env.sync().await;
    let shopping = env.folder("Shopping").await.id;
    env.client
        .create_rule(
            env.account,
            rule(
                |c| c.has_words = "coupon".into(),
                |a| (a.folder, a.archive) = (Some(shopping), true),
            ),
        )
        .await
        .unwrap();
    {
        let mut st = env.fake.state();
        let all = st.all_mail();
        let deal = all.append(&mail("deals@shop.example", "Deal", "Your coupon"), &[]);
        all.set_labels(deal, &["\\Inbox"]);
        let hi = all.append(&mail("bob@example.com", "Hi", "Hello"), &[]);
        all.set_labels(hi, &["\\Inbox"]);
    }
    env.sync().await;
    assert_eq!(env.subjects("INBOX").await, ["Hi"]);
    assert_eq!(env.subjects("Shopping").await, ["Deal"]);
    assert_eq!(env.subjects(ALL_MAIL).await.len(), 2);
    let labels: Vec<Vec<String>> = {
        let st = env.fake.state();
        let all = st.mailboxes.iter().find(|m| m.name == ALL_MAIL).unwrap();
        all.messages.iter().map(|m| m.labels.clone()).collect()
    };
    assert_eq!(labels[0], ["Shopping"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn rules_apply_to_inbox_as_the_server_has_it() {
    let mut state = ServerState::gmail("alice", "pw");
    let all = state.all_mail();
    let deal = all.append(&mail("deals@shop.example", "Deal", "Buy"), &[]);
    all.set_labels(deal, &["\\Inbox"]);
    let env = env(state).await;
    env.sync().await;
    assert_eq!(env.subjects("INBOX").await, ["Deal"]);
    let c = &env.client;
    let to_trash = rule(|c| c.from = "shop.example".into(), |a| a.trash = true);
    let rule = c.create_rule(env.account, to_trash).await.unwrap();
    // Archived on a phone since: still in INBOX here, but All Mail keeps its UID, so
    // trashing it there would trash what the user kept.
    env.fake.state().all_mail().set_labels(deal, &[]);
    // Not while the server won't show it: the view here is as old as it was.
    env.fake.state().faults.refuse_open = Some(ALL_MAIL.into());
    let refused = c.apply_rule(rule.id).await;
    assert!(
        matches!(refused, Err(Error::FolderNotSynced { .. })),
        "{refused:?}"
    );
    let draft = c
        .draft_rule(env.account, rule.spec.clone(), "agent".into(), None)
        .await
        .unwrap();
    let activated = c.activate_rule(draft.id, draft.revision, None, true).await;
    assert!(activated.is_err());
    assert_eq!(c.rule(draft.id).await.unwrap().state, RuleState::Draft);
    env.fake.state().faults.refuse_open = None;
    let applied = c.apply_rule(rule.id).await.unwrap();
    assert_eq!(applied.messages, 0);
    env.replay().await;
    assert!(env.on_server("[Gmail]/Trash").is_empty());
    assert_eq!(env.on_server(ALL_MAIL), ["Deal"]);
    assert!(env.subjects("INBOX").await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn mail_arriving_as_a_rule_is_applied_is_sorted_on_the_server_too() {
    let env = env(rules_state()).await;
    env.sync().await;
    let shopping = env.folder("Shopping").await.id;
    let c = &env.client;
    let to_shopping = rule(
        |c| c.from = "shop.example".into(),
        |a| a.folder = Some(shopping),
    );
    let rule = c.create_rule(env.account, to_shopping).await.unwrap();
    env.fake
        .state()
        .inbox()
        .append(&mail("deals@shop.example", "Deals", "Buy"), &[]);
    // The sync first sorts it as it arrives, which leaves nothing for applying the rule:
    // no replay is asked for, so that sync makes the move itself.
    let applied = c.apply_rule(rule.id).await.unwrap();
    assert_eq!(applied.messages, 0);
    assert_eq!(env.on_server("Shopping"), ["Deals"]);
    assert_eq!(env.on_server("INBOX"), ["one"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn syncing_gmail_trash_makes_what_rules_did_in_all_mail() {
    let env = env(ServerState::gmail("alice", "pw")).await;
    env.sync().await;
    let c = &env.client;
    let archive = rule(|c| c.from = "shop.example".into(), |a| a.archive = true);
    c.create_rule(env.account, archive).await.unwrap();
    {
        let mut st = env.fake.state();
        let all = st.all_mail();
        let deal = all.append(&mail("deals@shop.example", "Deal", "Buy"), &[]);
        all.set_labels(deal, &["\\Inbox"]);
    }
    // Trash's sync is of All Mail too, where the rule archives the mail as it arrives.
    let trash = env.folder("[Gmail]/Trash").await.id;
    c.sync_folder(trash, Duration::ZERO).await.unwrap();
    assert!(env.subjects("INBOX").await.is_empty());
    let labels = env.fake.state().all_mail().messages[0].labels.clone();
    assert!(labels.is_empty(), "{labels:?}");
}
