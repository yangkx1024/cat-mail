//! Headless tests for answering everyone, forwarding, and a send with nobody to send to.

use catmail_testkit::ReceivedMessage;

use super::{TestMail, WAIT, compose, open_message, parse, wait_until};
use crate::shell::headless::{Desktop, TestWindow};

/// A message from Bob to Alice and Carol, with Dave copied.
const TRIP: &str = "From: Bob <bob@example.com>\r\n\
    To: alice@example.com, Carol <carol@example.com>\r\n\
    Cc: dave@example.com\r\n\
    Subject: Trip budget\r\n\
    Date: Sat, 17 Oct 2026 10:00:00 +0800\r\n\
    Message-ID: <trip@example.com>\r\n\
    \r\n\
    Here are the figures.\r\n";

/// Opens "Trip budget" and the composer the reader's button `named` starts for it, whose
/// window is titled `title`.
fn answer_the_trip(
    desktop: &mut Desktop,
    main: &TestWindow,
    named: &str,
    title: &str,
) -> TestWindow {
    open_message(&mut desktop.app, "Trip budget");
    let button = main.at(&format!("label:{named}"));
    desktop.app.wait_for_within(&button, WAIT).unwrap();
    desktop.app.press(&button).unwrap();
    let composer = desktop.window(title);
    desktop
        .app
        .wait_for_within(&composer.at("label:To"), WAIT)
        .unwrap();
    composer
}

/// Sends what `composer` holds and returns what the SMTP server received.
fn send(mail: &TestMail, desktop: &mut Desktop, composer: &TestWindow) -> ReceivedMessage {
    desktop.app.press(&composer.at("Send")).unwrap();
    desktop.wait_closed(composer);
    wait_until("it is delivered", || !mail.delivered().is_empty());
    mail.smtp.state().received[0].clone()
}

/// What the field `named` of `composer` holds.
fn field(desktop: &Desktop, composer: &TestWindow, named: &str) -> String {
    let selector = composer.at(&format!("label:{named}"));
    let text = desktop.app.screen().input_text(&selector).unwrap();
    text.unwrap_or_default().to_owned()
}

#[test]
fn reply_all_answers_the_sender_and_everyone_else_it_went_to() {
    let mail = TestMail::start_with_messages(&[TRIP]);
    let (mut desktop, main) = mail.open();
    let composer = answer_the_trip(&mut desktop, &main, "Reply all", "Re: Trip budget");
    // Cc shows without being asked for, as it holds someone. Alice herself is left out.
    assert_eq!(field(&desktop, &composer, "To"), "Bob <bob@example.com>");
    assert_eq!(
        field(&desktop, &composer, "Cc"),
        "Carol <carol@example.com>, dave@example.com"
    );
    let app = &mut desktop.app;
    // The time before it is in this computer's time zone.
    assert!(
        app.screen()
            .matches(r"text:/, Bob <bob@example\.com> wrote:$/")
            .unwrap()
    );
    app.type_text(&composer.at("label:Message"), "Looks right.")
        .unwrap();

    let received = send(&mail, &mut desktop, &composer);
    assert_eq!(
        received.recipients,
        ["bob@example.com", "carol@example.com", "dave@example.com"]
    );
    let sent = parse(&received.data);
    assert_eq!(sent.subject(), Some("Re: Trip budget"));
    let in_reply_to = sent.in_reply_to().and_then(|ids| ids.get(0));
    assert_eq!(in_reply_to, Some("trip@example.com"));
    let text = sent.body_text(0).unwrap_or_default();
    assert!(text.contains("Looks right."), "{text}");
    assert!(text.contains("> Here are the figures."), "{text}");
}

#[test]
fn forwards_the_message_open() {
    let mail = TestMail::start_with_messages(&[TRIP]);
    let (mut desktop, main) = mail.open();
    let composer = answer_the_trip(&mut desktop, &main, "Forward", "Fwd: Trip budget");
    // Nobody it went to is asked again.
    assert_eq!(field(&desktop, &composer, "To"), "");
    let app = &mut desktop.app;
    assert!(app.screen().matches(&composer.at("Cc, Bcc")).unwrap());
    assert!(app.shows("Forwarded message"));
    app.type_text(&composer.at("label:To"), "eve@example.com")
        .unwrap();
    app.type_text(&composer.at("label:Message"), "For you.")
        .unwrap();

    let received = send(&mail, &mut desktop, &composer);
    assert_eq!(received.recipients, ["eve@example.com"]);
    let sent = parse(&received.data);
    assert_eq!(sent.subject(), Some("Fwd: Trip budget"));
    assert!(sent.in_reply_to().is_none(), "a forward answers nobody");
    let text = sent.body_text(0).unwrap_or_default();
    let (mine, forwarded) = text.split_once("Forwarded message").expect(&text);
    assert!(mine.contains("For you."), "{text}");
    for line in [
        "From: Bob <bob@example.com>",
        "Subject: Trip budget",
        "To: alice@example.com, Carol <carol@example.com>",
        "Cc: dave@example.com",
        "Here are the figures.",
    ] {
        assert!(forwarded.contains(line), "{line} not in {text}");
    }
}

#[test]
fn forwards_the_message_open_as_an_attachment() {
    let mail = TestMail::start_with_messages(&[TRIP]);
    let (mut desktop, main) = mail.open();
    open_message(&mut desktop.app, "Trip budget");
    let app = &mut desktop.app;
    app.press(&main.at("label:More ways to forward")).unwrap();
    app.choose_menu_item("Forward as attachment").unwrap();
    let composer = desktop.window("Fwd: Trip budget");
    let app = &mut desktop.app;
    app.wait_for_within(&composer.at("label:To"), WAIT).unwrap();
    app.wait_for_within(&composer.at("text:/^Trip budget\\.eml/"), WAIT)
        .unwrap();
    app.type_text(&composer.at("label:To"), "eve@example.com")
        .unwrap();

    let received = send(&mail, &mut desktop, &composer);
    assert_eq!(received.recipients, ["eve@example.com"]);
    let sent = parse(&received.data);
    assert_eq!(sent.subject(), Some("Fwd: Trip budget"));
    let text = sent.body_text(0).unwrap_or_default();
    assert!(!text.contains("Here are the figures."), "{text}");
    let attached: Vec<_> = sent.attachments().collect();
    assert_eq!(attached.len(), 1);
    let kind = attached[0].content_type().unwrap();
    assert_eq!((kind.ctype(), kind.subtype()), ("message", Some("rfc822")));
    let whole = attached[0].nested().expect("a message");
    assert_eq!(whole.message_id(), Some("trip@example.com"));
    assert!(
        whole
            .body_text(0)
            .unwrap()
            .contains("Here are the figures.")
    );
}

#[test]
fn a_message_with_nobody_to_send_it_to_stays_open_and_says_so() {
    let mail = TestMail::start();
    let (mut desktop, main) = mail.open();
    let composer = compose(&mut desktop, &main);
    let app = &mut desktop.app;
    app.type_text(&composer.at("label:Subject"), "To nobody")
        .unwrap();
    app.press(&composer.at("Send")).unwrap();
    app.wait_for_within(&composer.at("Add at least one recipient."), WAIT)
        .unwrap();
    assert!(desktop.is_open(&composer));
    let waiting = pollster::block_on(mail.client.list_outbox(None)).unwrap();
    assert!(waiting.is_empty(), "{waiting:?}");

    // With someone to send it to, the same composer sends it, once.
    let app = &mut desktop.app;
    app.type_text(&composer.at("label:To"), "bob@example.com")
        .unwrap();
    app.wait_for_gone(&composer.at("Add at least one recipient."), WAIT)
        .unwrap();
    let received = send(&mail, &mut desktop, &composer);
    assert_eq!(received.recipients, ["bob@example.com"]);
    assert_eq!(parse(&received.data).subject(), Some("To nobody"));
    assert_eq!(mail.delivered().len(), 1);
}
