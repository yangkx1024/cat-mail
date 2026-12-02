//! Reading: opening a message from the list, and the commands on it.

use catmail_frontend::new_mail::Target;
use catmail_testkit::{FakeHttp, Reply, response};
use nsh_core::notifications::NotificationEvent;
use nsh_core::{EventKind, EventPayload, PayloadValue, ROOT_ID};
use nsh_testing::DialogAnswer;

use super::{TestMail, WAIT, older_subject, open_message, servers_runtime, wait_until};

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
        let mut state = mail.imap.state();
        state
            .inbox()
            .messages
            .iter()
            .find(|m| String::from_utf8_lossy(&m.raw).contains("Lunch on Friday"))
            .is_some_and(|m| m.flags.iter().any(|f| f == "\\Seen"))
    });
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
    // The second selects nothing again while the pane slides out.
    app.press_keys(&["escape", "escape"]).unwrap();
    app.wait(std::time::Duration::from_secs(1)).unwrap();
    assert_eq!(app.screen().layout("text:Quarterly report").unwrap(), alone);
}

#[test]
fn pressing_a_notification_of_a_message_far_down_the_list_scrolls_to_it() {
    let mail = TestMail::start_with_older(60);
    let (mut desktop, _main) = mail.open();
    let oldest = older_subject(0);
    let (account, message) = mail.inbox_message(&oldest);
    let in_list = format!("id:list >> text:{oldest}");
    // Too far down for its row to be made.
    assert!(!desktop.app.screen().matches(&in_list).unwrap());

    // As nsh's platform reports a press of the notification, to the app's root.
    let tag = Target::Message(account, message).tag();
    desktop.app.engine().control().dispatch_event(
        ROOT_ID,
        EventKind::Notification,
        EventPayload::Map(vec![(NotificationEvent::PRESSED, PayloadValue::Str(tag))]),
    );
    let app = &mut desktop.app;
    app.wait_for_within(&format!("id:reader >> text:{oldest}"), WAIT)
        .unwrap();
    app.wait(std::time::Duration::from_secs(1)).unwrap();
    let row = app.screen().layout(&in_list).unwrap();
    assert!(
        row.as_ref().is_some_and(|row| !row.hidden && !row.clipped),
        "{row:?}"
    );
}

#[test]
fn a_message_still_downloading_shows_its_header_and_that_it_loads() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    let gate = mail.imap.state().hold_body_fetches();

    app.press("Quarterly report").unwrap();
    // As the list has it, while the body is on its way.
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
    // In the search field, E would be typed there.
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
    app.on_dialog(|dialog| {
        assert!(
            dialog
                .title
                .as_deref()
                .unwrap_or_default()
                .contains("Delete"),
            "{dialog:?}"
        );
        DialogAnswer::Press("Cancel".into())
    });
    app.press("label:Delete").unwrap();
    assert!(app.shows("Weekend plans"));
    assert_eq!(mail.on_server("Trash"), ["Weekend plans"]);

    app.on_dialog(|dialog| {
        let button = dialog.buttons.last().expect("a button").text.clone();
        DialogAnswer::Press(button)
    });
    app.press("label:Delete").unwrap();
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
    // Sent, Archive, Trash: the second, chosen from the filter, which has the focus.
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
    app.press("Close").unwrap();
    app.wait_for_gone("text:Move to", WAIT).unwrap();
    // Nothing moved.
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
    // All of them came: none left to offer. The button goes with the last, which is
    // still shown.
    app.wait_for_gone("label:Show remote images", WAIT).unwrap();
}

/// The heading's buttons go with the last message checked, while their press runs.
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
