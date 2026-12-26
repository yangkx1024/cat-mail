//! Headless tests for undo send and send later.

use super::{TestMail, WAIT, compose, wait_until};

#[test]
fn undo_send_restores_the_draft_before_delivery() {
    let mail = TestMail::start();
    let (mut desktop, main) = mail.open();
    let composer = compose(&mut desktop, &main);
    desktop
        .app
        .type_text(&composer.at("label:To"), "bob@example.com")
        .unwrap();
    desktop
        .app
        .type_text(&composer.at("label:Subject"), "Undo me")
        .unwrap();
    desktop
        .app
        .type_text(&composer.at("label:Message"), "Still writing")
        .unwrap();
    desktop.app.press(&composer.at("Send")).unwrap();
    desktop.wait_closed(&composer);

    let app = &mut desktop.app;
    app.wait_for_within("Undo", WAIT).unwrap();
    app.press("Undo").unwrap();
    let again = desktop.window("Undo me");
    let app = &mut desktop.app;
    app.wait_for_within(&again.at("label:Subject"), WAIT)
        .unwrap();
    assert_eq!(
        app.screen().input_text(&again.at("label:Subject")).unwrap(),
        Some("Undo me")
    );
    assert_eq!(
        app.screen().input_text(&again.at("label:To")).unwrap(),
        Some("bob@example.com")
    );
    assert!(mail.delivered().is_empty(), "the sent copy was withdrawn");
}

#[test]
fn send_later_queues_a_scheduled_entry() {
    let mail = TestMail::start();
    let (mut desktop, main) = mail.open();
    let composer = compose(&mut desktop, &main);
    let app = &mut desktop.app;
    app.type_text(&composer.at("label:To"), "bob@example.com")
        .unwrap();
    app.type_text(&composer.at("label:Subject"), "Later")
        .unwrap();
    app.press(&composer.at("label:Send later")).unwrap();
    app.choose_menu_item("In 1 hour").unwrap();
    desktop.wait_closed(&composer);

    wait_until("the message is scheduled in the outbox", || {
        pollster::block_on(mail.client.list_outbox(None))
            .unwrap()
            .iter()
            .any(|entry| entry.scheduled_at.is_some())
    });
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let entries = pollster::block_on(mail.client.list_outbox(None)).unwrap();
    assert!(
        entries[0].scheduled_at.is_some_and(|at| at > now + 3000),
        "{entries:?}"
    );
    assert!(mail.delivered().is_empty());
    let app = &mut desktop.app;
    assert!(
        app.screen()
            .texts()
            .join("\n")
            .contains("Message scheduled"),
        "{:?}",
        app.screen().texts()
    );
}
