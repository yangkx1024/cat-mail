//! Headless tests for a Gmail account in the window: a message's labels, shown and changed.

use catmail_testkit::{FakeImap, FakeMailbox, ServerState};

use super::{TestMail, WAIT, open_message, wait_until};

/// A Gmail server with the labels Travel and Work, and "Itinerary" in the inbox under Work.
fn gmail() -> ServerState {
    let mut state = ServerState::gmail("gina", "pw");
    state.mailboxes.push(FakeMailbox::new("Travel"));
    state.mailboxes.push(FakeMailbox::new("Work"));
    let all = state.all_mail();
    let itinerary = all.append_simple("Itinerary");
    all.set_labels(itinerary, &["\\Inbox", "Work"]);
    state
}

/// The labels "Itinerary" has on `server`, sorted.
fn labels_on(server: &FakeImap) -> Vec<String> {
    let mut state = server.state();
    let messages = &state.all_mail().messages;
    let mut labels = messages[0].labels.clone();
    labels.sort();
    labels
}

#[test]
fn a_gmail_message_shows_its_labels_and_takes_and_loses_one() {
    let mail = TestMail::start();
    let (server, _gina) = mail.add_account(gmail());
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    open_message(app, "Itinerary");
    // Beside the subject, in the list and in the reader. The inbox is where it is shown,
    // not a label to read.
    for place in ["id:list", "id:reader"] {
        assert!(
            app.screen()
                .matches(&format!("{place} >> text:Work"))
                .unwrap()
        );
        assert!(
            !app.screen()
                .matches(&format!("{place} >> text:Travel"))
                .unwrap()
        );
    }

    // The toolbar's button: the sidebar's heading of that name is a text.
    app.press("label:Labels").unwrap();
    app.wait_for_within("id:picker >> label:Work, checked", WAIT)
        .unwrap();
    app.press("id:picker >> label:Travel, not checked").unwrap();
    app.wait_for_within("id:picker >> label:Travel, checked", WAIT)
        .unwrap();
    app.wait_for_within("id:reader >> text:Travel", WAIT)
        .unwrap();
    wait_until("the server has it under Travel too", || {
        labels_on(&server) == ["Travel", "Work", "\\Inbox"]
    });

    // The picker stays open for the next one.
    app.press("id:picker >> label:Work, checked").unwrap();
    app.wait_for_within("id:picker >> label:Work, not checked", WAIT)
        .unwrap();
    app.wait_for_gone("id:reader >> text:Work", WAIT).unwrap();
    wait_until("the server has it under Travel alone", || {
        labels_on(&server) == ["Travel", "\\Inbox"]
    });
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:picker", WAIT).unwrap();
    assert!(app.screen().matches("id:list >> text:Travel").unwrap());
    assert!(!app.screen().matches("id:list >> text:Work").unwrap());
}
