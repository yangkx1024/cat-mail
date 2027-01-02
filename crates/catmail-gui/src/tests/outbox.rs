//! Headless tests for the Outbox: what a send that didn't go through shows and offers.

use super::{QUESTION, TestMail, WAIT, answer, asked, compose, wait_until};
use crate::shell::headless::{Desktop, TestWindow};

/// Writes "Hello Bob" to bob@example.com in a new composer and sends it.
fn send_hello(desktop: &mut Desktop, main: &TestWindow) {
    let composer = compose(desktop, main);
    let app = &mut desktop.app;
    app.type_text(&composer.at("label:To"), "bob@example.com")
        .unwrap();
    app.type_text(&composer.at("label:Subject"), "Hello Bob")
        .unwrap();
    app.press(&composer.at("Send")).unwrap();
    desktop.wait_closed(&composer);
}

/// Opens the Outbox from the sidebar, once its entry "Hello Bob" says `status`, and the
/// entry in it. Returns the texts on screen, one per line.
fn open_in_outbox(desktop: &mut Desktop, main: &TestWindow, status: &str) -> String {
    let app = &mut desktop.app;
    app.wait_for_within(&main.at("Outbox"), WAIT).unwrap();
    app.press(&main.at("Outbox")).unwrap();
    app.wait_for_within(&main.at(&format!("id:list >> text:{status}")), WAIT)
        .unwrap();
    assert!(
        app.screen()
            .matches("id:list >> text:To bob@example.com")
            .unwrap()
    );
    app.press(&main.at("id:list >> text:Hello Bob")).unwrap();
    // The pane says when it was queued; the row doesn't.
    app.wait_for_within(&main.at("text:Queued"), WAIT).unwrap();
    app.screen().texts().join("\n")
}

/// Waits until the Outbox, still open, has nothing left in it.
fn wait_for_an_empty_outbox(desktop: &mut Desktop, main: &TestWindow) {
    desktop
        .app
        .wait_for_within(&main.at("Nothing waiting to be sent"), WAIT)
        .unwrap_or_else(|e| panic!("{e}"));
}

/// Starts with a server that takes the first message and drops the connection without
/// answering, sends "Hello Bob" and opens it in the Outbox.
fn unconfirmed() -> (TestMail, Desktop, TestWindow) {
    let mail = TestMail::start();
    mail.smtp.state().faults.drop_after_data = 1;
    let (mut desktop, main) = mail.open();
    send_hello(&mut desktop, &main);
    let pane = open_in_outbox(&mut desktop, &main, "Not confirmed");
    assert!(pane.contains("Delivery not confirmed"), "{pane}");
    assert!(pane.contains("It won't be sent again on its own"), "{pane}");
    assert_eq!(mail.delivered().len(), 1, "the server did get it");
    (mail, desktop, main)
}

#[test]
fn a_send_the_server_never_confirmed_is_sent_again_only_when_asked() {
    let (mail, mut desktop, main) = unconfirmed();
    // Sending what waits leaves it alone: only the user decides.
    pollster::block_on(mail.client.flush_outbox(mail.account.unwrap())).unwrap();
    assert_eq!(mail.delivered().len(), 1);

    let app = &mut desktop.app;
    for offered in ["Mark as sent", "Send again", "Back to drafts"] {
        assert!(
            app.screen().matches(&main.at(offered)).unwrap(),
            "{offered}"
        );
    }
    app.press(&main.at("Send again")).unwrap();
    let question = asked(app);
    assert!(question.contains("Send it again?"), "{question}");
    assert!(
        question.contains("the recipients get it twice"),
        "{question}"
    );
    answer(app, "Cancel");
    app.wait_for_gone(QUESTION, WAIT).unwrap();
    assert!(app.shows("Delivery not confirmed"));
    assert_eq!(mail.delivered().len(), 1);

    app.press(&main.at("Send again")).unwrap();
    answer(app, "Send again");
    wait_until("it is sent again", || mail.delivered().len() == 2);
    wait_until("a copy is in Sent", || {
        mail.on_server("Sent") == ["Hello Bob"]
    });
    wait_for_an_empty_outbox(&mut desktop, &main);
}

#[test]
fn a_send_marked_as_sent_is_saved_to_sent_without_going_out_again() {
    let (mail, mut desktop, main) = unconfirmed();
    desktop.app.press(&main.at("Mark as sent")).unwrap();
    wait_until("a copy is in Sent", || {
        mail.on_server("Sent") == ["Hello Bob"]
    });
    wait_for_an_empty_outbox(&mut desktop, &main);
    assert_eq!(mail.delivered().len(), 1, "sent again");
}

/// Starts with a server that refuses bob@example.com, sends "Hello Bob" and opens it in the
/// Outbox.
fn refused() -> (TestMail, Desktop, TestWindow) {
    let mail = TestMail::start();
    mail.smtp.state().faults.reject_recipients = vec![("bob@example.com".into(), 550)];
    let (mut desktop, main) = mail.open();
    send_hello(&mut desktop, &main);
    let pane = open_in_outbox(&mut desktop, &main, "Not sent");
    assert!(pane.contains("This message couldn't be sent"), "{pane}");
    // Why, in the server's words.
    assert!(pane.contains("550"), "{pane}");
    assert!(mail.delivered().is_empty());
    (mail, desktop, main)
}

#[test]
fn a_message_the_server_refused_goes_out_when_tried_again() {
    let (mail, mut desktop, main) = refused();
    assert!(!desktop.app.shows("Mark as sent"));
    mail.smtp.state().faults.reject_recipients.clear();
    desktop.app.press(&main.at("Try again")).unwrap();
    wait_until("it is delivered", || mail.delivered().len() == 1);
    wait_until("a copy is in Sent", || {
        mail.on_server("Sent") == ["Hello Bob"]
    });
    wait_for_an_empty_outbox(&mut desktop, &main);
}

#[test]
fn a_message_the_server_refused_goes_back_to_the_drafts() {
    let (mail, mut desktop, main) = refused();
    let app = &mut desktop.app;
    app.press(&main.at("Back to drafts")).unwrap();
    wait_for_an_empty_outbox(&mut desktop, &main);
    let app = &mut desktop.app;
    app.press(&main.at("Drafts")).unwrap();
    app.wait_for_within(&main.at("id:list >> text:Hello Bob"), WAIT)
        .unwrap();
    assert!(mail.delivered().is_empty());
}
