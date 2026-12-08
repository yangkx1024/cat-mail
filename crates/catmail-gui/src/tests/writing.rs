//! Headless tests for composing, sending, replying, link insertion, and draft persistence.

use super::{
    QUESTION, TestMail, WAIT, answer, asked, compose, parse, reopen_draft, reply, wait_until,
};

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
    let composer = reply(&mut desktop, &main);
    let app = &mut desktop.app;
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

    // Reopening from Drafts preserves unsaved text and subject.
    let again = reopen_draft(&mut desktop, &main, &composer, "Ideas");
    assert!(mail.delivered().is_empty());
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

#[test]
fn cc_bcc_shows_the_fields_and_focuses_cc() {
    let mail = TestMail::start();
    let (mut desktop, main) = mail.open();
    let composer = compose(&mut desktop, &main);
    let app = &mut desktop.app;
    app.press(&composer.at("Cc, Bcc")).unwrap();
    app.wait_for_within(&composer.at("label:Cc"), WAIT).unwrap();
    app.press_key("c").unwrap();
    assert_eq!(
        app.screen().input_text(&composer.at("label:Cc")).unwrap(),
        Some("c")
    );
}

/// Clicks quote-bar `button` and verifies the change persists across closing and reopening the draft.
fn quote_change_is_kept(button: &str) {
    let mail = TestMail::start();
    let (mut desktop, main) = mail.open();
    let composer = reply(&mut desktop, &main);
    let label = format!("label:{button}");
    let app = &mut desktop.app;
    app.wait_for_within(&composer.at(&label), WAIT).unwrap();
    app.press(&composer.at(&label)).unwrap();
    app.wait_for_gone(&composer.at(&label), WAIT).unwrap();
    let again = reopen_draft(&mut desktop, &main, &composer, "Re: Lunch on Friday");
    assert!(
        !desktop.app.screen().matches(&again.at(&label)).unwrap(),
        "the draft kept its quote apart"
    );
}

#[test]
fn a_quote_removed_stays_removed() {
    quote_change_is_kept("Remove quoted text");
}

#[test]
fn a_quote_answered_in_stays_in_the_text() {
    quote_change_is_kept("Respond inline");
}

#[test]
fn asks_in_the_composer_before_discarding_it() {
    let mail = TestMail::start();
    let (mut desktop, main) = mail.open();
    let composer = compose(&mut desktop, &main);
    let app = &mut desktop.app;
    app.press(&composer.at("label:Discard draft")).unwrap();
    let question = asked(app);
    assert!(question.contains("Discard this draft?"), "{question}");
    // Escape closes the question, not the composer behind it.
    app.press_key("escape").unwrap();
    app.wait_for_gone(QUESTION, WAIT).unwrap();
    assert!(app.screen().matches(&composer.at("label:To")).unwrap());

    app.press(&composer.at("label:Discard draft")).unwrap();
    answer(app, "Discard");
    desktop.wait_closed(&composer);
}
