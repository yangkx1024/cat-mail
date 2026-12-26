//! Tests syncing drafts to the fake IMAP server's Drafts folder (uploads, replacements,
//! deletions, lost/refused `APPEND`s, `UIDVALIDITY` resets, and settled background
//! uploads) as well as replies and forwards that quote originals and copy attachments or
//! inline images.

mod common;

use std::time::Duration;

use catmail_core::{
    Draft, DraftBody, DraftChanges, DraftContent, DraftId, ErrorKind, Forwarding,
    MailClientBuilder, MessageId, QuoteHead, ReplayReport, SyncSchedule,
};
use catmail_testkit::{FakeMailbox, ServerState, SmtpState};
use common::{
    Env, NETEASE_OVER_LIMIT, addr, drain, env, env_built, eventually, large_message, sparse,
    synced_env, to_bob,
};
use mail_parser::MessageParser;
use tokio::sync::Semaphore;

fn content(subject: &str) -> DraftContent {
    DraftContent {
        bcc: vec![addr("dave@example.com")],
        ..to_bob(subject, "draft text")
    }
}

/// INBOX, Drafts and Sent.
fn state() -> ServerState {
    let mut state = ServerState::new("alice", "pw");
    state.inbox().append_simple("hello");
    state
        .mailboxes
        .push(FakeMailbox::new("Drafts").with_attribute("\\Drafts"));
    state
        .mailboxes
        .push(FakeMailbox::new("Sent").with_attribute("\\Sent"));
    state
}

impl Env {
    async fn draft(&self, subject: &str) -> DraftId {
        self.new_draft(content(subject)).await
    }

    fn server_drafts(&self) -> Vec<(String, Vec<String>)> {
        drafts_on(&self.fake)
    }

    fn appends(&self) -> usize {
        self.fake.state().received("APPEND")
    }

    async fn on_server(&self, id: DraftId) -> bool {
        self.client.get_draft(id).await.unwrap().unwrap().on_server
    }
}

/// (subject, flags) of the messages in `fake`'s Drafts folder.
fn drafts_on(fake: &catmail_testkit::FakeImap) -> Vec<(String, Vec<String>)> {
    let mut state = fake.state();
    state
        .mailbox_mut("Drafts")
        .messages
        .iter()
        .map(|m| {
            let parsed = MessageParser::new().parse(&m.raw).unwrap();
            (
                parsed.subject().unwrap_or_default().to_owned(),
                m.flags.clone(),
            )
        })
        .collect()
}

fn subjects(drafts: &[(String, Vec<String>)]) -> Vec<&str> {
    drafts.iter().map(|(s, _)| s.as_str()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn server_drafts_from_other_clients_are_listed_without_local_copies() {
    let mut state = state();
    state
        .mailbox_mut("Drafts")
        .append_text("From phone", "Written elsewhere\r\n");
    let env = synced_env(state).await;
    assert_eq!(
        env.drafts_listed().await,
        (vec![], vec!["From phone".into()])
    );

    let id = env.draft("Local").await;
    env.replay().await;
    env.client.sync_account(env.account).await.unwrap();
    // The uploaded copy is shown by its editable local row, not listed again as a message.
    assert!(env.on_server(id).await);
    assert_eq!(env.messages("Drafts").await.len(), 2);
    let both = (vec!["Local".into()], vec!["From phone".into()]);
    assert_eq!(env.drafts_listed().await, both);
    let overview = env.client.overview().await.unwrap();
    assert_eq!((overview[0].drafts, overview[0].server_drafts), (1, 1));
}

/// The copy outlives its draft until the next upload pass, which offline may be long.
#[tokio::test(flavor = "multi_thread")]
async fn a_draft_deleted_or_sent_is_not_listed_as_another_clients() {
    let env = synced_env(state()).await;
    let deleted = env.draft("deleted").await;
    let sent = env.draft("sent").await;
    env.replay().await;
    env.client.sync_account(env.account).await.unwrap();
    assert_eq!(env.messages("Drafts").await.len(), 2);

    env.client.delete_draft(deleted).await.unwrap();
    assert_eq!(env.drafts_listed().await, (vec!["sent".into()], vec![]));

    env.client.send_draft(sent).await.unwrap();
    assert_eq!(env.drafts_listed().await, (vec![], vec![]), "being sent");
    env.flush().await;
    assert_eq!(env.drafts_listed().await, (vec![], vec![]));
    assert_eq!(env.messages("Drafts").await.len(), 2, "not deleted yet");

    env.replay().await;
    assert_eq!(env.drafts_listed().await, (vec![], vec![]));
    assert!(env.messages("Drafts").await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn each_change_replaces_the_copy_on_the_server() {
    let env = synced_env(state()).await;
    let id = env.draft("one").await;
    assert!(!env.on_server(id).await);

    let report = env.replay().await;
    assert_eq!((report.drafts_uploaded, report.drafts_failed), (1, 0));
    let drafts = env.server_drafts();
    assert_eq!(subjects(&drafts), ["one"]);
    assert!(
        drafts[0].1.contains(&"\\Draft".into()) && drafts[0].1.contains(&"\\Seen".into()),
        "{drafts:?}"
    );
    let raw = env.fake.state().mailbox_mut("Drafts").messages[0]
        .raw
        .clone();
    let parsed = MessageParser::new().parse(&raw).unwrap();
    assert_eq!(
        parsed.bcc().and_then(|b| b.first()?.address()),
        Some("dave@example.com"),
        "a draft keeps its Bcc"
    );
    assert!(env.on_server(id).await);

    // Nothing changed: nothing to do, no connection needed.
    let connections = env.fake.state().connections;
    assert_eq!(env.replay().await, ReplayReport::default());
    assert_eq!(env.fake.state().connections, connections);

    env.edit(id, content("two")).await.unwrap();
    assert!(!env.on_server(id).await);
    env.replay().await;
    assert_eq!(
        subjects(&env.server_drafts()),
        ["two"],
        "the old copy is gone"
    );

    // Synced, the copy is a message of the Drafts folder like any other, and the next
    // change deletes its row too.
    env.client.sync_account(env.account).await.unwrap();
    assert_eq!(env.messages("Drafts").await.len(), 1);
    env.client
        .attach_file(id, env.dir.path().join("catmail.db"))
        .await
        .unwrap();
    env.replay().await;
    assert!(env.messages("Drafts").await.is_empty());
    assert_eq!(subjects(&env.server_drafts()), ["two"]);
    assert_eq!(env.appends(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_or_sending_a_draft_deletes_its_copy() {
    let env = synced_env(state()).await;
    let deleted = env.draft("deleted").await;
    let sent = env.draft("sent").await;
    env.replay().await;
    assert_eq!(env.server_drafts().len(), 2);

    env.client.delete_draft(deleted).await.unwrap();
    env.replay().await;
    assert_eq!(subjects(&env.server_drafts()), ["sent"]);

    env.client.send_draft(sent).await.unwrap();
    // Not uploaded again while it is being sent.
    env.replay().await;
    assert_eq!(subjects(&env.server_drafts()), ["sent"]);
    env.client.flush_outbox(env.account).await.unwrap();
    env.replay().await;
    assert!(env.server_drafts().is_empty());
    assert_eq!(env.smtp.state().received.len(), 1);
    let sent_folder = env.fake.state().mailbox_mut("Sent").messages.len();
    assert_eq!(sent_folder, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn every_accounts_drafts_are_listed_together_newest_first() {
    let env = synced_env(state()).await;
    let bobs = ServerState::new("bob", "pw");
    let (_other, bob) = env.add_fake_account(bobs, "bob@example.org").await;
    let first = env.draft("one").await;
    let second = env.draft("two").await;
    // The older draft goes to the other account.
    let senders = env.client.draft_senders(first).await.unwrap();
    env.client
        .update_draft(first, DraftChanges::all(senders[1].id, content("one")))
        .await
        .unwrap();
    let drafts = env.client.list_drafts(None).await.unwrap();
    let newest_first = drafts.is_sorted_by_key(|d| std::cmp::Reverse((d.updated_at, d.id)));
    assert!(newest_first, "{drafts:?}");
    let mut listed: Vec<_> = drafts.iter().map(|d| (d.id, d.account_id)).collect();
    listed.sort_by_key(|(id, _)| id.0);
    assert_eq!(listed, [(first, bob), (second, env.account)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn every_accounts_server_drafts_are_listed_together() {
    let with_draft = |user, subject: &str| {
        let mut state = ServerState::new(user, "pw");
        let mut drafts = FakeMailbox::new("Drafts").with_attribute("\\Drafts");
        drafts.append_simple(subject);
        state.mailboxes.push(drafts);
        state
    };
    let env = synced_env(with_draft("alice", "alice's")).await;
    let bobs = with_draft("bob", "bob's");
    let (_other, bob) = env.add_fake_account(bobs, "bob@example.org").await;
    let listed = async |account| {
        let drafts = env.client.list_server_drafts(account).await.unwrap();
        let mut subjects: Vec<_> = drafts.into_iter().filter_map(|m| m.subject).collect();
        subjects.sort();
        subjects
    };
    assert_eq!(listed(Some(bob)).await, ["bob's"]);
    assert_eq!(listed(None).await, ["alice's", "bob's"]);
}

/// Sent as another account's identity, a new message moves to that account, its copy
/// with it.
#[tokio::test(flavor = "multi_thread")]
async fn a_draft_sent_from_another_account_moves_there() {
    let env = synced_env(state()).await;
    let mut bobs = ServerState::new("bob", "pw");
    bobs.inbox().append_simple("hi");
    bobs.mailboxes
        .push(FakeMailbox::new("Drafts").with_attribute("\\Drafts"));
    let (other, bob) = env.add_fake_account(bobs, "bob@example.org").await;
    let id = env.draft("one").await;
    env.replay().await;
    assert_eq!(subjects(&env.server_drafts()), ["one"]);

    let senders = env.client.draft_senders(id).await.unwrap();
    let accounts: Vec<_> = senders.iter().map(|i| i.account_id).collect();
    assert_eq!(accounts, [env.account, bob]);
    let mut events = env.client.subscribe();
    let moved = env
        .client
        .update_draft(id, DraftChanges::all(senders[1].id, content("two")))
        .await
        .unwrap();
    assert_eq!((moved.account_id, moved.identity), (bob, senders[1].id));
    let changed: Vec<_> = common::drain(&mut events)
        .into_iter()
        .filter(|e| matches!(e, catmail_core::Event::DraftsChanged { .. }))
        .collect();
    assert!(
        changed.contains(&catmail_core::Event::DraftsChanged {
            account: env.account
        }) && changed.contains(&catmail_core::Event::DraftsChanged { account: bob }),
        "{changed:?}"
    );
    assert!(
        env.client
            .list_drafts(Some(env.account))
            .await
            .unwrap()
            .is_empty()
    );

    env.replay().await;
    assert!(
        env.server_drafts().is_empty(),
        "gone from the first account"
    );
    env.client.replay_pending(bob).await.unwrap();
    assert_eq!(subjects(&drafts_on(&other)), ["two"]);
}

/// Partial updates (for example, from an agent or `draft edit`) must preserve fields
/// untouched by the patch so concurrent editor saves are not overwritten.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_to_some_parts_keeps_what_was_saved_meanwhile() {
    let env = env_unsynced().await;
    let id = env.draft("one").await;
    let read = env.client.get_draft(id).await.unwrap().unwrap();
    // Simulate the editor saving user typing.
    let typed = DraftContent {
        body: DraftBody::plain("typed meanwhile"),
        ..content("one")
    };
    env.client
        .update_draft(id, DraftChanges::all(read.identity, typed))
        .await
        .unwrap();

    // Apply a partial subject patch based on the earlier read.
    let subject = DraftChanges {
        subject: Some("two".into()),
        ..Default::default()
    };
    let draft = env.client.update_draft(id, subject).await.unwrap();
    assert_eq!(draft.content.subject, "two");
    assert_eq!(draft.content.body.text, "typed meanwhile");
    assert_eq!(draft.content.to, read.content.to);
    assert_eq!(draft.identity, read.identity);

    // An invalid address rejects the entire update atomically.
    let bad = DraftChanges {
        body: Some(DraftBody::plain("lost")),
        cc: Some(vec![addr("not an address")]),
        ..Default::default()
    };
    let err = env.client.update_draft(id, bad).await.unwrap_err();
    assert_eq!(err.kind(), catmail_core::ErrorKind::Invalid, "{err:?}");
    let draft = env.client.get_draft(id).await.unwrap().unwrap();
    assert_eq!(draft.content.body.text, "typed meanwhile");
    let gone = env
        .client
        .update_draft(DraftId(999), DraftChanges::default())
        .await;
    assert!(matches!(gone, Err(catmail_core::Error::DraftNotFound(_))));
}

/// Rejects external edits while a draft is open in an editor so an agent cannot silently
/// alter what the user is about to send.
#[tokio::test(flavor = "multi_thread")]
async fn a_draft_open_in_an_editor_is_changed_only_by_it() {
    let env = env_unsynced().await;
    let id = env.draft("one").await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("notes.txt");
    std::fs::write(&file, "notes").unwrap();
    let kept = env.client.attach_file(id, &file).await.unwrap();

    let (editor, mark, read) = env.client.edit_draft(id).await.unwrap();
    assert_eq!((read.id, editor.draft()), (id, id));
    let subject = |s: &str| DraftChanges {
        subject: Some(s.into()),
        ..Default::default()
    };
    let refused = [
        env.client.update_draft(id, subject("two")).await.map(drop),
        env.client.attach_file(id, &file).await.map(drop),
        env.client.remove_draft_attachment(kept.id).await.map(drop),
    ];
    for result in refused {
        let err = result.unwrap_err();
        assert_eq!(err.kind(), catmail_core::ErrorKind::Conflict, "{err:?}");
        assert!(err.to_string().contains("open in the app"), "{err}");
    }
    let draft = env.client.get_draft(id).await.unwrap().unwrap();
    assert_eq!(draft.content.subject, "one");
    assert_eq!(draft.attachments.len(), 1, "the removal was rolled back");

    // The editor's own mutations succeed, and only for the draft it holds open.
    editor.update(subject("by the editor")).await.unwrap();
    let added = editor.attach_file(&file).await.unwrap();
    editor.remove_attachment(added.id).await.unwrap();
    let other = env.draft("other").await;
    let (in_other, _other_mark, _) = env.client.edit_draft(other).await.unwrap();
    let added = in_other.attach_file(&file).await.unwrap();
    assert!(editor.remove_attachment(added.id).await.is_err());

    // Overlapping edit marks (such as one window closing as another opens) keep the lock.
    let (_, second, _) = env.client.edit_draft(id).await.unwrap();
    drop(mark);
    assert!(env.client.update_draft(id, subject("x")).await.is_err());
    drop(second);
    let draft = env.client.update_draft(id, subject("two")).await.unwrap();
    assert_eq!(draft.content.subject, "two");
    let missing = env.client.edit_draft(DraftId(999)).await;
    assert!(matches!(
        missing,
        Err(catmail_core::Error::DraftNotFound(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_append_answer_leaves_one_copy() {
    for uidplus in [true, false] {
        let mut state = state();
        state.faults.uidplus = uidplus;
        let env = synced_env(state).await;
        let id = env.draft("one").await;
        env.replay().await;
        if !uidplus {
            // Found by its Message-ID instead.
            assert!(env.on_server(id).await);
        }

        // Server stores the draft, then drops the connection before responding. Replay
        // retries on a fresh connection and locates the uploaded copy on the server.
        env.edit(id, content("two")).await.unwrap();
        env.fake.state().faults.drop_after_append = true;
        let start = env.fake.state().log.len();
        let report = env.replay().await;
        assert_eq!(report.drafts_uploaded, 0, "nothing uploaded again");
        assert!(
            env.commands_since(start)
                .iter()
                .any(|c| c.starts_with("UID SEARCH HEADER Message-ID")),
            "uidplus: {uidplus}"
        );
        assert_eq!(
            subjects(&env.server_drafts()),
            ["two"],
            "uidplus: {uidplus}"
        );
        assert!(env.on_server(id).await);
        assert_eq!(env.appends(), 2);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_draft_edited_before_its_lost_upload_is_settled_keeps_the_latest() {
    let env = synced_env(state()).await;
    let id = env.draft("one").await;
    env.replay().await;

    // "two" is stored, the answer lost, and the replay gives up: it can't log in again.
    env.edit(id, content("two")).await.unwrap();
    {
        let mut state = env.fake.state();
        state.faults.drop_after_append = true;
        state.faults.reject_login = true;
    }
    assert!(
        env.client
            .replay_pending(env.account)
            .await
            .unwrap()
            .error
            .is_some()
    );
    assert_eq!(subjects(&env.server_drafts()), ["one", "two"]);

    env.edit(id, content("three")).await.unwrap();
    env.fake.state().faults.reject_login = false;
    let report = env.replay().await;
    assert_eq!((report.drafts_uploaded, report.drafts_failed), (1, 0));
    assert_eq!(subjects(&env.server_drafts()), ["three"]);
    assert!(env.on_server(id).await);
    assert_eq!(env.appends(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_draft_deleted_before_its_lost_upload_is_settled_leaves_nothing() {
    let mut state = state();
    state.faults.drop_after_append = true;
    let env = synced_env(state).await;
    let id = env.draft("one").await;
    assert!(
        env.client
            .replay_pending(env.account)
            .await
            .unwrap()
            .error
            .is_some()
    );
    env.client.delete_draft(id).await.unwrap();
    env.replay().await;
    assert!(env.server_drafts().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_uploads_are_reported_and_tried_again() {
    let mut state = state();
    state.faults.reject_appends = 1;
    let env = synced_env(state).await;
    let id = env.draft("one").await;

    let report = env.replay().await;
    assert_eq!((report.drafts_uploaded, report.drafts_failed), (0, 1));
    let draft = env.client.get_draft(id).await.unwrap().unwrap();
    assert!(
        draft.upload_error.as_deref().unwrap().contains("Quota"),
        "{draft:?}"
    );
    assert!(env.server_drafts().is_empty());

    let report = env.replay().await;
    assert_eq!((report.drafts_uploaded, report.drafts_failed), (1, 0));
    let draft = env.client.get_draft(id).await.unwrap().unwrap();
    assert!(draft.on_server && draft.upload_error.is_none());
}

/// Counts a refused upload even if the connection drops afterward, unless replay retries
/// on a fresh connection and succeeds.
#[tokio::test(flavor = "multi_thread")]
async fn refused_uploads_before_a_lost_connection_are_reported() {
    for retried in [true, false] {
        let env = synced_env(state()).await;
        let hello = env.id_of("INBOX", "hello").await;
        let flag = |flags| env.client.set_flags(vec![hello], flags, Default::default());
        // Warm the connection pool with an idle session.
        flag(catmail_core::Flags::SEEN).await.unwrap();
        env.replay().await;
        let id = env.draft("one").await;
        flag(catmail_core::Flags::FLAGGED).await.unwrap();
        {
            let mut state = env.fake.state();
            state.faults.reject_appends = 1;
            state.faults.drop_before_change = true;
            if !retried {
                // Drop the pooled session so replay uses a fresh connection on the first try
                // and does not retry a second time.
                state.drop_open_connections();
            }
        }

        let report = env.replay().await;
        let counts = (report.drafts_uploaded, report.drafts_failed, report.applied);
        let expected = if retried { (1, 0, 1) } else { (0, 1, 0) };
        assert_eq!(counts, expected, "retried: {retried}");
        assert_eq!(
            report.error.map(|e| e.transient),
            (!retried).then_some(true)
        );
        assert_eq!(env.on_server(id).await, retried);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_drafts_folder_drafts_stay_local() {
    let env = synced_env(ServerState::new("alice", "pw")).await;
    let id = env.draft("one").await;
    let connections = env.fake.state().connections;
    assert_eq!(env.replay().await, ReplayReport::default());
    assert_eq!(env.fake.state().connections, connections);
    assert!(!env.on_server(id).await);

    // Unsynced, the account knows of no Drafts folder yet either.
    let env = env_unsynced().await;
    let id = env.draft("one").await;
    env.replay().await;
    assert!(!env.on_server(id).await);
    env.client.sync_account(env.account).await.unwrap();
    assert!(env.on_server(id).await, "the sync uploads it");
    assert_eq!(env.server_drafts().len(), 1);
}

async fn env_unsynced() -> Env {
    env(state()).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rebuilt_drafts_folder_keeps_one_copy() {
    let env = synced_env(state()).await;
    let id = env.draft("one").await;
    env.replay().await;
    env.fake.state().mailbox_mut("Drafts").reset_uidvalidity(99);

    // The sync finds the copy under its new UID rather than uploading another.
    env.client.sync_account(env.account).await.unwrap();
    assert!(!env.on_server(id).await);
    env.replay().await;
    assert!(env.on_server(id).await);
    assert_eq!(subjects(&env.server_drafts()), ["one"]);
    assert_eq!(env.appends(), 1);

    env.edit(id, content("two")).await.unwrap();
    env.replay().await;
    assert_eq!(subjects(&env.server_drafts()), ["two"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn background_sync_uploads_changes() {
    let env = env_built(
        state(),
        SmtpState::new("alice", "pw"),
        background(Duration::ZERO),
    )
    .await;
    let id = env.draft("one").await;
    eventually("the draft on the server", async || {
        subjects(&env.server_drafts()) == ["one"]
    })
    .await;
    env.edit(id, content("two")).await.unwrap();
    eventually("the new version alone", async || {
        subjects(&env.server_drafts()) == ["two"]
    })
    .await;
    env.client.delete_draft(id).await.unwrap();
    eventually("no copy", async || env.server_drafts().is_empty()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_refused_before_its_message_doesnt_stop_the_sync() {
    // As Dovecot does when it can't store anything: NO instead of asking for the message,
    // which leaves that connection unusable.
    let mut state = state();
    state.faults.reject_append_literal = true;
    let env = synced_env(state).await;
    let id = env.draft("one").await;
    env.fake.state().inbox().append_simple("new mail");

    env.client.sync_account(env.account).await.unwrap();
    assert!(
        env.messages("INBOX")
            .await
            .iter()
            .any(|(subject, _)| subject == "new mail")
    );
    let draft = env.client.get_draft(id).await.unwrap().unwrap();
    assert!(
        draft.upload_error.is_some() && !draft.on_server,
        "{draft:?}"
    );
    assert!(env.server_drafts().is_empty());

    // Changes to messages still reach the server, on a new connection.
    let hello = env.id_of("INBOX", "hello").await;
    env.client
        .set_flags(
            vec![hello],
            catmail_core::Flags::FLAGGED,
            Default::default(),
        )
        .await
        .unwrap();
    let report = env.replay().await;
    assert_eq!((report.applied, report.drafts_failed), (1, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_append_answer_not_read_in_full_is_still_settled() {
    let mut state = state();
    state.faults.garble_append = true;
    let env = synced_env(state).await;
    let id = env.draft("one").await;
    let report = env.replay().await;
    assert_eq!((report.drafts_uploaded, report.drafts_failed), (1, 0));
    assert!(env.on_server(id).await);

    // So the next change replaces that copy rather than leaving it behind.
    env.edit(id, content("two")).await.unwrap();
    env.replay().await;
    assert_eq!(subjects(&env.server_drafts()), ["two"]);
    assert_eq!(env.appends(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_replaced_or_deleted_before_a_rebuild_is_synced_goes() {
    for delete in [false, true] {
        let env = synced_env(state()).await;
        let id = env.draft("one").await;
        env.replay().await;
        // Rebuilt on the server, and changed here before any sync saw that.
        env.fake.state().mailbox_mut("Drafts").reset_uidvalidity(99);
        if delete {
            env.client.delete_draft(id).await.unwrap();
        } else {
            env.edit(id, content("two")).await.unwrap();
        }
        env.replay().await;
        env.client.sync_account(env.account).await.unwrap();
        env.replay().await;
        let expected: &[&str] = if delete { &[] } else { &["two"] };
        assert_eq!(subjects(&env.server_drafts()), expected, "delete: {delete}");
        assert!(
            env.client
                .list_pending(Some(env.account))
                .await
                .unwrap()
                .is_empty(),
            "no conflicts left"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_quoting_a_nul_doesnt_stop_the_sync() {
    // A NUL can't go into an APPEND. Quoted from a message that has one (`=00`), it
    // would fail the draft's upload, and with it every sync of the account.
    let mut state = state();
    state.inbox().append(
        b"From: carol@example.com\r\nSubject: odd\r\nMessage-ID: <odd@example.com>\r\n\
          Content-Type: text/plain\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n\
          before=00after\r\n",
        &[],
    );
    let env = synced_env(state).await;
    let odd = env.id_of("INBOX", "odd").await;
    let draft = env
        .client
        .reply(odd, false, None, String::new(), Vec::new())
        .await
        .unwrap();
    assert!(
        draft.content.text_as_sent().contains("beforeafter"),
        "{draft:?}"
    );

    let report = env.replay().await;
    assert_eq!((report.drafts_uploaded, report.drafts_failed), (1, 0));
    assert!(env.on_server(draft.id).await);
    env.client.sync_account(env.account).await.unwrap();

    // Nor can it be typed in.
    let mut nul = content("nul\0subject");
    nul.body.text = "a\0b".into();
    let draft = env
        .client
        .create_draft(env.account, None, nul, Vec::new())
        .await
        .unwrap();
    assert_eq!(
        (
            draft.content.subject.as_str(),
            draft.content.body.text.as_str()
        ),
        ("nulsubject", "ab")
    );
}

/// Text and HTML showing an inline image, and a PDF attached.
const REPORT: &[u8] = b"From: Zhang <zhang@example.com>\r\n\
    To: alice@example.com\r\n\
    Subject: Report\r\n\
    Date: Sat, 17 Oct 2026 09:30:00 +0800\r\n\
    MIME-Version: 1.0\r\n\
    Content-Type: multipart/mixed; boundary=\"outer\"\r\n\r\n\
    --outer\r\n\
    Content-Type: multipart/related; boundary=\"rel\"\r\n\r\n\
    --rel\r\n\
    Content-Type: multipart/alternative; boundary=\"alt\"\r\n\r\n\
    --alt\r\n\
    Content-Type: text/plain\r\n\r\n\
    See the report.\r\n\
    --alt\r\n\
    Content-Type: text/html\r\n\r\n\
    <p>See the report.<img src=\"cid:logo@x\"></p>\r\n\
    --alt--\r\n\
    --rel\r\n\
    Content-Type: image/png\r\n\
    Content-ID: <logo@x>\r\n\
    Content-Transfer-Encoding: base64\r\n\r\n\
    iVBORw0KGgo=\r\n\
    --rel--\r\n\
    --outer\r\n\
    Content-Type: application/pdf; name=\"report.pdf\"\r\n\
    Content-Disposition: attachment; filename=\"report.pdf\"\r\n\
    Content-Transfer-Encoding: base64\r\n\r\n\
    JVBERi0xLjQK\r\n\
    --outer--\r\n";

/// The Content-ID of the draft's one image, its filename and size.
fn image_of(draft: &Draft) -> (&str, &str, u64) {
    let images: Vec<_> = draft.attachments.iter().filter(|a| a.in_text()).collect();
    assert_eq!(images.len(), 1, "{:?}", draft.attachments);
    let image = images[0];
    (
        image.content_id.as_deref().unwrap(),
        image.filename.as_str(),
        image.size,
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_forward_carries_the_message_its_attachments_and_images() {
    let mut state = state();
    state.inbox().append(REPORT, &[]);
    let env = synced_env(state).await;
    let id = env.id_of("INBOX", "Report").await;
    assert!(
        env.client
            .get_message(id)
            .await
            .unwrap()
            .unwrap()
            .body
            .is_none()
    );

    let draft = env
        .client
        .forward(id, None, Forwarding::default(), Vec::new())
        .await
        .unwrap();
    assert_eq!(draft.content.subject, "Fwd: Report");
    assert!(draft.content.recipients().next().is_none());
    assert!(draft.in_reply_to.is_none() && draft.references.is_empty());
    assert_eq!(draft.content.body, DraftBody::default());
    let text = draft.content.text_as_sent();
    assert!(
        text.starts_with(
            "---------- Forwarded message ---------\nFrom: Zhang <zhang@example.com>\nDate: 2026-"
        ),
        "{text:?}"
    );
    assert!(
        text.ends_with("Subject: Report\nTo: alice@example.com\n\nSee the report.\n"),
        "{text:?}"
    );
    let files: Vec<_> = draft
        .attachments
        .iter()
        .filter(|a| !a.in_text())
        .map(|a| (a.filename.as_str(), a.mime_type.as_str(), a.size))
        .collect();
    assert_eq!(files, [("report.pdf", "application/pdf", 9)]);
    // The image, under a Content-ID of the draft's.
    let (cid, filename, size) = image_of(&draft);
    assert_eq!((filename, size), ("image", 8));
    let quote = draft.content.quote.as_ref().unwrap();
    assert!(matches!(quote.head, QuoteHead::Forward(_)));
    let html = quote.html.as_deref().unwrap();
    assert!(
        html.contains(&format!(r#"<img src="cid:{cid}">"#)),
        "{html}"
    );
    assert_eq!(
        env.client.list_drafts(Some(env.account)).await.unwrap(),
        [(&draft).into()]
    );

    // As it goes out: the copy on the server is built like the message sent.
    env.replay().await;
    let raw = env.fake.state().mailbox_mut("Drafts").messages[0]
        .raw
        .clone();
    let wire = String::from_utf8_lossy(&raw);
    assert!(wire.contains(&format!("Content-ID: <{cid}>")), "{wire}");
    let parsed = MessageParser::new().parse(&raw).unwrap();
    assert!(
        parsed.body_html(0).unwrap().contains("See the report."),
        "{wire}"
    );
    let pdf = parsed
        .attachments()
        .find(|a| a.attachment_name() == Some("report.pdf"))
        .unwrap();
    assert_eq!(&*pdf.decoded(), b"%PDF-1.4\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_quote_taken_out_takes_its_images() {
    let mut state = state();
    state.inbox().append(REPORT, &[]);
    let env = synced_env(state).await;
    let id = env.id_of("INBOX", "Report").await;
    let reply = |text: &str| env.client.reply(id, false, None, text.into(), Vec::new());

    // Editor keeps removed-quote images until `drop_unshown_images` so undo can restore them.
    let draft = reply("").await.unwrap();
    let (editor, mark, read) = env.client.edit_draft(draft.id).await.unwrap();
    let changes = DraftChanges {
        quote: Some(None),
        ..DraftChanges::all(read.identity, read.content)
    };
    editor.update(changes).await.unwrap();
    image_of(&env.client.get_draft(draft.id).await.unwrap().unwrap());
    editor.drop_unshown_images().await.unwrap();
    let draft = env.client.get_draft(draft.id).await.unwrap().unwrap();
    assert!(draft.attachments.is_empty(), "{:?}", draft.attachments);
    drop(mark);

    // Direct updates drop unreferenced images immediately, while plain text edits keep the quote.
    let draft = reply("").await.unwrap();
    let changes = DraftChanges {
        body: Some(DraftBody::plain("Thanks")),
        ..Default::default()
    };
    let draft = env.client.update_draft(draft.id, changes).await.unwrap();
    assert!(draft.content.quote.is_some());
    image_of(&draft);
    let changes = DraftChanges {
        quote: Some(None),
        ..Default::default()
    };
    let draft = env.client.update_draft(draft.id, changes).await.unwrap();
    assert_eq!(draft.content.text_as_sent(), "Thanks");
    assert!(draft.attachments.is_empty(), "{:?}", draft.attachments);
}

#[tokio::test(flavor = "multi_thread")]
async fn files_asked_for_come_before_the_quoted_images() {
    // Default attachment size limit before connecting to a server.
    const LIMIT: u64 = 25 * 1024 * 1024;
    let mut state = state();
    state.inbox().append(REPORT, &[]);
    let env = synced_env(state).await;
    let id = env.id_of("INBOX", "Report").await;
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str, size: u64| sparse(dir.path(), name, size).into();
    let names = |draft: &Draft| -> Vec<String> {
        draft
            .attachments
            .iter()
            .map(|a| a.filename.clone())
            .collect()
    };

    // The explicit file fits alone, leaving no room for the 8-byte quoted image, which is omitted.
    let draft = env
        .client
        .reply(
            id,
            false,
            None,
            String::new(),
            vec![file("most.bin", LIMIT - 4)],
        )
        .await
        .unwrap();
    assert_eq!(names(&draft), ["most.bin"]);
    // A forward's original attachment (9 bytes) is kept alongside the explicit file.
    let draft = env
        .client
        .forward(
            id,
            None,
            Forwarding::default(),
            vec![file("rest.bin", LIMIT - 13)],
        )
        .await
        .unwrap();
    assert_eq!(names(&draft), ["report.pdf", "rest.bin"]);
}

/// Over the whole-message limit, so its parts are fetched on their own: HTML showing an
/// inline image.
fn large_html_message() -> Vec<u8> {
    let mut raw = b"From: Bob <bob@example.com>\r\n\
        Subject: Big picture\r\n\
        Content-Type: multipart/related; boundary=\"b\"\r\n\r\n\
        --b\r\n\
        Content-Type: text/html\r\n\r\n\
        <p>Look<img src=\"cid:big@x\"></p>\r\n\
        --b\r\n\
        Content-Type: image/png\r\n\
        Content-ID: <big@x>\r\n\
        Content-Transfer-Encoding: base64\r\n\r\n"
        .to_vec();
    for _ in 0..(3 * 1024 * 1024 / 76) {
        raw.extend_from_slice(&[b'A'; 76]);
        raw.extend_from_slice(b"\r\n");
    }
    raw.extend_from_slice(b"--b--\r\n");
    raw
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_leaves_out_a_quoted_image_it_cant_have() {
    let mut state = state();
    state.inbox().append(&large_html_message(), &[]);
    let env = synced_env(state).await;
    let id = env.id_of("INBOX", "Big picture").await;
    env.client.download_message(id).await.unwrap();

    // The body is here; the image, still on the server, can't be had.
    env.fake.state().faults.nil_sections = true;
    let draft = env
        .client
        .reply(id, false, None, String::new(), Vec::new())
        .await
        .unwrap();
    assert!(draft.attachments.is_empty(), "{:?}", draft.attachments);
    let html = draft.content.quote.unwrap().html.unwrap();
    assert!(html.contains(r#"<img src="cid:big@x">"#), "{html}");

    env.fake.state().faults.nil_sections = false;
    let draft = env
        .client
        .reply(id, false, None, String::new(), Vec::new())
        .await
        .unwrap();
    let (cid, _, size) = image_of(&draft);
    assert_eq!(size, 3 * 1024 * 1024 / 76 * 57);
    let html = draft
        .content
        .quote
        .as_ref()
        .unwrap()
        .html
        .as_deref()
        .unwrap();
    assert!(
        html.contains(&format!(r#"<img src="cid:{cid}">"#)),
        "{html}"
    );
}

/// Over the whole-message limit, with two images its HTML shows (1.2, 1.3) and two
/// files (2, 3), none fetched with the body.
fn large_message_of_parts() -> Vec<u8> {
    let mut raw = b"From: Bob <bob@example.com>\r\n\
        Subject: Many parts\r\n\
        Content-Type: multipart/mixed; boundary=\"m\"\r\n\r\n\
        --m\r\n\
        Content-Type: multipart/related; boundary=\"r\"\r\n\r\n\
        --r\r\n\
        Content-Type: text/html\r\n\r\n\
        <p><img src=\"cid:a@x\"><img src=\"cid:b@x\"></p>\r\n\
        --r\r\n\
        Content-Type: image/png\r\n\
        Content-ID: <a@x>\r\n\
        Content-Transfer-Encoding: base64\r\n\r\n\
        iVBORw0KGgo=\r\n\
        --r\r\n\
        Content-Type: image/png\r\n\
        Content-ID: <b@x>\r\n\
        Content-Transfer-Encoding: base64\r\n\r\n\
        iVBORw0KGgoA\r\n\
        --r--\r\n\
        --m\r\n\
        Content-Type: text/plain; name=\"notes.txt\"\r\n\
        Content-Disposition: attachment; filename=\"notes.txt\"\r\n\r\n\
        notes\r\n\
        --m\r\n\
        Content-Type: video/mp4; name=\"clip.mp4\"\r\n\
        Content-Disposition: attachment; filename=\"clip.mp4\"\r\n\
        Content-Transfer-Encoding: base64\r\n\r\n"
        .to_vec();
    for _ in 0..(3 * 1024 * 1024 / 76) {
        raw.extend_from_slice(&[b'A'; 76]);
        raw.extend_from_slice(b"\r\n");
    }
    raw.extend_from_slice(b"--m--\r\n");
    raw
}

#[tokio::test(flavor = "multi_thread")]
async fn the_parts_an_answer_needs_are_fetched_together() {
    let mut state = state();
    state.inbox().append(&large_message_of_parts(), &[]);
    let env = synced_env(state).await;
    let id = env.id_of("INBOX", "Many parts").await;
    env.client.download_message(id).await.unwrap();
    let fetches = |env: &Env| -> Vec<String> {
        env.fake
            .state()
            .log
            .iter()
            .filter(|c| c.line.contains("BODY.PEEK[1.2]") || c.line.contains("BODY.PEEK[2]"))
            .map(|c| c.line.clone())
            .collect()
    };
    let names = |draft: &Draft| -> Vec<String> {
        draft
            .attachments
            .iter()
            .map(|a| a.filename.clone())
            .collect()
    };

    // A missing part (`NIL`) only drops that quoted image; the other image still attaches.
    env.fake.state().faults.nil_parts = vec!["1.2"];
    let draft = env
        .client
        .reply(id, false, None, String::new(), Vec::new())
        .await
        .unwrap();
    assert_eq!(names(&draft), ["image"]);
    let [fetch] = &fetches(&env)[..] else {
        panic!("{:?}", fetches(&env));
    };
    assert!(fetch.contains("BODY.PEEK[1.3]"), "one FETCH: {fetch}");

    // A missing attachment aborts creating the forward draft, while keeping any parts that
    // did download cached on the original message.
    env.fake.state().faults.nil_parts = vec!["2"];
    env.client
        .forward(id, None, Forwarding::default(), Vec::new())
        .await
        .unwrap_err();
    assert_eq!(
        env.client
            .list_drafts(Some(env.account))
            .await
            .unwrap()
            .len(),
        1
    );
    let attachments = env
        .client
        .get_message(id)
        .await
        .unwrap()
        .unwrap()
        .body
        .unwrap();
    let downloaded: Vec<_> = attachments
        .attachments
        .iter()
        .filter(|a| a.downloaded)
        .map(|a| a.filename.as_deref().unwrap_or("image"))
        .collect();
    assert_eq!(downloaded, ["image", "clip.mp4"]);

    // Retry fetches only the remaining parts: missing files first, then missing images that
    // fit in the remaining size budget.
    env.fake.state().faults.nil_parts = Vec::new();
    let before = fetches(&env).len();
    let draft = env
        .client
        .forward(id, None, Forwarding::default(), Vec::new())
        .await
        .unwrap();
    assert_eq!(names(&draft), ["notes.txt", "clip.mp4", "image", "image"]);
    let now = fetches(&env);
    let [files, images] = &now[before..] else {
        panic!("{now:?}");
    };
    assert!(files.contains("BODY.PEEK[2]") && !files.contains("BODY.PEEK[3]"));
    assert!(images.contains("BODY.PEEK[1.2]") && !images.contains("BODY.PEEK[1.3]"));
    // Nothing left to fetch.
    let before = fetches(&env).len();
    env.client
        .forward(id, None, Forwarding::default(), Vec::new())
        .await
        .unwrap();
    assert_eq!(fetches(&env).len(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn parts_refused_together_are_fetched_one_at_a_time() {
    let mut state = state();
    state.inbox().append(&large_message_of_parts(), &[]);
    state.faults.refuse_several_sections = true;
    let env = synced_env(state).await;
    let id = env.id_of("INBOX", "Many parts").await;
    env.client.download_message(id).await.unwrap();

    let draft = env
        .client
        .forward(id, None, Forwarding::default(), Vec::new())
        .await
        .unwrap();
    let names: Vec<_> = draft
        .attachments
        .iter()
        .map(|a| a.filename.as_str())
        .collect();
    assert_eq!(names, ["notes.txt", "clip.mp4", "image", "image"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_quote_keeps_the_images_here_when_another_cant_be_had() {
    let mut state = state();
    state.inbox().append(&large_message_of_parts(), &[]);
    let env = synced_env(state).await;
    let id = env.id_of("INBOX", "Many parts").await;
    let body = env.client.download_message(id).await.unwrap().body.unwrap();
    let cached = body
        .attachments
        .iter()
        .find(|a| a.content_id.as_deref() == Some("b@x"))
        .unwrap();
    env.client.attachment_content(cached.id).await.unwrap();

    // The other image is refused, so the quote keeps only the locally cached image.
    let uid = env
        .fake
        .state()
        .mailbox_mut("INBOX")
        .messages
        .last()
        .unwrap()
        .uid;
    env.fake.state().faults.refuse_body_fetch = vec![uid];
    let draft = env
        .client
        .reply(id, false, None, String::new(), Vec::new())
        .await
        .unwrap();
    image_of(&draft);
    assert_eq!(draft.attachments.len(), 1, "{:?}", draft.attachments);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_over_its_limit_isnt_asked_part_by_part() {
    let mut state = state();
    state.inbox().append(&large_message_of_parts(), &[]);
    let env = synced_env(state).await;
    let id = env.id_of("INBOX", "Many parts").await;
    env.client.download_message(id).await.unwrap();
    let body_fetches = || {
        env.fake
            .state()
            .log
            .iter()
            .filter(|c| c.line.contains("BODY.PEEK["))
            .count()
    };

    env.fake.state().faults.body_fetch_refusal = Some(NETEASE_OVER_LIMIT.into());
    let before = body_fetches();
    let e = env
        .client
        .forward(id, None, Forwarding::default(), Vec::new())
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::OverLimit, "{e}");
    assert_eq!(body_fetches(), before + 1, "one refusal is enough");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_forward_without_its_attachment_leaves_no_draft() {
    let mut state = state();
    state.inbox().append(&large_message(), &[]);
    let env = synced_env(state).await;
    let id = env.id_of("INBOX", "Big file").await;
    env.client.download_message(id).await.unwrap();

    // The body is here; the attachment, still on the server, can't be had.
    env.fake.state().faults.nil_sections = true;
    env.client
        .forward(id, None, Forwarding::default(), Vec::new())
        .await
        .unwrap_err();
    assert!(
        env.client
            .list_drafts(Some(env.account))
            .await
            .unwrap()
            .is_empty()
    );

    env.fake.state().faults.nil_sections = false;
    let draft = env
        .client
        .forward(id, None, Forwarding::default(), Vec::new())
        .await
        .unwrap();
    assert_eq!(draft.attachments.len(), 1);
    assert_eq!(draft.attachments[0].size, 3 * 1024 * 1024 / 76 * 57);
}

#[tokio::test(flavor = "multi_thread")]
async fn answers_are_made_with_the_users_text_and_recipients() {
    let mut state = state();
    state.inbox().append(REPORT, &[]);
    let env = synced_env(state).await;
    let id = env.id_of("INBOX", "Report").await;
    // An address that can't be sent to fails it before anything is downloaded.
    let wrong = Forwarding {
        to: vec![addr("not an address")],
        ..Default::default()
    };
    env.client
        .forward(id, None, wrong, Vec::new())
        .await
        .unwrap_err();
    assert!(
        env.client
            .get_message(id)
            .await
            .unwrap()
            .unwrap()
            .body
            .is_none()
    );
    assert!(
        env.client
            .list_drafts(Some(env.account))
            .await
            .unwrap()
            .is_empty()
    );

    let forwarding = Forwarding {
        to: vec![addr("bob@example.com")],
        cc: Vec::new(),
        bcc: vec![addr("dave@example.com")],
        text: "Have a look.\n\n".into(),
        as_attachment: false,
    };
    let dir = tempfile::tempdir().unwrap();
    let notes = dir.path().join("notes.txt");
    std::fs::write(&notes, "my notes").unwrap();
    let draft = env
        .client
        .forward(id, None, forwarding, vec![notes.clone().into()])
        .await
        .unwrap();
    assert_eq!(draft.content.to, [addr("bob@example.com")]);
    assert_eq!(draft.content.bcc, [addr("dave@example.com")]);
    assert_eq!(draft.content.body, DraftBody::plain("Have a look."));
    let text = draft.content.text_as_sent();
    assert!(
        text.starts_with("Have a look.\n\n---------- Forwarded message"),
        "{text:?}"
    );
    let names = |draft: &catmail_core::Draft| -> Vec<String> {
        draft
            .attachments
            .iter()
            .map(|a| a.filename.clone())
            .collect()
    };
    assert_eq!(names(&draft), ["report.pdf", "image", "notes.txt"]);

    let draft = env
        .client
        .reply(id, false, None, "Thanks!".into(), vec![notes.into()])
        .await
        .unwrap();
    assert_eq!(draft.content.body, DraftBody::plain("Thanks!"));
    let text = draft.content.text_as_sent();
    assert!(text.starts_with("Thanks!\n\nOn "), "{text:?}");
    assert!(text.ends_with("wrote:\n> See the report.\n"), "{text:?}");
    assert_eq!(names(&draft), ["image", "notes.txt"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_forward_as_an_attachment_carries_the_message_as_it_is() {
    let mut report = state();
    report.inbox().append(REPORT, &[]);
    let env = synced_env(report).await;
    let id = env.id_of("INBOX", "Report").await;
    let forwarding = Forwarding {
        to: vec![addr("bob@example.com")],
        text: "Is this real?\n".into(),
        as_attachment: true,
        ..Default::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let notes = dir.path().join("notes.txt");
    std::fs::write(&notes, "my notes").unwrap();
    let draft = env
        .client
        .forward(id, None, forwarding.clone(), vec![notes.into()])
        .await
        .unwrap();
    assert_eq!(draft.content.subject, "Fwd: Report");
    assert_eq!(draft.content.body, DraftBody::plain("Is this real?"));
    assert!(draft.content.quote.is_none(), "nothing quoted");
    let files: Vec<_> = draft
        .attachments
        .iter()
        .map(|a| (a.filename.as_str(), a.mime_type.as_str(), a.size))
        .collect();
    assert_eq!(
        files,
        [
            ("Report.eml", "message/rfc822", REPORT.len() as u64),
            ("notes.txt", "text/plain", 8)
        ]
    );
    // Fetched whole, so the body came with it.
    let message = env.client.get_message(id).await.unwrap().unwrap();
    assert!(message.body.is_some());

    // The copy on the server carries it byte for byte, every header kept.
    env.replay().await;
    let raw = env.fake.state().mailbox_mut("Drafts").messages[0]
        .raw
        .clone();
    assert!(raw.windows(REPORT.len()).any(|w| w == REPORT));
    let wire = String::from_utf8_lossy(&raw);
    assert!(
        wire.contains("Content-Transfer-Encoding: 7bit"),
        "as it is: {wire}"
    );

    // One that can't be sent isn't downloaded for nothing.
    let mut large = state();
    large.inbox().append(&large_message(), &[]);
    large.faults.append_limit = Some(1024 * 1024);
    let env = synced_env(large).await;
    let id = env.id_of("INBOX", "Big file").await;
    let fetches = env.fake.state().received("FETCH");
    let e = env
        .client
        .forward(id, None, forwarding, Vec::new())
        .await
        .unwrap_err();
    assert!(e.to_string().contains("add up to"), "{e}");
    assert_eq!(env.fake.state().received("FETCH"), fetches);
    assert!(
        env.client
            .list_drafts(Some(env.account))
            .await
            .unwrap()
            .is_empty()
    );
}

/// Syncing in the background, a draft uploaded once it was left alone for `delay`.
fn background(delay: Duration) -> impl FnOnce(MailClientBuilder) -> MailClientBuilder {
    let schedule = SyncSchedule {
        full_sync: Duration::from_secs(3600),
        poll: Duration::from_millis(50),
        idle: Duration::from_secs(3600),
        retry: Duration::from_millis(50),
        ..Default::default()
    };
    move |b| {
        b.sync_in_background(Some(schedule))
            .draft_upload_delay(delay)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn background_sync_waits_for_a_draft_to_settle() {
    let env = env_built(
        state(),
        SmtpState::new("alice", "pw"),
        background(Duration::from_secs(1)),
    )
    .await;
    env.fake.wait_until(|st| st.received("IDLE") >= 1).await;

    // First edit wakes background sync (which leaves the held draft alone); rapid follow-up
    // edits only extend the hold without triggering extra syncs.
    let id = env.draft("o").await;
    env.fake.wait_until(|st| st.received("IDLE") >= 2).await;
    let idles = env.fake.state().received("IDLE");
    for subject in ["on", "one"] {
        tokio::time::sleep(Duration::from_millis(150)).await;
        env.edit(id, content(subject)).await.unwrap();
    }
    assert_eq!(env.fake.state().received("IDLE"), idles);
    assert_eq!(env.appends(), 0);
    // The server has the copy before the upload is recorded here: without UIDPLUS the
    // engine still searches for its UID first.
    eventually("the draft on the server", async || {
        subjects(&env.server_drafts()) == ["one"] && env.on_server(id).await
    })
    .await;
    assert_eq!(env.appends(), 1, "uploaded once, when it settled");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_draft_that_settles_during_a_sync_is_uploaded_after_it() {
    let env = env_built(
        state(),
        SmtpState::new("alice", "pw"),
        background(Duration::from_secs(1)),
    )
    .await;
    env.fake.wait_until(|st| st.received("IDLE") >= 1).await;

    // The initial sync woken by the draft leaves it alone and finishes after the delay
    // expires, so background sync must still schedule an immediate follow-up upload rather
    // than waiting an hour for the next full sync.
    let (gate, examined) = {
        let mut st = env.fake.state();
        (st.hold("EXAMINE"), st.received("EXAMINE"))
    };
    let id = env.draft("one").await;
    let settled = tokio::time::Instant::now() + Duration::from_secs(1);
    env.fake
        .wait_until(|st| st.received("EXAMINE") > examined)
        .await;
    tokio::time::sleep_until(settled).await;
    gate.add_permits(Semaphore::MAX_PERMITS);
    eventually("the draft on the server", async || env.on_server(id).await).await;
    assert_eq!(subjects(&env.server_drafts()), ["one"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn background_sync_uploads_a_refused_draft_again_only_once_it_changes() {
    let mut state = state();
    state.faults.reject_appends = 10;
    let env = env_built(
        state,
        SmtpState::new("alice", "pw"),
        background(Duration::ZERO),
    )
    .await;
    let mut events = env.client.subscribe();
    let id = env.draft("one").await;
    // Creating the draft and refusing it emit one `DraftsChanged` each. The refusal's comes
    // when the upload pass ends, after the error is stored, so wait for the event, not the
    // error, before counting what new mail brings.
    for _ in 0..2 {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !matches!(
                events.recv().await.unwrap(),
                catmail_core::Event::DraftsChanged { .. }
            ) {}
        })
        .await
        .expect("timed out waiting for DraftsChanged");
    }
    let draft = env.client.get_draft(id).await.unwrap().unwrap();
    assert!(draft.upload_error.is_some());

    // New mail wakes background sync to replay before syncing INBOX; the refused draft is
    // not retried automatically and emits no `DraftsChanged` event.
    for subject in ["new", "newer"] {
        env.fake.state().inbox().append_simple(subject);
        eventually("the new mail", async || {
            env.messages("INBOX")
                .await
                .iter()
                .any(|(s, _)| s == subject)
        })
        .await;
    }
    assert_eq!(env.appends(), 1);
    let drafts_changed = drain(&mut events)
        .into_iter()
        .filter(|e| matches!(e, catmail_core::Event::DraftsChanged { .. }))
        .count();
    assert_eq!(drafts_changed, 0);

    // An explicit replay still attempts it.
    let report = env.replay().await;
    assert_eq!((report.drafts_uploaded, report.drafts_failed), (0, 1));
    assert_eq!(env.appends(), 2);

    // Editing the draft makes background sync upload it immediately once settled.
    env.fake.state().faults.reject_appends = 0;
    env.edit(id, content("two")).await.unwrap();
    eventually("the changed draft on the server", async || {
        subjects(&env.server_drafts()) == ["two"]
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn uploads_asked_for_dont_wait_for_a_draft_to_settle() {
    let env = env_built(
        state(),
        SmtpState::new("alice", "pw"),
        background(Duration::from_secs(3600)),
    )
    .await;
    env.client.sync_account(env.account).await.unwrap();
    let id = env.draft("one").await;
    let report = env.replay().await;
    assert_eq!(report.drafts_uploaded, 1);
    assert!(env.on_server(id).await);

    env.edit(id, content("two")).await.unwrap();
    env.client.sync_account(env.account).await.unwrap();
    assert_eq!(subjects(&env.server_drafts()), ["two"]);
}

/// A draft another client left in the Drafts folder.
const FROM_PHONE: &[u8] = b"From: Alice <alice@example.com>\r\n\
To: bob@example.com\r\n\
Subject: From phone\r\n\
Message-ID: <from-phone@example.com>\r\n\
\r\n\
Written elsewhere\r\n";

/// A synced account with `raw`, a draft another client wrote, in its Drafts folder, and
/// that message.
async fn with_server_draft(raw: &[u8]) -> (Env, MessageId) {
    let mut state = state();
    state.mailbox_mut("Drafts").append(raw, &["\\Draft"]);
    let env = synced_env(state).await;
    let message = env.server_draft().await;
    (env, message)
}

/// A synced account with [`FROM_PHONE`] in its Drafts folder, and that message.
async fn from_phone() -> (Env, MessageId) {
    with_server_draft(FROM_PHONE).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_draft_can_be_imported_and_edited() {
    let mut state = state();
    let raw = b"From: Alice <alice@example.com>\r\n\
To: Bob <bob@example.com>\r\n\
Cc: Carol <carol@example.com>\r\n\
Bcc: Dave <dave@example.com>\r\n\
Subject: From phone\r\n\
In-Reply-To: <parent@example.com>\r\n\
References: <root@example.com> <parent@example.com>\r\n\
Message-ID: <phone@example.com>\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"b\"\r\n\
\r\n\
--b\r\n\
Content-Type: text/html; charset=utf-8\r\n\
\r\n\
<p>Hello <b>Bob</b></p>\r\n\
--b\r\n\
Content-Type: text/plain; name=\"note.txt\"\r\n\
Content-Disposition: attachment; filename=\"note.txt\"\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
SGVsbG8=\r\n\
--b--\r\n";
    state.mailbox_mut("Drafts").append(raw, &["\\Draft"]);
    let env = synced_env(state).await;
    let message = env.server_draft().await;

    let imported = env.client.import_server_draft(message).await.unwrap();
    assert!(imported.created);
    let draft = imported.draft;
    assert_eq!(draft.content.subject, "From phone");
    let emails = |all: &[catmail_core::Address]| -> Vec<String> {
        all.iter().map(|a| a.email.clone()).collect()
    };
    assert_eq!(emails(&draft.content.to), ["bob@example.com"]);
    assert_eq!(emails(&draft.content.cc), ["carol@example.com"]);
    assert_eq!(emails(&draft.content.bcc), ["dave@example.com"]);
    assert_eq!(draft.in_reply_to.as_deref(), Some("parent@example.com"));
    assert_eq!(draft.references, ["root@example.com", "parent@example.com"]);
    assert!(
        draft
            .content
            .body
            .html
            .as_deref()
            .is_some_and(|html| html.contains("Hello") && html.contains("Bob"))
    );
    assert_eq!(draft.attachments.len(), 1, "attachment kept");
    assert_eq!(draft.attachments[0].filename, "note.txt");
    assert_eq!(draft.attachments[0].mime_type, "text/plain");
    assert_eq!(draft.attachments[0].size, 5);
    // The local draft is listed in the message's place, and the message is its copy.
    assert_eq!(
        env.drafts_listed().await,
        (vec!["From phone".into()], vec![])
    );
    assert!(draft.on_server);
    let overview = env.client.overview().await.unwrap();
    assert_eq!((overview[0].drafts, overview[0].server_drafts), (1, 0));

    // Nothing is uploaded for a draft that was only opened.
    let report = env.replay().await;
    assert_eq!((report.drafts_uploaded, report.drafts_failed), (0, 0));
    assert_eq!(env.appends(), 0);
    assert_eq!(
        env.fake.state().mailbox_mut("Drafts").messages[0].raw,
        raw,
        "the message is as the other client left it"
    );

    // The first change replaces it.
    env.retitle(draft.id, "Edited from catmail").await;
    assert!(!env.on_server(draft.id).await);
    env.replay().await;
    assert_eq!(subjects(&env.server_drafts()), ["Edited from catmail"]);
    assert!(env.messages("Drafts").await.is_empty());
    assert!(env.on_server(draft.id).await);
    let uploaded = env.fake.state().mailbox_mut("Drafts").messages[0]
        .raw
        .clone();
    let parsed = MessageParser::new().parse(&uploaded).unwrap();
    assert_eq!(
        parsed.bcc().unwrap().first().unwrap().address(),
        Some("dave@example.com")
    );
    assert_eq!(
        parsed.in_reply_to().unwrap().first(),
        Some("parent@example.com")
    );
    assert_eq!(
        parsed.references().unwrap().iter().collect::<Vec<_>>(),
        ["root@example.com", "parent@example.com"]
    );
    assert!(parsed.body_html(0).is_some(), "formatted body kept");

    // From here on it is a draft like any other.
    env.retitle(draft.id, "Edited again").await;
    env.replay().await;
    assert_eq!(subjects(&env.server_drafts()), ["Edited again"]);
    env.client.sync_account(env.account).await.unwrap();
    assert_eq!(
        env.drafts_listed().await,
        (vec!["Edited again".into()], vec![])
    );
}

/// The quote a reply ends with isn't put into the editor, which would flatten it: it is
/// kept apart and uploaded as the other client wrote it.
#[tokio::test(flavor = "multi_thread")]
async fn the_quote_of_an_imported_reply_is_uploaded_as_it_was_written() {
    let raw = b"From: Alice <alice@example.com>\r\n\
To: Bob <bob@example.com>\r\n\
Subject: Re: Plan\r\n\
In-Reply-To: <plan@example.com>\r\n\
Message-ID: <answer@example.com>\r\n\
MIME-Version: 1.0\r\n\
Content-Type: text/html; charset=utf-8\r\n\
\r\n\
<div>Thanks</div><div>On 2026-11-02, Bob wrote:</div>\
<blockquote><table><tr><td>Old</td></tr></table></blockquote>\r\n";
    let (env, message) = with_server_draft(raw).await;

    let draft = env.client.import_server_draft(message).await.unwrap().draft;
    assert_eq!(draft.content.body.text.trim(), "Thanks");
    let body = draft.content.body.html.as_deref().unwrap();
    assert!(!body.contains("Old"), "{body}");
    let quote = draft.content.quote.as_ref().expect("a quote");
    assert_eq!(quote.head, QuoteHead::Verbatim);
    assert!(quote.html.as_deref().unwrap().contains("<table>"));

    env.retitle(draft.id, "Re: Plan B").await;
    env.replay().await;
    assert_eq!(subjects(&env.server_drafts()), ["Re: Plan B"]);
    let uploaded = env.fake.state().mailbox_mut("Drafts").messages[0]
        .raw
        .clone();
    let parsed = MessageParser::new().parse(&uploaded).unwrap();
    let html = parsed.body_html(0).unwrap();
    for kept in [
        "Thanks",
        "<div>On 2026-11-02, Bob wrote:</div>",
        "<blockquote><table><tbody><tr><td>Old</td></tr></tbody></table></blockquote>",
    ] {
        assert!(html.contains(kept), "{kept} in {html}");
    }
    let text = parsed.body_text(0).unwrap();
    assert!(
        text.contains("Thanks") && text.contains("Bob wrote:") && text.contains("Old"),
        "{text}"
    );
}

/// Opening a draft isn't a change to it: deleted as it was opened, the local draft leaves
/// the other client's where it was.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_draft_opened_and_discarded_is_left_as_it_was() {
    let (env, message) = from_phone().await;
    let draft = env.client.import_server_draft(message).await.unwrap().draft;
    env.replay().await;

    env.client.delete_draft(draft.id).await.unwrap();
    assert_eq!(
        env.drafts_listed().await,
        (vec![], vec!["From phone".into()])
    );
    env.replay().await;
    env.client.sync_account(env.account).await.unwrap();
    assert_eq!(env.appends(), 0);
    assert_eq!(subjects(&env.server_drafts()), ["From phone"]);
    assert_eq!(env.server_draft().await, message, "the same message still");
}

/// Asked twice (a second press before the list has the draft), the message has one draft.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_draft_is_imported_once() {
    let (env, message) = from_phone().await;
    let first = env.client.import_server_draft(message).await.unwrap();
    env.retitle(first.draft.id, "Edited from catmail").await;

    let again = env.client.import_server_draft(message).await.unwrap();
    assert!(first.created && !again.created);
    assert_eq!(again.draft.id, first.draft.id);
    assert_eq!(again.draft.content.subject, "Edited from catmail");
    let drafts = env.client.list_drafts(Some(env.account)).await.unwrap();
    assert_eq!(drafts.len(), 1);
}

/// A refused upload must leave the original draft on the server intact.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_import_upload_keeps_the_original_draft() {
    let (env, message) = from_phone().await;
    let draft = env.client.import_server_draft(message).await.unwrap().draft;
    env.retitle(draft.id, "Edited from catmail").await;
    env.fake.state().faults.reject_appends = 1;
    let report = env.replay().await;
    assert_eq!(
        (report.drafts_uploaded, report.drafts_failed),
        (0, 1),
        "the server refused the upload"
    );
    assert_eq!(subjects(&env.server_drafts()), ["From phone"]);
    assert_eq!(env.messages("Drafts").await.len(), 1);
    // Still the draft's, not listed beside it.
    assert_eq!(
        env.drafts_listed().await,
        (vec!["Edited from catmail".into()], vec![])
    );

    env.fake.state().faults.reject_appends = 0;
    let report = env.replay().await;
    assert_eq!((report.drafts_uploaded, report.drafts_failed), (1, 0));
    assert_eq!(subjects(&env.server_drafts()), ["Edited from catmail"]);
}

/// The draft knows the message it was taken from by its row, not by its Message-ID: what
/// another client saved in its place meanwhile is a draft of its own, and is never deleted
/// for the original.
#[tokio::test(flavor = "multi_thread")]
async fn a_version_another_client_saved_again_is_kept() {
    let mut state = state();
    let original = state.mailbox_mut("Drafts").append(FROM_PHONE, &["\\Draft"]);
    let env = synced_env(state).await;
    let message = env.server_draft().await;
    let draft = env.client.import_server_draft(message).await.unwrap().draft;
    // Changed, and not uploaded yet (offline, within the upload delay, or refused).
    env.retitle(draft.id, "Edited from catmail").await;

    // The other client saves the draft again: a new message under the same Message-ID.
    let again = String::from_utf8(FROM_PHONE.to_vec())
        .unwrap()
        .replace("Written elsewhere", "Written elsewhere, and more");
    {
        let mut state = env.fake.state();
        let drafts = state.mailbox_mut("Drafts");
        drafts.expunge(original);
        drafts.append(again.as_bytes(), &["\\Draft"]);
    }
    env.client.sync_account(env.account).await.unwrap();
    assert_eq!(
        env.drafts_listed().await,
        (
            vec!["Edited from catmail".into()],
            vec!["From phone".into()]
        )
    );

    // Deleting the draft here takes nothing of theirs.
    env.client.delete_draft(draft.id).await.unwrap();
    env.replay().await;
    assert_eq!(subjects(&env.server_drafts()), ["From phone"]);
    let kept = env.fake.state().mailbox_mut("Drafts").messages[0]
        .raw
        .clone();
    assert_eq!(kept, again.as_bytes());

    // Nor does uploading a change to it.
    let message = env.server_draft().await;
    let draft = env.client.import_server_draft(message).await.unwrap().draft;
    env.retitle(draft.id, "Edited from catmail").await;
    {
        let mut state = env.fake.state();
        let drafts = state.mailbox_mut("Drafts");
        let uid = drafts.messages[0].uid;
        drafts.expunge(uid);
        drafts.append(again.as_bytes(), &["\\Draft"]);
    }
    env.client.sync_account(env.account).await.unwrap();
    env.replay().await;
    let mut on_server = env.server_drafts();
    on_server.sort();
    assert_eq!(subjects(&on_server), ["Edited from catmail", "From phone"]);
}

/// The location is all it takes to edit a draft and to delete it once it is replaced.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_draft_without_a_message_id_can_be_edited() {
    let mut state = state();
    state.mailbox_mut("Drafts").append(
        b"From: Alice <alice@example.com>\r\n\
          To: bob@example.com\r\n\
          Subject: No id\r\n\
          \r\n\
          Written elsewhere\r\n",
        &["\\Draft"],
    );
    let env = synced_env(state).await;
    let message = env.server_draft().await;
    let draft = env.client.import_server_draft(message).await.unwrap().draft;
    env.retitle(draft.id, "Edited from catmail").await;
    env.replay().await;
    assert_eq!(subjects(&env.server_drafts()), ["Edited from catmail"]);
}

/// To the user the draft and the message it was taken from are one: once changed, deleting
/// or sending the draft takes the message too, uploaded or not.
#[tokio::test(flavor = "multi_thread")]
async fn a_changed_server_draft_deleted_or_sent_takes_the_original() {
    let mut state = state();
    let drafts = state.mailbox_mut("Drafts");
    drafts.append(FROM_PHONE, &["\\Draft"]);
    drafts.append_text("To send", "Written elsewhere\r\n");
    let env = synced_env(state).await;

    let deleted = env.id_of("Drafts", "From phone").await;
    let deleted = env.client.import_server_draft(deleted).await.unwrap().draft;
    env.retitle(deleted.id, "Edited from catmail").await;
    env.client.delete_draft(deleted.id).await.unwrap();
    // Not listed as another client's while it waits to be deleted.
    assert_eq!(env.drafts_listed().await, (vec![], vec!["To send".into()]));
    assert_eq!(env.appends(), 0);

    // Sent as it was opened, it is still the message that was sent.
    let sent = env.id_of("Drafts", "To send").await;
    let sent = env.client.import_server_draft(sent).await.unwrap().draft;
    env.client
        .update_draft(
            sent.id,
            DraftChanges {
                to: Some(vec![addr("bob@example.com")]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    env.client.send_draft(sent.id).await.unwrap();
    env.flush().await;
    assert_eq!(env.drafts_listed().await, (vec![], vec![]));

    env.replay().await;
    assert!(env.server_drafts().is_empty(), "{:?}", env.server_drafts());
    assert!(env.messages("Drafts").await.is_empty());
}

/// A draft whose message went away (deleted elsewhere, a new UIDVALIDITY) is one made
/// here from then on.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_draft_whose_message_is_gone_is_uploaded() {
    let mut state = state();
    let original = state.mailbox_mut("Drafts").append(FROM_PHONE, &["\\Draft"]);
    let env = synced_env(state).await;
    let message = env.server_draft().await;
    let draft = env.client.import_server_draft(message).await.unwrap().draft;
    env.fake.state().mailbox_mut("Drafts").expunge(original);
    env.client.sync_account(env.account).await.unwrap();
    assert!(!env.on_server(draft.id).await);

    env.replay().await;
    assert!(env.on_server(draft.id).await);
    assert_eq!(subjects(&env.server_drafts()), ["From phone"]);
    assert_eq!(env.appends(), 1);
}

/// Half-typed recipients are normal in server drafts: the draft takes the addresses, and
/// what isn't one yet is read from the message for as long as the draft is as it was taken.
#[tokio::test(flavor = "multi_thread")]
async fn an_unfinished_recipient_stays_with_the_message_until_the_draft_changes() {
    let (env, message) = with_server_draft(
        b"From: Alice <alice@example.com>\r\n\
          To: carol@example.com, bob\r\n\
          Cc: dave@\r\n\
          Subject: Half typed\r\n\
          Message-ID: <half-typed@example.com>\r\n\
          \r\n\
          Hello\r\n",
    )
    .await;
    let imported = env.client.import_server_draft(message).await.unwrap();
    assert!(imported.created);
    let content = &imported.draft.content;
    assert_eq!(content.to.len(), 1);
    assert_eq!(content.to[0].email, "carol@example.com");
    assert!(content.cc.is_empty());
    let draft = imported.draft.id;
    // Each time the draft is opened, not only the first.
    for _ in 0..2 {
        let unfinished = env.client.unfinished_recipients(draft).await.unwrap();
        assert_eq!(unfinished.to, ["bob"]);
        assert_eq!(unfinished.cc, ["dave@"]);
        assert!(unfinished.bcc.is_empty());
    }
    // The message is still the draft's copy, with the recipients as they were written.
    assert_eq!(subjects(&env.server_drafts()), ["Half typed"]);
    assert_eq!(env.appends(), 0);

    // Changed, the draft is what was written here: the field went with the change.
    let changes = DraftChanges {
        subject: Some("Typed on".into()),
        ..Default::default()
    };
    env.client.update_draft(draft, changes).await.unwrap();
    let unfinished = env.client.unfinished_recipients(draft).await.unwrap();
    assert!(unfinished.is_empty(), "{unfinished:?}");
    // A draft made here has none.
    let own = env.draft("Local").await;
    assert!(
        env.client
            .unfinished_recipients(own)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn only_server_drafts_can_be_imported() {
    let env = synced_env(state()).await;
    let own = env.draft("Local").await;
    env.replay().await;
    env.client.sync_account(env.account).await.unwrap();
    // Neither a message of another folder nor the copy of a draft made here.
    let (inbox, copy) = (
        env.id_of("INBOX", "hello").await,
        env.id_of("Drafts", "Local").await,
    );
    let result = env.client.import_server_draft(inbox).await;
    assert!(
        matches!(result, Err(catmail_core::Error::InvalidInput(_))),
        "{result:?}"
    );
    let result = env.client.import_server_draft(copy).await;
    assert!(
        matches!(result, Err(catmail_core::Error::Conflict(_))),
        "{result:?}"
    );
    let drafts = env.client.list_drafts(Some(env.account)).await.unwrap();
    assert_eq!(drafts.iter().map(|d| d.id).collect::<Vec<_>>(), [own]);
}
