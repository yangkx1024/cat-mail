//! Writing: the composer's windows, sending, and keeping what was written.

use super::{TestMail, WAIT, compose, open_message, parse, wait_until};

#[test]
fn sends_a_new_message() {
    let mail = TestMail::start();
    let (mut desktop, main) = mail.open();
    let composer = compose(&mut desktop, &main);
    let app = &mut desktop.app;
    app.type_text(&composer.at("label:To"), "bob@example.com")
        .unwrap();
    app.type_text(&composer.at("label:Subject"), "Hello Bob")
        .unwrap();
    app.type_text(&composer.at("label:Message"), "See you at noon.")
        .unwrap();
    app.press(&composer.at("Send")).unwrap();
    desktop.wait_closed(&composer);

    wait_until("the message is delivered", || !mail.delivered().is_empty());
    let sent = &mail.delivered()[0];
    let sent = parse(sent);
    assert_eq!(sent.subject(), Some("Hello Bob"));
    let to = sent.to().and_then(|to| to.first()?.address());
    assert_eq!(to, Some("bob@example.com"));
    let text = sent.body_text(0).unwrap_or_default();
    assert!(text.contains("See you at noon."), "{text}");
    wait_until("a copy is in Sent", || {
        mail.on_server("Sent") == ["Hello Bob"]
    });
}

#[test]
fn links_the_text_selected() {
    let mail = TestMail::start();
    let (mut desktop, main) = mail.open();
    let composer = compose(&mut desktop, &main);
    let app = &mut desktop.app;
    app.type_text(&composer.at("label:Message"), "the agenda")
        .unwrap();
    app.press_key("mod+a").unwrap();
    app.press(&composer.at(r"label:/^Link \(/")).unwrap();
    app.wait_for_within(&composer.at("label:Link"), WAIT)
        .unwrap();
    app.type_text(&composer.at("label:Link"), "https://example.com/agenda")
        .unwrap();
    app.press_key("enter").unwrap();
    app.wait_for_gone(&composer.at("label:Link"), WAIT).unwrap();
}

#[test]
fn replies_to_the_message_open() {
    let mail = TestMail::start();
    let (mut desktop, main) = mail.open();
    open_message(&mut desktop.app, "Lunch on Friday");
    desktop.app.press(&main.at("label:Reply")).unwrap();
    let composer = desktop.window("Re: Lunch on Friday");
    let app = &mut desktop.app;
    app.wait_for_within(&composer.at("label:To"), WAIT).unwrap();
    let to = app
        .screen()
        .input_text(&composer.at("label:To"))
        .unwrap()
        .map(str::to_owned);
    assert!(
        to.as_deref()
            .unwrap_or_default()
            .contains("bob@example.com"),
        "{to:?}"
    );

    app.type_text(&composer.at("label:Message"), "Noon works.")
        .unwrap();
    app.press(&composer.at("Send")).unwrap();
    desktop.wait_closed(&composer);

    wait_until("the reply is delivered", || !mail.delivered().is_empty());
    let sent = &mail.delivered()[0];
    let sent = parse(sent);
    assert_eq!(sent.subject(), Some("Re: Lunch on Friday"));
    let in_reply_to = sent.in_reply_to().and_then(|ids| ids.get(0));
    assert_eq!(in_reply_to, Some("0@example.com"));
    let text = sent.body_text(0).unwrap_or_default();
    assert!(text.contains("Noon works."), "{text}");
}

#[test]
fn a_closed_composer_keeps_what_was_written() {
    let mail = TestMail::start();
    let (mut desktop, main) = mail.open();
    let composer = compose(&mut desktop, &main);
    let app = &mut desktop.app;
    app.type_text(&composer.at("label:Subject"), "Ideas")
        .unwrap();
    app.type_text(&composer.at("label:Message"), "A few thoughts.")
        .unwrap();

    desktop.close(&composer);
    desktop.wait_closed(&composer);
    let app = &mut desktop.app;
    app.press(&main.at("Drafts")).unwrap();
    app.wait_for_within(&main.at("Ideas"), WAIT).unwrap();
    assert!(mail.delivered().is_empty());

    // Opened again from the drafts, it holds what was written.
    app.press(&main.at("Ideas")).unwrap();
    // The draft's pane slides in as the selection changes, not at once.
    app.wait_for_within(&main.at("label:Edit"), WAIT).unwrap();
    app.press(&main.at("Edit")).unwrap();
    let again = desktop.window("Ideas");
    let app = &mut desktop.app;
    app.wait_for_within(&again.at("A few thoughts."), WAIT)
        .unwrap();
    assert_eq!(
        app.screen().input_text(&again.at("label:Subject")).unwrap(),
        Some("Ideas")
    );
}

#[test]
fn quitting_saves_what_every_composer_holds() {
    let mail = TestMail::start();
    let (mut desktop, main) = mail.open();
    let mut composers = Vec::new();
    for subject in ["First", "Second"] {
        let composer = compose(&mut desktop, &main);
        desktop
            .app
            .type_text(&composer.at("label:Subject"), subject)
            .unwrap();
        composers.push(composer);
    }

    desktop.quit();
    for composer in &composers {
        desktop.wait_closed(composer);
    }
    desktop.wait_closed(&main);
    desktop.wait_quit();

    let mut saved: Vec<String> = mail
        .drafts_after_quitting()
        .into_iter()
        .map(|d| d.subject)
        .collect();
    saved.sort();
    assert_eq!(saved, ["First", "Second"]);
}
