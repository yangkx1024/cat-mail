//! Rules and blocked senders: Settings › Rules, a rule's dialog, the review of a draft an
//! AI agent proposed, and the commands that start from a message.

use catmail_core::{Rule, RuleActions, RuleCriteria, RuleSpec, RuleState};
use nsh_testing::DialogAnswer;

use super::{TestMail, WAIT, open_message, wait_until};

/// A rule for Bob's mail that does `actions`.
fn from_bob(actions: RuleActions) -> RuleSpec {
    RuleSpec {
        name: String::new(),
        criteria: RuleCriteria {
            from: "bob".into(),
            ..RuleCriteria::default()
        },
        actions,
    }
}

fn mark_read() -> RuleActions {
    RuleActions {
        mark_read: true,
        ..RuleActions::default()
    }
}

impl TestMail {
    fn rules(&self) -> Vec<Rule> {
        pollster::block_on(self.client.rules(None)).unwrap()
    }

    fn blocked(&self) -> Vec<String> {
        let blocked = pollster::block_on(self.client.blocked_senders()).unwrap();
        blocked.into_iter().map(|b| b.address).collect()
    }
}

#[test]
fn a_rule_made_in_settings_is_applied_to_the_inbox() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.press_key("mod+,").unwrap();
    app.press("Rules").unwrap();
    app.press("label:New rule").unwrap();
    app.wait_for_within("label:From", WAIT).unwrap();
    app.type_text("label:From", "bob").unwrap();
    // Counted once the conditions rest.
    app.wait_for_within("3 messages in the Inbox match", WAIT)
        .unwrap();
    // Nothing to do yet: said, and nothing saved.
    app.press("Save").unwrap();
    app.wait_for_within("Choose what the rule does.", WAIT)
        .unwrap();
    assert!(mail.rules().is_empty());

    app.press("Skip the Inbox").unwrap();
    app.press("Also apply to mail already in the Inbox")
        .unwrap();
    app.press("Save").unwrap();
    app.wait_for_within("Applied the rule to 3 messages", WAIT)
        .unwrap();
    // Listed by its conditions, having no name.
    app.wait_for_within("From bob", WAIT).unwrap();
    wait_until("the server archived Bob's mail", || {
        mail.on_server("Archive").len() == 3 && mail.on_server("INBOX").is_empty()
    });
    let rules = mail.rules();
    assert_eq!(rules.len(), 1, "{rules:?}");
    assert!(rules[0].spec.actions.archive && rules[0].enabled);
}

#[test]
fn a_rule_is_turned_off_and_deleted_in_settings() {
    let mail = TestMail::start();
    let account = mail.account.unwrap();
    pollster::block_on(mail.client.create_rule(account, from_bob(mark_read()))).unwrap();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.press_key("mod+,").unwrap();
    app.press("Rules").unwrap();
    app.wait_for_within("From bob", WAIT).unwrap();

    app.press("label:Run “From bob”").unwrap();
    wait_until("the rule is off", || !mail.rules()[0].enabled);

    app.on_dialog(|dialog| {
        let button = dialog.buttons.last().expect("a button").text.clone();
        DialogAnswer::Press(button)
    });
    app.press("label:More for “From bob”").unwrap();
    app.choose_menu_item("Delete").unwrap();
    app.wait_for_gone("From bob", WAIT).unwrap();
    assert!(mail.rules().is_empty());
}

#[test]
fn a_draft_changed_under_review_is_shown_again_before_it_applies() {
    let mail = TestMail::start();
    let account = mail.account.unwrap();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    let draft = from_bob(mark_read());
    let draft = pollster::block_on(
        mail.client
            .draft_rule(account, draft, "claude".into(), None),
    )
    .unwrap();

    // Told about, and counted by the settings' button.
    app.wait_for_within("claude proposed a rule", WAIT).unwrap();
    app.wait_for_within("label:Proposed rules to review: 1", WAIT)
        .unwrap();
    app.press("Review").unwrap();
    app.wait_for_within("Proposed by claude", WAIT).unwrap();

    // Its agent changes what it does meanwhile.
    let to_trash = from_bob(RuleActions {
        trash: true,
        ..RuleActions::default()
    });
    pollster::block_on(
        mail.client
            .update_rule_draft(draft.id, "claude".into(), to_trash),
    )
    .unwrap();
    app.press("Apply").unwrap();
    app.wait_for_within(
        "The draft changed while it was open. This is what it says now.",
        WAIT,
    )
    .unwrap();
    assert_eq!(mail.rules()[0].state, RuleState::Draft);

    // Seen as it is now, it applies.
    app.press("Apply").unwrap();
    app.wait_for_gone("Proposed by claude", WAIT).unwrap();
    wait_until("the draft is a rule", || {
        mail.rules()[0].state == RuleState::Active
    });
    assert!(mail.rules()[0].spec.actions.trash);
    app.wait_for_gone("label:Proposed rules to review: 1", WAIT)
        .unwrap();
}

#[test]
fn a_draft_is_discarded_from_its_review_in_settings() {
    let mail = TestMail::start();
    let account = mail.account.unwrap();
    let draft = from_bob(mark_read());
    pollster::block_on(
        mail.client
            .draft_rule(account, draft, "claude".into(), None),
    )
    .unwrap();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.press("label:Proposed rules to review: 1").unwrap();
    // By what it takes and does, and who proposed it.
    app.wait_for_within("Mark as read · claude · alice@example.com", WAIT)
        .unwrap();
    app.press("Review").unwrap();
    app.wait_for_within("Proposed by claude", WAIT).unwrap();
    app.press("Discard").unwrap();
    app.wait_for_gone("Proposed by claude", WAIT).unwrap();
    wait_until("the draft is gone", || mail.rules().is_empty());
}

#[test]
fn a_rule_for_mail_like_the_open_message_starts_from_its_sender() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    open_message(app, "Lunch on Friday");
    app.press("label:Filter messages like this").unwrap();
    app.wait_for_within("3 messages in the Inbox match", WAIT)
        .unwrap();
    app.press("Move to Trash").unwrap();
    app.press("Save").unwrap();
    wait_until("the rule is saved", || mail.rules().len() == 1);
    let rule = &mail.rules()[0];
    assert_eq!(rule.spec.criteria.from, "bob@example.com");
    assert!(rule.spec.actions.trash);
    // Only mail arriving from now on: what is in the INBOX wasn't asked for.
    assert_eq!(mail.on_server("INBOX").len(), 3);
}

#[test]
fn a_sender_is_blocked_from_the_reader_and_unblocked_there() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    open_message(app, "Lunch on Friday");
    app.on_dialog(|dialog| {
        let title = dialog.title.as_deref().unwrap_or_default();
        assert!(title.contains("bob@example.com"), "{dialog:?}");
        let button = dialog.buttons.last().expect("a button").text.clone();
        DialogAnswer::Press(button)
    });
    app.press("label:Block sender").unwrap();
    // The account has no Junk folder: the message stays, and says so.
    app.wait_for_within("id:reader >> text:You blocked this sender", WAIT)
        .unwrap();
    assert_eq!(mail.blocked(), ["bob@example.com"]);

    app.press("Unblock").unwrap();
    app.wait_for_gone("You blocked this sender", WAIT).unwrap();
    assert!(mail.blocked().is_empty());
}

#[test]
fn a_sender_is_blocked_and_unblocked_in_settings() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.press_key("mod+,").unwrap();
    app.press("Rules").unwrap();
    let field = "label:Address or domain to block";
    app.type_text(field, "@ads.example").unwrap();
    app.press("label:Block").unwrap();
    app.wait_for_within("label:Unblock @ads.example", WAIT)
        .unwrap();
    assert_eq!(mail.blocked(), ["@ads.example"]);
    app.press("label:Unblock @ads.example").unwrap();
    wait_until("it is unblocked", || mail.blocked().is_empty());

    // Neither an address nor a domain: said, and nothing blocked.
    app.type_text(field, "example.com").unwrap();
    app.press("label:Block").unwrap();
    app.wait_for_within(
        "Couldn't block it: invalid input: `example.com` is no address or @domain",
        WAIT,
    )
    .unwrap();
    assert!(mail.blocked().is_empty());
}
