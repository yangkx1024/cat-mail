//! Headless tests for reading messages, scrolling/layout transitions, search, and message commands.

use catmail_frontend::new_mail::Target;
use catmail_frontend::settings::Settings;
use catmail_testkit::{FakeHttp, Reply, response};
use nsh_core::geometry::{Point, Points, point};
use nsh_core::notifications::NotificationEvent;
use nsh_core::{EventKind, EventPayload, PayloadValue, ROOT_ID};
use nsh_testing::Headless;

use super::{
    TestMail, WAIT, answer, asked, older_subject, open_message, servers_runtime, wait_until,
};
use crate::shell;
use crate::shell::headless::Desktop;

#[test]
fn opens_a_message_from_the_list_and_marks_it_read() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();

    open_message(app, "Lunch on Friday");
    assert!(
        app.screen()
            .matches("id:reader >> text:To alice@example.com")
            .unwrap()
    );
    app.wait_for("2 unread").unwrap();
    wait_until("the server has it read", || {
        let flags = mail.flags_on_server("INBOX", "Lunch on Friday");
        flags.iter().any(|f| f == "\\Seen")
    });
}

#[test]
fn the_header_stays_expanded_until_another_message_opens() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();

    open_message(app, "Lunch on Friday");
    app.press("id:reader >> text:Details").unwrap();
    app.wait_for_within("id:reader >> text:Hide details", WAIT)
        .unwrap();
    // Opening the row that is open already selects it again: the same message.
    app.press("id:list >> text:Lunch on Friday").unwrap();
    app.wait(std::time::Duration::from_millis(100)).unwrap();
    assert!(
        app.screen()
            .matches("id:reader >> text:Hide details")
            .unwrap()
    );

    open_message(app, "Quarterly report");
    assert!(
        !app.screen()
            .matches("id:reader >> text:Hide details")
            .unwrap()
    );
}

#[test]
fn escape_pressed_twice_still_lays_the_list_out_alone() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();
    let alone = app.screen().layout("text:Quarterly report").unwrap();

    open_message(app, "Lunch on Friday");
    assert_ne!(app.screen().layout("text:Quarterly report").unwrap(), alone);
    // Pressing Escape twice while the pane slides out still restores the wide single-line list.
    app.press_keys(&["escape", "escape"]).unwrap();
    app.wait_until("the list is laid out alone again", WAIT, |screen| {
        screen.layout("text:Quarterly report").unwrap() == alone
    })
    .unwrap_or_else(|e| panic!("{e}"));
    assert!(!app.shows("No Message Selected"));
}

/// Presses the switch `named` in Settings › Reading while the app runs, until `is` says
/// the setting is `on`.
fn set_in_reading(app: &mut Headless, named: &str, is: fn(&Settings) -> bool, on: bool) {
    app.press_key("mod+,").unwrap();
    app.press("Reading").unwrap();
    app.press(named).unwrap();
    wait_until("the setting changed", || is(&shell::settings()) == on);
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:settings", WAIT).unwrap();
}

/// Toggles "Always show the reading pane" from Settings › Reading while the app runs.
fn set_always_show_reading_pane(app: &mut Headless, on: bool) {
    let named = "Always show the reading pane";
    set_in_reading(app, named, |s| s.always_show_reading_pane, on);
}

/// The list's width once its layout has settled.
fn list_width(app: &mut Headless) -> f32 {
    app.wait(std::time::Duration::from_millis(50)).unwrap();
    let list = app.screen().layout("id:list").unwrap().unwrap();
    list.bounds.size.width.0
}

#[test]
fn always_showing_the_reading_pane_keeps_the_list_fixed() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();
    let wide = list_width(app);
    assert!(!app.shows("No Message Selected"));

    set_always_show_reading_pane(app, true);
    app.wait_for_within("id:reader-empty >> text:No Message Selected", WAIT)
        .unwrap();
    let narrow = list_width(app);
    assert!(narrow < wide, "{narrow} vs {wide}");
    assert!(!app.screen().matches("label:Reply").unwrap());

    open_message(app, "Lunch on Friday");
    app.wait_for_gone("id:reader-empty", WAIT).unwrap();
    assert_eq!(list_width(app), narrow);
    assert!(app.screen().matches("label:Reply").unwrap());

    app.press_keys(&["escape", "escape"]).unwrap();
    app.wait_for_within("id:reader-empty >> text:No Message Selected", WAIT)
        .unwrap();
    assert_eq!(list_width(app), narrow);

    set_always_show_reading_pane(app, false);
    app.wait_for_gone("id:reader-empty", WAIT).unwrap();
    wait_until("the list widens again", || list_width(app) == wide);
    assert!(!app.shows("No Message Selected"));
}

#[test]
fn always_showing_the_reading_pane_clears_the_draft_pane_on_clearing_selection() {
    let mail = TestMail::start();
    mail.local_draft("Local draft");
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();
    set_always_show_reading_pane(app, true);

    app.press("Drafts").unwrap();
    app.wait_for_within("Local draft", WAIT).unwrap();
    app.press("Local draft").unwrap();
    app.wait_for_within("label:Edit", WAIT).unwrap();
    // The draft's pane covers the reader, which must not say that nothing is selected.
    assert!(!app.screen().matches("id:reader-empty").unwrap());

    app.press_key("escape").unwrap();
    app.wait_for_gone("label:Edit", WAIT).unwrap();
    app.wait_for_within("id:reader-empty >> text:No Message Selected", WAIT)
        .unwrap();
}

#[test]
fn pressing_a_notification_of_a_message_far_down_the_list_scrolls_to_it() {
    let mail = TestMail::start_with_older(60);
    let (desktop, _main) = mail.open();
    a_notification_scrolls_to_the_oldest_message(&mail, desktop);
}

#[test]
fn always_showing_the_reading_pane_scrolls_to_a_message_opened_out_of_view() {
    let mail = TestMail::start_with_older(60);
    let (mut desktop, _main) = mail.open();
    set_always_show_reading_pane(&mut desktop.app, true);
    // With a message open already, only the row moves: no pane opens to bring it along.
    open_message(&mut desktop.app, "Weekend plans");
    a_notification_scrolls_to_the_oldest_message(&mail, desktop);
}

/// Presses the notification of the oldest message, whose row is far below the ones shown,
/// and expects the list to scroll to it.
fn a_notification_scrolls_to_the_oldest_message(mail: &TestMail, mut desktop: Desktop) {
    let oldest = older_subject(0);
    let (account, message) = mail.inbox_message(&oldest);
    let in_list = format!("id:list >> text:{oldest}");
    // Confirm the target row is initially unmounted outside the virtual list viewport.
    assert!(!desktop.app.screen().matches(&in_list).unwrap());

    // Simulate a platform notification click delivered to the app root.
    let tag = Target::Message(account, message).tag();
    desktop.app.engine().control().dispatch_event(
        ROOT_ID,
        EventKind::Notification,
        EventPayload::Map(vec![(NotificationEvent::PRESSED, PayloadValue::Str(tag))]),
    );
    let app = &mut desktop.app;
    app.wait_for_within(&format!("id:reader >> text:{oldest}"), WAIT)
        .unwrap();
    let shown = |screen: &nsh_testing::Screen| {
        let row = screen.layout(&in_list).unwrap();
        row.is_some_and(|row| !row.hidden && !row.clipped)
    };
    app.wait_until("the list scrolled to its row", WAIT, shown)
        .unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn a_message_still_downloading_shows_its_header_and_that_it_loads() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    let gate = mail.imap.state().hold_body_fetches();

    app.press("Quarterly report").unwrap();
    // While the body fetch is held, the reader displays the list header and loading text.
    app.wait_for_within("id:reader >> text:Loading the message…", WAIT)
        .unwrap();
    assert!(
        app.screen()
            .matches("id:reader >> text:Quarterly report")
            .unwrap()
    );
    gate.add_permits(100);
    app.wait_for_gone("Loading the message…", WAIT).unwrap();
    assert!(
        app.screen()
            .matches("id:reader >> text:Quarterly report")
            .unwrap()
    );
}

#[test]
fn archiving_opens_the_next_message() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;

    open_message(app, "Quarterly report");
    app.press("label:Archive").unwrap();
    app.wait_for_gone("Quarterly report", WAIT).unwrap();
    app.wait_for_within("id:reader >> text:Lunch on Friday", WAIT)
        .unwrap();
    wait_until("the server archived it", || {
        mail.on_server("Archive") == ["Quarterly report"]
    });
}

#[test]
fn a_press_outside_the_search_field_gives_the_keys_back_to_the_list() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();

    app.press_key("mod+f").unwrap();
    open_message(app, "Quarterly report");
    // Selecting a message blurs the search input so `e` triggers Archive instead of typing.
    app.press_key("e").unwrap();
    wait_until("the server archived it", || {
        mail.on_server("Archive") == ["Quarterly report"]
    });
}

#[test]
fn deleting_from_trash_asks_first() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;

    open_message(app, "Weekend plans");
    app.press("label:Delete").unwrap();
    app.wait_for_gone("Weekend plans", WAIT).unwrap();
    wait_until("the server has it in Trash", || {
        mail.on_server("Trash") == ["Weekend plans"]
    });

    app.press("Trash").unwrap();
    app.wait_for_within("Weekend plans", WAIT).unwrap();
    open_message(app, "Weekend plans");
    app.press("label:Delete").unwrap();
    let question = asked(app);
    assert!(question.contains("Delete"), "{question}");
    answer(app, "Cancel");
    assert!(app.shows("Weekend plans"));
    assert_eq!(mail.on_server("Trash"), ["Weekend plans"]);

    app.press("label:Delete").unwrap();
    answer(app, "Delete");
    app.wait_for_gone("Weekend plans", WAIT).unwrap();
    wait_until("the server deleted it", || {
        mail.on_server("Trash").is_empty()
    });
}

#[test]
fn moves_a_message_to_the_folder_picked() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;

    open_message(app, "Lunch on Friday");
    app.press_key("mod+shift+m").unwrap();
    app.wait_for_within("text:Move to", WAIT).unwrap();
    // Select the second folder (Archive) using arrow keys from the auto-focused filter input.
    app.press_key("down").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for_gone("text:Move to", WAIT).unwrap();
    app.wait_for_gone("Lunch on Friday", WAIT).unwrap();
    wait_until("the server moved it", || {
        mail.on_server("Archive") == ["Lunch on Friday"]
    });
}

#[test]
fn the_move_to_picker_closes_from_its_button() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;

    open_message(app, "Lunch on Friday");
    app.press_key("mod+shift+m").unwrap();
    app.wait_for_within("text:Move to", WAIT).unwrap();
    // The reader behind the dialog has a Close button of its own.
    app.press("id:picker >> label:Close").unwrap();
    app.wait_for_gone("text:Move to", WAIT).unwrap();
    // Verify the message stays in INBOX.
    assert!(app.screen().matches("Lunch on Friday").unwrap());
}

#[test]
fn shows_the_remote_images_asked_for() {
    let web = servers_runtime();
    let images = web.block_on(FakeHttp::start(|path| match path {
        "/logo.png" => Reply::Send(response("200 OK", &[], b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")),
        _ => Reply::Send(response("404 Not Found", &[], b"")),
    }));
    let raw = format!(
        "From: Bob <bob@example.com>\r\nTo: alice@example.com\r\nSubject: Newsletter\r\n\
         Date: Sat, 17 Oct 2026 10:00:00 +0800\r\nMessage-ID: <news@example.com>\r\n\
         Content-Type: text/html; charset=utf-8\r\n\r\n\
         <p>This week</p><img src=\"{}\">\r\n",
        images.url("/logo.png"),
    );
    let mail = TestMail::start_with_messages(&[&raw]);
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;

    open_message(app, "Newsletter");
    app.press("label:Show remote images").unwrap();
    // The button disappears once all remote images finish loading.
    app.wait_for_gone("label:Show remote images", WAIT).unwrap();
}

#[test]
fn mod_a_checks_every_listed_message() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();

    app.press_key("mod+a").unwrap();
    app.press("label:Archive").unwrap();
    wait_until("the server archived all three", || {
        mail.on_server("Archive").len() == 3 && mail.on_server("INBOX").is_empty()
    });
}

#[test]
fn mod_a_in_the_search_box_leaves_the_messages_unchecked() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();

    // With the focus in the search box the key selects its text, as in any text field.
    app.press_key("mod+f").unwrap();
    app.press_key("mod+a").unwrap();
    app.wait(std::time::Duration::from_millis(50)).unwrap();
    assert_eq!(
        app.screen().count("label:Archive"),
        Ok(0),
        "the messages were checked"
    );
}

#[test]
fn shift_click_checks_a_range_of_messages() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();

    // Check the first row, then Shift-click the second row to check the range.
    app.press("label:Select >> nth=0").unwrap();
    app.hold_keys("shift", true).unwrap();
    app.press("text:Quarterly report").unwrap();
    app.hold_keys("shift", false).unwrap();
    app.press("label:Archive").unwrap();
    wait_until("the first two messages are archived", || {
        mail.on_server("Archive").len() == 2
    });
    assert_eq!(mail.on_server("INBOX"), ["Lunch on Friday"]);
}

#[test]
fn mod_click_checks_a_row_without_opening_it_and_again_unchecks_it() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();

    app.hold_keys("mod", true).unwrap();
    app.press("text:Quarterly report").unwrap();
    app.press("text:Lunch on Friday").unwrap();
    app.press("text:Quarterly report").unwrap();
    app.hold_keys("mod", false).unwrap();
    assert_eq!(app.screen().count("id:reader"), Ok(0), "a row was opened");
    app.press("label:Archive").unwrap();
    wait_until("the one still checked is archived", || {
        mail.on_server("Archive") == ["Lunch on Friday"]
    });
    assert_eq!(mail.on_server("INBOX").len(), 2);
}

#[test]
fn a_nearer_shift_click_shortens_the_range() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();

    app.press("label:Select >> nth=0").unwrap();
    app.hold_keys("shift", true).unwrap();
    app.press("label:Select >> nth=2").unwrap();
    app.press("label:Select >> nth=1").unwrap();
    app.hold_keys("shift", false).unwrap();
    app.press("label:Archive").unwrap();
    wait_until("the first two messages are archived", || {
        mail.on_server("Archive").len() == 2
    });
    assert_eq!(mail.on_server("INBOX"), ["Lunch on Friday"]);
}

#[test]
fn a_shift_click_from_an_unchecked_message_unchecks_the_range() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();

    app.press_key("mod+a").unwrap();
    app.press("label:Select >> nth=0").unwrap();
    app.hold_keys("shift", true).unwrap();
    app.press("label:Select >> nth=1").unwrap();
    app.hold_keys("shift", false).unwrap();
    app.press("label:Archive").unwrap();
    wait_until("only the last message is archived", || {
        mail.on_server("Archive") == ["Lunch on Friday"]
    });
    assert_eq!(mail.on_server("INBOX").len(), 2);
}

#[test]
fn shift_click_on_an_avatar_checks_the_range() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();

    app.press("label:Select >> nth=0").unwrap();
    app.hold_keys("shift", true).unwrap();
    app.press("label:Select >> nth=2").unwrap();
    app.hold_keys("shift", false).unwrap();
    app.press("label:Archive").unwrap();
    wait_until("the server archived the whole range", || {
        mail.on_server("Archive").len() == 3
    });
}

/// Tests archiving multiple checked messages using the list header action button.
#[test]
fn archives_the_messages_checked_from_the_heading() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();

    app.press("label:Select >> nth=0").unwrap();
    app.press("label:Select >> nth=1").unwrap();
    app.press("label:Archive").unwrap();
    wait_until("the server archived them", || {
        mail.on_server("Archive").len() == 2
    });
}

/// Where the drag of `from` goes to end on the middle of `onto`.
fn way_onto(app: &nsh_testing::Headless, from: &str, onto: &str) -> Point<Points> {
    let middle = |selector: &str| {
        let bounds = app.screen().layout(selector).unwrap().unwrap().bounds;
        (
            bounds.origin.x.0 + bounds.size.width.0 / 2.0,
            bounds.origin.y.0 + bounds.size.height.0 / 2.0,
        )
    };
    let (from, onto) = (middle(from), middle(onto));
    point(Points(onto.0 - from.0), Points(onto.1 - from.1))
}

#[test]
fn a_message_dragged_onto_a_folder_moves_there() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();

    let (row, folder) = ("text:Quarterly report", "text:Archive");
    let way = way_onto(app, row, folder);
    app.drag(row, way, nsh_testing::DragOptions::default())
        .unwrap();
    wait_until("the server has it in Archive", || {
        mail.on_server("Archive") == ["Quarterly report"]
    });
    assert_eq!(mail.on_server("INBOX").len(), 2);
    app.wait_for_gone(row, WAIT).unwrap();
}

#[test]
fn a_checked_message_is_dragged_with_the_others_checked() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();

    app.press("label:Select >> nth=0").unwrap();
    app.press("label:Select >> nth=1").unwrap();
    app.press("label:Select >> nth=2").unwrap();
    let (row, folder) = ("text:Quarterly report", "text:Archive");
    assert!(!app.screen().shows("3 messages"));
    let way = way_onto(app, row, folder);
    app.drag_and_hold(row, way, nsh_testing::DragOptions::default())
        .unwrap();
    // What follows the pointer says how many are dragged.
    app.wait_for_within("3 messages", WAIT).unwrap();
    app.drop_held().unwrap();
    wait_until("the server has all three in Archive", || {
        mail.on_server("Archive").len() == 3
    });
    assert!(mail.on_server("INBOX").is_empty());
}

#[test]
fn a_message_dropped_on_its_own_folder_stays() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();

    // The account's Inbox, below the unified one: where the message already is.
    let (row, folder) = ("text:Quarterly report", "text:Inbox >> nth=1");
    let way = way_onto(app, row, folder);
    app.drag(row, way, nsh_testing::DragOptions::default())
        .unwrap();
    // A move is on the server some 10 ms after the drop (the test above waits for one).
    app.wait(std::time::Duration::from_millis(150)).unwrap();
    assert_eq!(mail.on_server("INBOX").len(), 3);
    assert!(app.screen().shows("Quarterly report"));
}

#[test]
fn deletes_the_messages_checked_from_the_heading() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();

    app.press("label:Select >> nth=0").unwrap();
    app.press("label:Delete").unwrap();
    wait_until("the server has it in Trash", || {
        mail.on_server("Trash").len() == 1
    });
}

#[test]
fn clearing_the_search_shows_the_place_again() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();

    app.type_text("label:Search", "Quarterly").unwrap();
    app.wait_for_gone("Lunch on Friday", WAIT).unwrap();
    app.press("label:Clear search").unwrap();
    app.wait_for_within("Lunch on Friday", WAIT).unwrap();
}

/// A message of the conversation the tests read: `id` answering `references`, at `minute`.
fn in_conversation(
    subject: &str,
    from: &str,
    to: &str,
    (id, references): (&str, &[&str]),
    minute: u32,
    text: &str,
) -> String {
    let named: Vec<_> = references.iter().map(|r| format!("<{r}>")).collect();
    let answering = match named.last() {
        Some(parent) => format!(
            "In-Reply-To: {parent}\r\nReferences: {}\r\n",
            named.join(" ")
        ),
        None => String::new(),
    };
    format!(
        "From: {from}\r\nTo: {to}\r\nSubject: {subject}\r\n\
         Date: Sat, 17 Oct 2026 10:{minute}:00 +0800\r\nMessage-ID: <{id}>\r\n{answering}\
         \r\n{text}\r\n"
    )
}

/// Bob's question and his thanks in INBOX, Alice's answer between them in Sent: one
/// subject, each answer with a prefix more.
fn mail_with_a_conversation() -> TestMail {
    let (bob, alice) = ("Bob <bob@example.com>", "Alice <alice@example.com>");
    let question = in_conversation(
        "Where to?",
        bob,
        alice,
        ("q@x", &[]),
        10,
        "Which place did you mean?",
    );
    let thanks = in_conversation(
        "RE: Re: Where to?",
        bob,
        alice,
        ("t@x", &["q@x", "a@x"]),
        12,
        "See you there.",
    );
    let answer = in_conversation(
        "Re: Where to?",
        alice,
        bob,
        ("a@x", &["q@x"]),
        11,
        "The one by the river.",
    );
    let mail = TestMail::start_with_messages(&[&question, &thanks]);
    mail.deliver_to("Sent", &answer);
    mail
}

#[test]
fn the_reader_shows_the_conversation_around_the_open_message() {
    let mail = mail_with_a_conversation();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;

    open_message(app, "RE: Re: Where to?");
    // The earlier ones are listed above it under their title, both of them.
    app.wait_for_within("id:reader-earlier >> text:Alice", WAIT)
        .unwrap();
    let screen = app.screen();
    assert!(
        screen
            .matches("id:reader-earlier >> text:Earlier messages")
            .unwrap()
    );
    assert!(screen.matches("id:reader-earlier >> text:Bob").unwrap());
    assert!(!screen.matches("id:reader-later").unwrap());

    // The answer is in Sent: it opens in the reader, and the list keeps its row.
    app.press("id:reader-earlier >> text:Alice").unwrap();
    app.wait_for_within("id:reader >> text:Re: Where to?", WAIT)
        .unwrap();
    app.wait_for_within("id:reader >> text:To Bob", WAIT)
        .unwrap();
    app.wait_for_within("id:reader-earlier >> text:Bob", WAIT)
        .unwrap();
    app.wait_for_within("id:reader-later >> text:Bob", WAIT)
        .unwrap();
    let screen = app.screen();
    assert!(
        screen
            .matches("id:reader-later >> text:Newer messages")
            .unwrap()
    );
    assert!(!screen.matches("id:reader-earlier >> text:Alice").unwrap());
    assert!(screen.matches("id:list >> text:RE: Re: Where to?").unwrap());

    // The row that is selected already opens its own message again.
    app.press("id:list >> text:RE: Re: Where to?").unwrap();
    app.wait_for_within("id:reader >> text:To Alice", WAIT)
        .unwrap();
    app.wait_for_within("id:reader-earlier >> text:Alice", WAIT)
        .unwrap();

    // Another row opens that row's message, alone in its conversation.
    open_message(app, "Lunch on Friday");
    app.wait_for_gone("id:reader-earlier", WAIT).unwrap();
    assert!(!app.screen().matches("id:reader-later").unwrap());
}

/// Who the messages of [`mail_with_a_long_conversation`] are from, oldest first.
const NAMES: [&str; 9] = [
    "Ada", "Ben", "Cal", "Dee", "Eve", "Fay", "Gus", "Hal", "Ivy",
];

/// Nine messages of one conversation in INBOX, a minute apart, each from someone else.
fn mail_with_a_long_conversation() -> TestMail {
    let messages: Vec<String> = (NAMES.iter().enumerate())
        .map(|(at, name)| {
            let from = format!("{name} <{}@example.com>", name.to_lowercase());
            let (id, subject) = (format!("m{at}@x"), ["Plan", "Re: Plan"][at.min(1)]);
            let answering: &[&str] = if at == 0 { &[] } else { &["m0@x"] };
            in_conversation(
                subject,
                &from,
                "Alice <alice@example.com>",
                (&id, answering),
                10 + u32::try_from(at).unwrap(),
                "Fine by me.",
            )
        })
        .collect();
    let messages: Vec<&str> = messages.iter().map(String::as_str).collect();
    TestMail::start_with_messages(&messages)
}

#[test]
fn each_side_of_a_long_conversation_lists_three_messages_and_three_more_when_asked() {
    let mail = mail_with_a_long_conversation();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    let shows = |app: &mut Headless, side: &str, names: &[&str]| {
        let screen = app.screen();
        let listed = |name: &&str| {
            screen
                .matches(&format!("id:{side} >> text:{name}"))
                .unwrap()
        };
        let shown: Vec<&str> = NAMES.into_iter().filter(|name| listed(name)).collect();
        assert_eq!(shown, names, "in {side}");
    };

    // Ivy's is the newest: of the eight before it, the three nearest are listed.
    open_message(app, "Re: Plan");
    app.wait_for_within("id:reader-earlier >> text:5 more messages", WAIT)
        .unwrap();
    shows(app, "reader-earlier", &["Fay", "Gus", "Hal"]);
    app.press("id:reader-earlier >> text:5 more messages")
        .unwrap();
    app.wait_for_within("id:reader-earlier >> text:2 more messages", WAIT)
        .unwrap();
    shows(
        app,
        "reader-earlier",
        &["Cal", "Dee", "Eve", "Fay", "Gus", "Hal"],
    );
    app.press("id:reader-earlier >> text:2 more messages")
        .unwrap();
    app.wait_for_within("id:reader-earlier >> text:Ada", WAIT)
        .unwrap();
    assert!(!app.screen().matches("text:2 more messages").unwrap());

    // From the oldest, the same below it; what was listed for Ivy's is not kept.
    app.press("id:reader-earlier >> text:Ada").unwrap();
    app.wait_for_within("id:reader-later >> text:5 more messages", WAIT)
        .unwrap();
    assert!(!app.screen().matches("id:reader-earlier").unwrap());
    shows(app, "reader-later", &["Ben", "Cal", "Dee"]);
    app.press("id:reader-later >> text:5 more messages")
        .unwrap();
    app.wait_for_within("id:reader-later >> text:2 more messages", WAIT)
        .unwrap();
    shows(
        app,
        "reader-later",
        &["Ben", "Cal", "Dee", "Eve", "Fay", "Gus"],
    );
}

#[test]
fn a_row_stands_for_its_conversation_in_the_folder() {
    let mail = mail_with_a_conversation();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;

    // Bob's two messages are one row, the newer one's; Alice's answer in Sent isn't counted.
    app.wait_for_within("id:list >> text:RE: Re: Where to?", WAIT)
        .unwrap();
    app.wait_for_within("id:list >> id:row-count", WAIT)
        .unwrap();
    assert!(app.screen().matches("id:list >> text:2 messages").unwrap());
    assert!(!app.screen().matches("id:list >> text:Where to?").unwrap());

    // What is done to the row is done to both, and not to the answer.
    open_message(app, "RE: Re: Where to?");
    app.press_key("delete").unwrap();
    wait_until("the server has both in Trash", || {
        let mut trash = mail.on_server("Trash");
        trash.sort();
        trash == ["RE: Re: Where to?", "Where to?"]
    });
    assert_eq!(mail.on_server("Sent"), ["Re: Where to?"]);
}

#[test]
fn a_new_message_of_the_open_conversation_takes_its_row_and_leaves_the_reader() {
    let mail = mail_with_a_conversation();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    open_message(app, "RE: Re: Where to?");

    let (bob, alice) = ("Bob <bob@example.com>", "Alice <alice@example.com>");
    let again = in_conversation(
        "Re: RE: Re: Where to?",
        bob,
        alice,
        ("z@x", &["q@x"]),
        13,
        "One more thing.",
    );
    mail.deliver_to("INBOX", &again);
    // The row is the new message's now, still selected; what was being read stays open,
    // with the new one below it.
    app.wait_for_within("id:list >> text:Re: RE: Re: Where to?", WAIT)
        .unwrap();
    assert!(
        !app.screen()
            .matches("id:list >> text:RE: Re: Where to?")
            .unwrap()
    );
    assert!(app.screen().matches("id:list >> text:3 messages").unwrap());
    app.wait_for_within("id:reader-later >> text:Bob", WAIT)
        .unwrap();
    assert!(
        app.screen()
            .matches("id:reader >> text:RE: Re: Where to?")
            .unwrap()
    );
}

/// Toggles "Group messages by conversation" from Settings › Reading while the app runs.
fn set_group_conversations(app: &mut Headless, on: bool) {
    let named = "Group messages by conversation";
    set_in_reading(app, named, |s| s.group_conversations, on);
}

#[test]
fn the_list_has_a_row_for_each_message_once_grouping_is_off() {
    let mail = mail_with_a_conversation();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for_within("id:list >> id:row-count", WAIT)
        .unwrap();

    set_group_conversations(app, false);
    app.wait_for_within("id:list >> text:Where to?", WAIT)
        .unwrap();
    assert!(
        app.screen()
            .matches("id:list >> text:RE: Re: Where to?")
            .unwrap()
    );
    assert!(!app.screen().matches("id:row-count").unwrap());

    // The row's message alone is acted on; the reader still shows its conversation.
    open_message(app, "RE: Re: Where to?");
    app.wait_for_within("id:reader-earlier >> text:Alice", WAIT)
        .unwrap();
    app.press_key("delete").unwrap();
    wait_until("the server has it in Trash", || {
        mail.on_server("Trash") == ["RE: Re: Where to?"]
    });

    set_group_conversations(app, true);
    app.wait_for_gone("id:list >> text:Lunch on Friday >> id:row-count", WAIT)
        .unwrap();
}

#[test]
fn shortcuts_act_on_the_open_message_of_a_conversation() {
    let mail = mail_with_a_conversation();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;

    open_message(app, "RE: Re: Where to?");
    app.press("id:reader-earlier >> text:Alice").unwrap();
    app.wait_for_within("id:reader >> text:Re: Where to?", WAIT)
        .unwrap();

    app.press_key("mod+shift+l").unwrap();
    wait_until("the server has the answer flagged", || {
        let flags = mail.flags_on_server("Sent", "Re: Where to?");
        flags.iter().any(|f| f == "\\Flagged")
    });
    assert!(
        !(mail.flags_on_server("INBOX", "RE: Re: Where to?").iter()).any(|f| f == "\\Flagged"),
        "the selected row's message was left alone"
    );

    // Deleted, it leaves the conversation: the reader goes back to the selected message.
    app.press_key("delete").unwrap();
    wait_until("the server has the answer in Trash", || {
        mail.on_server("Trash") == ["Re: Where to?"]
    });
    assert_eq!(mail.on_server("INBOX").len(), 5);
    app.wait_for_within("id:reader >> text:RE: Re: Where to?", WAIT)
        .unwrap();
    app.wait_for_gone("id:reader-earlier >> text:Alice", WAIT)
        .unwrap();
    assert!(
        app.screen()
            .matches("id:reader-earlier >> text:Bob")
            .unwrap()
    );
}
