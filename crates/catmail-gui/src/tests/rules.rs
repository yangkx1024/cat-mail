//! Headless tests for mail rules, AI-proposed rule draft review, and sender blocking.

use catmail_core::{Rule, RuleActions, RuleCriteria, RuleSpec, RuleState};
use nsh_core::geometry::{Point, Points, point};
use nsh_testing::{DragOptions, Headless};

use super::{TestMail, WAIT, answer, asked, open_message, wait_until};

/// Builds an unnamed [`RuleSpec`] matching `bob` with `actions`.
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
    // Wait for the debounced match preview count.
    app.wait_for_within("3 messages in the Inbox match", WAIT)
        .unwrap();
    // Saving without any action shows a validation message and creates no rule.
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
    // Unnamed rules appear in Settings by their summarized criteria.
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

    // Clicking the rule row text does nothing; only the Edit button opens the editor.
    assert!(app.press("From bob").is_err());
    app.press("label:Edit “From bob”").unwrap();
    app.wait_for_within("Edit rule", WAIT).unwrap();
    app.press("Flag").unwrap();
    app.press("Save").unwrap();
    wait_until("the rule flags too", || mail.rules()[0].spec.actions.flag);
    app.wait_for_gone("Edit rule", WAIT).unwrap();

    app.press("label:More for “From bob”").unwrap();
    app.choose_menu_item("Delete").unwrap();
    answer(app, "Delete");
    app.wait_for_gone("From bob", WAIT).unwrap();
    assert!(mail.rules().is_empty());
}

#[test]
fn an_accounts_rules_fold_in_settings() {
    let mail = TestMail::start();
    let account = mail.account.unwrap();
    pollster::block_on(mail.client.create_rule(account, from_bob(mark_read()))).unwrap();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.press_key("mod+,").unwrap();
    app.press("Rules").unwrap();
    app.wait_for_within("From bob", WAIT).unwrap();
    // The heading counts the account's rules.
    app.wait_for_within("id:settings >> text:1", WAIT).unwrap();
    let to_carol = RuleSpec {
        criteria: RuleCriteria {
            from: "carol".into(),
            ..RuleCriteria::default()
        },
        ..from_bob(mark_read())
    };
    pollster::block_on(mail.client.create_rule(account, to_carol)).unwrap();
    app.wait_for_within("id:settings >> text:2", WAIT).unwrap();

    // The sidebar has its own fold buttons for the account.
    let expanded = |app: &nsh_testing::Headless, name: &str| {
        let fold = format!("id:settings >> label:{name} alice@example.com");
        app.screen().accessibility_state(&fold).unwrap().expanded
    };
    assert_eq!(expanded(app, "Collapse"), Some(true));
    app.press("id:settings >> label:Collapse alice@example.com")
        .unwrap();
    app.wait_for_gone("From bob", WAIT).unwrap();
    assert_eq!(expanded(app, "Expand"), Some(false));
    app.press("id:settings >> label:Expand alice@example.com")
        .unwrap();
    app.wait_for_within("From bob", WAIT).unwrap();
    // Pressing the heading itself folds too.
    app.press("id:settings >> text:alice@example.com").unwrap();
    app.wait_for_gone("From bob", WAIT).unwrap();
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

    // Verify both the toast notification and the sidebar review badge appear.
    app.wait_for_within("claude proposed a rule", WAIT).unwrap();
    app.wait_for_within("label:Proposed rules to review: 1", WAIT)
        .unwrap();
    app.press("Review").unwrap();
    app.wait_for_within("Proposed by claude", WAIT).unwrap();

    // Simulate the AI agent updating the draft while the review dialog is open.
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

    // Pressing Apply again after seeing the refreshed draft activates the updated rule.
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
fn a_draft_reviewed_from_its_note_waits_for_the_rule_being_made() {
    let mail = TestMail::start();
    let account = mail.account.unwrap();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.press_key("mod+,").unwrap();
    app.press("Rules").unwrap();
    app.press("label:New rule").unwrap();
    app.type_text("label:From", "carol").unwrap();
    pollster::block_on(mail.client.draft_rule(
        account,
        from_bob(mark_read()),
        "claude".into(),
        None,
    ))
    .unwrap();

    // The note shows over the rule being made; its review doesn't replace that rule.
    app.wait_for_within("claude proposed a rule", WAIT).unwrap();
    app.press("label:claude proposed a rule >> Review").unwrap();
    assert_eq!(
        app.screen().input_text("label:From").unwrap(),
        Some("carol")
    );
    assert!(!app.screen().shows("Proposed by claude"));
    app.press("Cancel").unwrap();
    app.wait_for_within("Proposed by claude", WAIT).unwrap();
    assert_eq!(app.screen().input_text("label:From").unwrap(), Some("bob"));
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
    // Wait for the initial rule load to surface the sidebar badge.
    app.wait_for_within("label:Proposed rules to review: 1", WAIT)
        .unwrap();
    app.press("label:Proposed rules to review: 1").unwrap();
    // Verify the draft summary shows action, proposer, and account.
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
    // Verify existing INBOX messages are untouched when "Also apply" is not checked.
    assert_eq!(mail.on_server("INBOX").len(), 3);
}

#[test]
fn a_sender_is_blocked_from_the_reader_and_unblocked_there() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    open_message(app, "Lunch on Friday");
    app.press("label:Block sender").unwrap();
    let question = asked(app);
    assert!(question.contains("bob@example.com"), "{question}");
    answer(app, "Block");
    // Without a Junk folder, the message stays open and displays the blocked-sender banner.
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

    // Reject bare hostnames that are neither an email address nor an `@domain`.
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
    // Changing criteria clears the prior match preview so saving does not apply the rule retroactively.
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

    // Deleting the target folder strips the draft's folder action and bumps its revision.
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
    // Applying a draft left with no actions shows a validation error.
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
    app.press("label:More for “From bob”").unwrap();
    // Update the rule externally while its context menu remains open.
    let mut spec = from_bob(mark_read());
    spec.actions.flag = true;
    pollster::block_on(mail.client.update_rule(rule.id, spec)).unwrap();
    app.wait_for_within("Mark as read, Flag", WAIT).unwrap();
    app.choose_menu_item("Delete").unwrap();
    // The question shows over the settings, which stay open behind it.
    answer(app, "Delete");
    app.wait_for_gone("From bob", WAIT).unwrap();
}

#[test]
fn a_rules_menu_closes_when_its_rule_is_deleted() {
    let mail = TestMail::start();
    let account = mail.account.unwrap();
    let rule = pollster::block_on(mail.client.create_rule(account, from_bob(mark_read()))).unwrap();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.press_key("mod+,").unwrap();
    app.press("Rules").unwrap();
    app.wait_for_within("From bob", WAIT).unwrap();
    app.press("label:More for “From bob”").unwrap();
    assert!(app.menu().is_some());
    pollster::block_on(mail.client.delete_rule(rule.id)).unwrap();
    app.wait_for_gone("From bob", WAIT).unwrap();
    assert!(
        app.menu().is_none(),
        "the menu of a deleted rule stayed open"
    );
}

/// Makes three rules that run in the order bob, carol, dave, and opens Settings › Rules.
fn three_rules(mail: &TestMail) -> super::Desktop {
    let account = mail.account.unwrap();
    for from in ["bob", "carol", "dave"] {
        let spec = RuleSpec {
            criteria: RuleCriteria {
                from: from.into(),
                ..RuleCriteria::default()
            },
            ..from_bob(mark_read())
        };
        pollster::block_on(mail.client.create_rule(account, spec)).unwrap();
    }
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.press_key("mod+,").unwrap();
    app.press("Rules").unwrap();
    app.wait_for_within("From dave", WAIT).unwrap();
    desktop
}

/// Who the rules are from, in the order they run.
fn order(mail: &TestMail) -> Vec<String> {
    let rules = mail.rules();
    rules.into_iter().map(|r| r.spec.criteria.from).collect()
}

/// How long a drop that must move nothing is given to show that it did: a drop that moves a
/// rule shows within a few milliseconds, the line of one held with the step that holds it.
const NOTHING_MOVED: std::time::Duration = std::time::Duration::from_millis(100);

/// Where a drag of the title of the rule from `from` goes to end `below` the middle of
/// the row of the rule from `onto` (above it when negative). A row's menu button sits at
/// the middle of its height.
fn way_to_row(app: &Headless, from: &str, onto: &str, below: f32) -> Point<Points> {
    let middle = |selector: &str| {
        let bounds = app.screen().layout(selector).unwrap().unwrap().bounds;
        (
            bounds.origin.x.0 + bounds.size.width.0 / 2.0,
            bounds.origin.y.0 + bounds.size.height.0 / 2.0,
        )
    };
    let from = middle(&format!("text:From {from}"));
    let onto = middle(&format!("label:More for “From {onto}”")).1 + below;
    // Straight down or up: the pointer stays over the titles.
    point(Points(0.0), Points(onto - from.1))
}

#[test]
fn a_rule_dragged_onto_another_runs_before_or_after_it() {
    let mail = TestMail::start();
    let mut desktop = three_rules(&mail);
    let app = &mut desktop.app;
    assert_eq!(order(&mail), ["bob", "carol", "dave"]);

    // On the upper half of a row: before it.
    let way = way_to_row(app, "dave", "bob", -6.0);
    app.drag("text:From dave", way, DragOptions::default())
        .unwrap();
    wait_until("dave runs first", || {
        order(&mail) == ["dave", "bob", "carol"]
    });
    // The rows follow.
    wait_until("the rows are in the new order", || {
        let top = |app: &Headless, from: &str| {
            let row = app.screen().layout(&format!("text:From {from}"));
            row.unwrap().unwrap().bounds.origin.y.0
        };
        app.wait(std::time::Duration::from_millis(20)).unwrap();
        top(app, "dave") < top(app, "bob") && top(app, "bob") < top(app, "carol")
    });

    // On the lower half: after it. The handle at the end of the row drags it too.
    let handle = "label:More for “From dave”";
    let from = app.screen().layout(handle).unwrap().unwrap().bounds;
    let onto = "label:More for “From carol”";
    let onto = app.screen().layout(onto).unwrap().unwrap().bounds;
    let way = point(Points(0.0), Points(onto.origin.y.0 - from.origin.y.0 + 6.0));
    app.drag(handle, way, DragOptions::default()).unwrap();
    wait_until("dave runs last", || {
        order(&mail) == ["bob", "carol", "dave"]
    });
    // Dragging the handle didn't press it.
    assert!(app.menu().is_none());
}

#[test]
fn a_line_shows_where_a_dragged_rule_would_go_and_only_where_it_would_move() {
    let mail = TestMail::start();
    let mut desktop = three_rules(&mail);
    let app = &mut desktop.app;
    let gap = |app: &Headless| app.screen().layout("id:rule-gap").unwrap();

    assert!(gap(app).is_none());
    let way = way_to_row(app, "dave", "bob", 6.0);
    app.drag_and_hold("text:From dave", way, DragOptions::default())
        .unwrap();
    app.wait_for_within("id:rule-gap", WAIT).unwrap();
    // Below bob's row, above carol's title.
    let line = gap(app).unwrap().bounds.origin.y.0;
    let top = |app: &Headless, from: &str| {
        let row = app.screen().layout(&format!("text:From {from} >> nth=0"));
        row.unwrap().unwrap().bounds.origin.y.0
    };
    assert!(top(app, "bob") < line && line < top(app, "carol"));
    app.drop_held().unwrap();
    wait_until("dave runs second", || {
        order(&mail) == ["bob", "dave", "carol"]
    });
    app.wait_for_gone("id:rule-gap", WAIT).unwrap();

    // The gap below bob is where dave already is: no line, and the drop moves nothing.
    let way = way_to_row(app, "dave", "bob", 6.0);
    app.drag_and_hold("text:From dave", way, DragOptions::default())
        .unwrap();
    app.wait(NOTHING_MOVED).unwrap();
    assert!(gap(app).is_none());
    app.drop_held().unwrap();
    app.wait(NOTHING_MOVED).unwrap();
    assert_eq!(order(&mail), ["bob", "dave", "carol"]);
}

#[test]
fn escape_ends_a_drag_of_a_rule_and_leaves_settings_open() {
    let mail = TestMail::start();
    let mut desktop = three_rules(&mail);
    let app = &mut desktop.app;

    let way = way_to_row(app, "dave", "bob", -6.0);
    app.drag_and_hold("text:From dave", way, DragOptions::default())
        .unwrap();
    app.wait_for_within("id:rule-gap", WAIT).unwrap();
    app.press_key("Escape").unwrap();
    app.wait_for_gone("id:rule-gap", WAIT).unwrap();
    assert!(app.screen().shows("From bob"), "Escape closed Settings");
    // Letting go afterwards drops nothing.
    let _ = app.drop_held();
    app.wait(NOTHING_MOVED).unwrap();
    assert_eq!(order(&mail), ["bob", "carol", "dave"]);
    assert!(app.screen().shows("From bob"));
}
