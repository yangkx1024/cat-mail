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

    // Its button opens it: the row itself takes no press.
    assert!(app.press("From bob").is_err());
    app.press("label:Edit “From bob”").unwrap();
    app.wait_for_within("Edit rule", WAIT).unwrap();
    app.press("Flag").unwrap();
    app.press("Save").unwrap();
    wait_until("the rule flags too", || mail.rules()[0].spec.actions.flag);
    app.wait_for_gone("Edit rule", WAIT).unwrap();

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
    // The button shows once the window has read the rules, after it opens.
    app.wait_for_within("label:Proposed rules to review: 1", WAIT)
        .unwrap();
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

#[test]
fn applying_to_the_inbox_is_asked_again_once_the_conditions_change() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.press_key("mod+,").unwrap();
    app.press("Rules").unwrap();
    app.press("label:New rule").unwrap();
    app.type_text("label:From", "bob").unwrap();
    app.wait_for_within("3 messages in the Inbox match", WAIT)
        .unwrap();
    app.press("Skip the Inbox").unwrap();
    app.press("Also apply to mail already in the Inbox")
        .unwrap();
    // Other conditions take other mail, which wasn't shown: saved before it is, the
    // rule isn't applied to it.
    app.type_text("label:Subject", "Lunch").unwrap();
    app.press("Save").unwrap();
    wait_until("the rule is saved", || mail.rules().len() == 1);
    assert_eq!(mail.rules()[0].spec.criteria.subject, "Lunch");
    app.wait_for_within("From bob, Subject Lunch", WAIT)
        .unwrap();
    assert_eq!(mail.on_server("INBOX").len(), 3);
    assert_eq!(mail.rules()[0].hits, 0);
}

#[test]
fn a_draft_that_lost_its_folder_under_review_is_shown_again() {
    let mail = TestMail::start();
    let account = mail.account.unwrap();
    let folder = pollster::block_on(mail.client.create_folder(account, None, "Bob")).unwrap();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    let to_folder = from_bob(RuleActions {
        folder: Some(folder.id),
        ..RuleActions::default()
    });
    pollster::block_on(
        mail.client
            .draft_rule(account, to_folder, "claude".into(), None),
    )
    .unwrap();
    app.wait_for_within("claude proposed a rule", WAIT).unwrap();
    app.press("Review").unwrap();
    app.wait_for_within("Proposed by claude", WAIT).unwrap();
    let shown = mail.rules()[0].revision;

    // The folder goes, and the draft's destination with it.
    pollster::block_on(mail.client.delete_folder(folder.id)).unwrap();
    wait_until("the draft changed", || mail.rules()[0].revision > shown);
    wait_until("the window read the folders again", || {
        app.press("Apply").unwrap();
        app.wait_for_within(
            "The draft changed while it was open. This is what it says now.",
            std::time::Duration::from_millis(200),
        )
        .is_ok()
    });
    // What it is now does nothing, and says so rather than apply.
    app.press("Apply").unwrap();
    app.wait_for_within("Choose what the rule does.", WAIT)
        .unwrap();
    assert_eq!(mail.rules()[0].state, RuleState::Draft);
}

#[test]
fn unblocking_a_domain_says_whose_mail_comes_back() {
    let raw = "From: Deals <deals@ads.example>\r\nTo: alice@example.com\r\n\
        Subject: Sale\r\nDate: Sat, 17 Oct 2026 01:03:00 +0000\r\n\
        Message-ID: <sale@ads.example>\r\n\r\nEverything must go.\r\n";
    let mail = TestMail::start_with_messages(&[raw]);
    pollster::block_on(mail.client.block_address("@ads.example".into())).unwrap();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    open_message(app, "Sale");
    let said = "You blocked everyone at ads.example";
    app.wait_for_within(&format!("id:reader >> text:{said}"), WAIT)
        .unwrap();
    app.press("Unblock").unwrap();
    app.wait_for_gone(said, WAIT).unwrap();
    assert!(mail.blocked().is_empty());
}

#[test]
fn unblocking_names_every_entry_it_takes_off() {
    let raw = "From: Deals <deals@ads.example>, Offers <offers@spam.example>\r\n\
        To: alice@example.com\r\nSubject: Sale\r\n\
        Date: Sat, 17 Oct 2026 01:03:00 +0000\r\n\
        Message-ID: <sale@ads.example>\r\n\r\nEverything must go.\r\n";
    let mail = TestMail::start_with_messages(&[raw]);
    for domain in ["@ads.example", "@spam.example"] {
        pollster::block_on(mail.client.block_address(domain.into())).unwrap();
    }
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    open_message(app, "Sale");
    let said = "You blocked @ads.example, @spam.example";
    app.wait_for_within(&format!("id:reader >> text:{said}"), WAIT)
        .unwrap();
    app.press("Unblock").unwrap();
    app.wait_for_gone(said, WAIT).unwrap();
    assert!(mail.blocked().is_empty());
}

#[test]
fn a_rules_menu_outlives_the_row_that_opened_it() {
    let mail = TestMail::start();
    let account = mail.account.unwrap();
    let rule = pollster::block_on(mail.client.create_rule(account, from_bob(mark_read()))).unwrap();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.press_key("mod+,").unwrap();
    app.press("Rules").unwrap();
    app.wait_for_within("From bob", WAIT).unwrap();
    app.on_dialog(|dialog| {
        let button = dialog.buttons.last().expect("a button").text.clone();
        DialogAnswer::Press(button)
    });
    app.press("label:More for “From bob”").unwrap();
    // The rule changes while its menu is open.
    let mut spec = from_bob(mark_read());
    spec.actions.flag = true;
    pollster::block_on(mail.client.update_rule(rule.id, spec)).unwrap();
    app.wait_for_within("Mark as read, Flag", WAIT).unwrap();
    app.choose_menu_item("Delete").unwrap();
    app.wait_for_gone("From bob", WAIT).unwrap();
}
