//! Rules and blocked senders, run as sync stores arriving mail, with the bodies their
//! words may be in; and drafted rules waiting for the user (see
//! `docs/architecture/rules.md`).

use std::sync::Arc;
use std::time::Duration;

use catmail_core::{
    Error, ErrorKind, Event, Flags, RuleActions, RuleCriteria, RuleSpec, RuleState,
};
use catmail_testkit::{FakeMailbox, ServerState};

use crate::common::{ALL_MAIL, Env, NETEASE_OVER_LIMIT, drain, env, folder_report, new_mail};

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

/// However the rules change, the engine tells: a front end follows only `RulesChanged`.
#[tokio::test(flavor = "multi_thread")]
async fn whatever_changes_the_rules_tells_of_it() {
    let mut state = rules_state();
    state.mailboxes.push(FakeMailbox::new("Deals"));
    state.mailboxes.push(FakeMailbox::new("Old"));
    let env = env(state).await;
    env.sync().await;
    let (shopping, deals) = (
        env.folder("Shopping").await.id,
        env.folder("Deals").await.id,
    );
    let c = &env.client;
    let to = |folder| {
        rule(
            |c| c.from = "shop.example".into(),
            |a| a.folder = Some(folder),
        )
    };
    let shop = c.create_rule(env.account, to(shopping)).await.unwrap();
    let sale = c.create_rule(env.account, to(deals)).await.unwrap();
    let rules_changed = Event::RulesChanged {
        account: env.account,
    };
    let mut events = c.subscribe();

    // Mail no rule takes counts no hit.
    env.fake
        .state()
        .inbox()
        .append(&mail("bob@example.com", "Hello", "Hi"), &[]);
    env.sync().await;
    assert!(!drain(&mut events).contains(&rules_changed));
    // Hits: once for the batch.
    {
        let mut st = env.fake.state();
        st.inbox()
            .append(&mail("a@shop.example", "Deals", "Buy"), &[]);
        st.inbox()
            .append(&mail("b@shop.example", "More", "Buy"), &[]);
    }
    env.sync().await;
    let told = drain(&mut events);
    assert_eq!(
        told.iter().filter(|e| **e == rules_changed).count(),
        1,
        "{told:?}"
    );
    assert_eq!(c.rule(shop.id).await.unwrap().hits, 2);

    // A folder deleted here, or found gone from the server, with rules moving mail to
    // it; and one without.
    c.delete_folder(shopping).await.unwrap();
    assert!(drain(&mut events).contains(&rules_changed));
    assert!(c.rule(shop.id).await.unwrap().folder_lost);
    env.fake.state().mailboxes.retain(|m| m.name != "Deals");
    env.sync().await;
    assert!(drain(&mut events).contains(&rules_changed));
    assert!(c.rule(sale.id).await.unwrap().folder_lost);
    env.fake.state().mailboxes.retain(|m| m.name != "Old");
    env.sync().await;
    let told = drain(&mut events);
    assert!(told.contains(&Event::FoldersChanged {
        account: env.account
    }));
    assert!(!told.contains(&rules_changed), "{told:?}");

    // An account removed takes its rules with it.
    c.remove_account(env.account).await.unwrap();
    let told = drain(&mut events);
    let removed = Event::AccountRemoved {
        account: env.account,
    };
    let at = |event| told.iter().position(|e| e == event);
    assert!(
        at(&removed) < at(&rules_changed) && at(&rules_changed).is_some(),
        "{told:?}"
    );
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

/// A preview given up on (the conditions changed again) asks the server no more: not about
/// its other words not to have, each a search of its own. The next goes on at once.
#[tokio::test(flavor = "multi_thread")]
async fn a_rule_preview_given_up_on_asks_the_server_no_more() {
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
    let (gate, before) = {
        let mut st = env.fake.state();
        (st.hold("UID SEARCH"), st.received("UID SEARCH"))
    };
    let start = env.fake.state().log.len();
    let lacking = RuleCriteria {
        subject: "bill".into(),
        not_words: "refund rebate voucher".into(),
        ..Default::default()
    };
    let first = tokio::spawn({
        let (client, account) = (env.client.clone(), env.account);
        async move { client.preview_rule(account, lacking, 10, true).await }
    });
    env.fake
        .wait_until(|st| st.received("UID SEARCH") > before)
        .await;
    // As the rule dialog does when the conditions change.
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());

    let having = RuleCriteria {
        has_words: "invoice".into(),
        ..Default::default()
    };
    let next = tokio::spawn({
        let (client, account) = (env.client.clone(), env.account);
        async move { client.preview_rule(account, having, 10, true).await }
    });
    gate.add_permits(tokio::sync::Semaphore::MAX_PERMITS);
    assert_eq!(next.await.unwrap().unwrap().total, 1);
    let searches = env.searches(start);
    assert_eq!(searches.len(), 2, "{searches:?}");
    assert!(searches[0].contains("refund"), "{searches:?}");
    assert!(searches[1].contains("invoice"), "{searches:?}");
}

/// A server that only searches ASCII text refuses Chinese words: a preview goes by the
/// bodies here, and isn't asked about such words again.
#[tokio::test(flavor = "multi_thread")]
async fn rule_previews_go_without_a_server_refusing_the_charset() {
    let mut state = rules_state();
    state.inbox().append(
        &mail("billing@acme.example", "Your bill", "本月对账单"),
        &[],
    );
    state.faults.refuse_search_charset = true;
    let env = env(state).await;
    env.sync().await;
    let words = |has: &str, not: &str| RuleCriteria {
        subject: "bill".into(),
        has_words: has.into(),
        not_words: not.into(),
        ..Default::default()
    };
    let preview = |criteria| env.client.preview_rule(env.account, criteria, 10, true);
    let start = env.fake.state().log.len();
    assert_eq!(preview(words("对账单", "")).await.unwrap().total, 0);
    // Nor are words not to have taken for missing for want of an answer.
    assert_eq!(preview(words("", "退款")).await.unwrap().total, 0);
    let searches = env.searches(start);
    assert_eq!(searches.len(), 1, "{searches:?}");
    // ASCII words are asked about as ever.
    assert_eq!(preview(words("", "refund")).await.unwrap().total, 1);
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

/// Only the bodies a rule may read are fetched: of mail its other criteria take, and not
/// a blocked sender's, which goes to Junk whatever it says.
#[tokio::test(flavor = "multi_thread")]
async fn only_bodies_a_rule_may_read_are_fetched() {
    let env = env(rules_state()).await;
    env.sync().await;
    let c = &env.client;
    c.create_rule(
        env.account,
        rule(
            |c| (c.from, c.has_words) = ("bank.example".into(), "statement".into()),
            |a| a.archive = true,
        ),
    )
    .await
    .unwrap();
    assert!(c.block_address("spam@bad.example".into()).await.unwrap());
    let fetches = env.fake.state().body_fetches();
    {
        let mut st = env.fake.state();
        let inbox = st.inbox();
        inbox.append(&mail("bank@bank.example", "Bill", "Your statement"), &[]);
        inbox.append(&mail("bob@example.com", "Hello", "A statement"), &[]);
        inbox.append(&mail("spam@bad.example", "Win", "Statement"), &[]);
    }
    env.sync().await;
    assert_eq!(env.subjects("Archive").await, ["Bill"]);
    assert_eq!(env.subjects("Junk").await, ["Win"]);
    assert_eq!(env.fake.state().body_fetches(), fetches + 1);
}

/// The rules run are those as they are when the mail is stored, not as the sync found
/// them: one the user turns off while bodies are fetched for it does nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_rule_turned_off_during_the_sync_does_nothing() {
    let env = env(rules_state()).await;
    env.sync().await;
    let c = &env.client;
    let archiving = c
        .create_rule(
            env.account,
            rule(|c| c.has_words = "invoice".into(), |a| a.archive = true),
        )
        .await
        .unwrap();
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    {
        let mut st = env.fake.state();
        st.faults.body_fetch_gate = Some(gate.clone());
        st.inbox()
            .append(&mail("billing@acme.example", "Bill", "The invoice"), &[]);
    }
    let start = env.fake.state().log.len();
    let sync = tokio::spawn({
        let (client, account) = (env.client.clone(), env.account);
        async move { client.sync_account(account).await }
    });
    while !(env.commands_since(start).iter()).any(|c| c.contains("BODY.PEEK[")) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    c.set_rule_enabled(archiving.id, false).await.unwrap();
    gate.add_permits(10);
    sync.await.unwrap().unwrap();
    assert_eq!(env.subjects("INBOX").await, ["Bill", "one"]);
    assert!(env.subjects("Archive").await.is_empty());
}

/// Mail the user sends themselves is saved to Sent as it is delivered, likely in the
/// same second: the copy arriving in INBOX wasn't moved there, and rules run on it.
#[tokio::test(flavor = "multi_thread")]
async fn mail_to_oneself_is_sorted_as_it_arrives() {
    let mut state = rules_state();
    state
        .mailboxes
        .push(FakeMailbox::new("Sent").with_attribute("\\Sent"));
    let env = env(state).await;
    env.sync().await;
    let shopping = env.folder("Shopping").await.id;
    env.client
        .create_rule(
            env.account,
            rule(|c| c.subject = "list".into(), |a| a.folder = Some(shopping)),
        )
        .await
        .unwrap();
    let raw = mail("alice@example.com", "Shopping list", "Milk");
    let sent = {
        let mut st = env.fake.state();
        let sent = st.mailbox_mut("Sent");
        let uid = sent.append(&raw, &[]);
        sent.message_mut(uid).internal_date.clone()
    };
    // Sent synced first: its copy is stored when the one in INBOX arrives.
    env.sync().await;
    {
        let mut st = env.fake.state();
        let inbox = st.inbox();
        let uid = inbox.append(&raw, &[]);
        inbox.message_mut(uid).internal_date = sent;
    }
    let report = env.sync().await;
    assert_eq!(folder_report(&report, "INBOX").sorted, 1);
    assert_eq!(env.subjects("Shopping").await, ["Shopping list"]);
}

/// The user's own addresses can't be blocked, nor their domain: what they send
/// themselves, and their Sent, would go to Junk.
#[tokio::test(flavor = "multi_thread")]
async fn ones_own_address_is_not_blocked() {
    let mut state = rules_state();
    state
        .inbox()
        .append(&mail("alice@example.com", "Note", "To self"), &[]);
    let env = env(state).await;
    env.sync().await;
    let c = &env.client;
    for own in ["Alice@Example.com", "@example.com"] {
        let blocked = c.block_address(own.into()).await;
        assert!(
            matches!(blocked, Err(Error::InvalidInput(_))),
            "{blocked:?}"
        );
    }
    let note = env.id_of("INBOX", "Note").await;
    let blocked = c.block_sender(note).await;
    assert!(
        matches!(blocked, Err(Error::InvalidInput(_))),
        "{blocked:?}"
    );
    assert!(c.blocked_senders().await.unwrap().is_empty());
    assert!(env.subjects("Junk").await.is_empty());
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
    assert!(matches!(applied, Some(Ok(_))), "{applied:?}");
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
/// Applying a draft to the mail in INBOX comes after it is activated: failing that (the
/// rule changed while it was matched) leaves it active, and says so apart from failing to
/// activate it.
#[tokio::test(flavor = "multi_thread")]
async fn a_draft_activated_but_not_applied_is_active() {
    let mut state = rules_state();
    state
        .inbox()
        .append(&mail("billing@acme.example", "Bill", "发票在附件里"), &[]);
    let env = env(state).await;
    env.sync().await;
    let c = &env.client;
    // Words not ASCII: the server is asked with a charset, as no sync asks it.
    let spec = rule(|c| c.has_words = "发票".into(), |a| a.archive = true);
    let draft = c
        .draft_rule(env.account, spec.clone(), "agent".into(), None)
        .await
        .unwrap();
    let start = env.fake.state().log.len();
    let gate = env.fake.state().hold("UID SEARCH CHARSET");
    let activating = tokio::spawn({
        let client = c.clone();
        async move { (client.activate_rule(draft.id, draft.revision, None, true)).await }
    });
    while !(env.commands_since(start).iter()).any(|c| c.starts_with("UID SEARCH CHARSET")) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let mut read = spec;
    read.actions = RuleActions {
        mark_read: true,
        ..Default::default()
    };
    c.update_rule(draft.id, read).await.unwrap();
    gate.add_permits(10);
    let (active, applied) = activating.await.unwrap().unwrap();
    assert_eq!(active.state, RuleState::Active);
    assert!(
        matches!(applied, Some(Err(Error::Conflict(_)))),
        "{applied:?}"
    );
    assert_eq!(c.rule(draft.id).await.unwrap().state, RuleState::Active);
    assert_eq!(env.subjects("INBOX").await, ["Bill", "one"]);
}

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
