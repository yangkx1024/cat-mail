//! Headless tests for the Drafts list combining local and server-side drafts.

use super::{TestMail, WAIT, wait_until};
use crate::shell::headless::{Desktop, TestWindow};

#[test]
fn server_and_local_drafts_both_appear_in_drafts() {
    let mail = TestMail::start();
    mail.imap
        .state()
        .mailbox_mut("Drafts")
        .append_text("From another client", "Written there.\r\n");
    mail.local_draft("Local draft");

    let (mut desktop, main) = mail.open();
    let app = &mut desktop.app;
    app.press(&main.at("Drafts")).unwrap();
    app.wait_for_within("From another client", WAIT).unwrap();
    app.wait_for_within("Local draft", WAIT).unwrap();

    // One arriving while they are shown is listed too.
    mail.imap
        .state()
        .mailbox_mut("Drafts")
        .append_text("Another one", "Written there too.\r\n");
    let account = mail.account.expect("an account");
    pollster::block_on(mail.client.sync_account(account)).unwrap();
    app.wait_for_within("Another one", WAIT).unwrap();
}

/// Opens Drafts and the draft another client left there, up to its Edit button.
fn open_server_draft(desktop: &mut Desktop, main: &TestWindow, subject: &str) {
    let app = &mut desktop.app;
    app.press(&main.at("Drafts")).unwrap();
    let row = main.at(&format!("id:list >> text:{subject}"));
    app.wait_for_within(&row, WAIT).unwrap();
    app.press(&row).unwrap();
    app.wait_for_within(&main.at("label:Edit"), WAIT).unwrap();
}

/// Opens the draft another client left in Drafts in a composer, from its Edit button.
fn edit_server_draft(desktop: &mut Desktop, main: &TestWindow, subject: &str) -> TestWindow {
    open_server_draft(desktop, main, subject);
    desktop.app.press(&main.at("Edit")).unwrap();
    let composer = desktop.window(subject);
    desktop
        .app
        .wait_for_within(&composer.at("label:Send"), WAIT)
        .unwrap();
    composer
}

#[test]
fn a_server_draft_opens_in_the_composer_from_edit() {
    let mail = TestMail::start();
    let account = mail.server_draft(
        b"From: Alice <alice@example.com>\r\n\
          To: bob@example.com\r\n\
          Subject: From phone\r\n\
          Message-ID: <from-phone@example.com>\r\n\
          \r\n\
          Written there.\r\n",
    );
    let drafts = || pollster::block_on(mail.client.list_drafts(Some(account))).unwrap();
    let from_elsewhere =
        || pollster::block_on(mail.client.list_server_drafts(Some(account))).unwrap();

    let (mut desktop, main) = mail.open();
    let composer = edit_server_draft(&mut desktop, &main, "From phone");
    // The list has the local draft in the message's place: a row without the sender.
    let from_phone = main.at("id:list >> text:Alice");
    desktop.app.wait_for_gone(&from_phone, WAIT).unwrap();
    assert_eq!(drafts().len(), 1);
    assert_eq!(drafts()[0].subject, "From phone");
    assert!(
        from_elsewhere().is_empty(),
        "the local draft is listed in its place"
    );

    // Closed as it was opened, nothing is left of it here: the draft is the other
    // client's again, and the server was never asked to change.
    desktop.close(&composer);
    desktop.wait_closed(&composer);
    wait_until("the draft is another client's again", || {
        drafts().is_empty() && from_elsewhere().len() == 1
    });
    assert_eq!(mail.imap.state().received("APPEND"), 0);
    assert_eq!(mail.on_server("Drafts"), ["From phone"]);
    // The list has the message again: pressed sooner, the row is still the draft that is
    // gone, and nothing opens.
    desktop.app.wait_for_within(&from_phone, WAIT).unwrap();

    // Changed, it stays a draft of this client.
    let composer = edit_server_draft(&mut desktop, &main, "From phone");
    let app = &mut desktop.app;
    app.type_text(&composer.at("label:Message"), "And more.")
        .unwrap();
    desktop.close(&composer);
    desktop.wait_closed(&composer);
    wait_until("the draft is saved", || {
        drafts().len() == 1 && drafts()[0].text.contains("And more.")
    });
    assert!(from_elsewhere().is_empty());
}

/// The quote of a reply written elsewhere is shown below the editor, not put into it.
#[test]
fn the_quote_of_a_server_draft_is_kept_apart_in_the_composer() {
    let mail = TestMail::start();
    mail.server_draft(
        b"From: Alice <alice@example.com>\r\n\
          To: bob@example.com\r\n\
          Subject: Re: Plan\r\n\
          In-Reply-To: <plan@example.com>\r\n\
          Message-ID: <answer@example.com>\r\n\
          MIME-Version: 1.0\r\n\
          Content-Type: text/html; charset=utf-8\r\n\
          \r\n\
          <div>Thanks</div><div>On 2026-11-02, Bob wrote:</div>\
          <blockquote>Old plan</blockquote>\r\n",
    );

    let (mut desktop, main) = mail.open();
    let composer = edit_server_draft(&mut desktop, &main, "Re: Plan");
    let app = &mut desktop.app;
    app.wait_for_within(&composer.at("Quoted text"), WAIT)
        .unwrap();
    app.wait_for_within(&composer.at("label:Remove quoted text"), WAIT)
        .unwrap();
}

/// A recipient the other client left half typed is in the field to go on typing, and
/// doesn't keep a window that was only looked at from closing.
#[test]
fn an_unfinished_recipient_of_a_server_draft_is_in_its_field() {
    let mail = TestMail::start();
    let account = mail.server_draft(
        b"From: Alice <alice@example.com>\r\n\
          To: carol@example.com, bob\r\n\
          Subject: Half typed\r\n\
          Message-ID: <half-typed@example.com>\r\n\
          \r\n\
          Written there.\r\n",
    );

    let (mut desktop, main) = mail.open();
    let composer = edit_server_draft(&mut desktop, &main, "Half typed");
    let screen = desktop.app.screen();
    let to = screen.input_text(&composer.at("label:To")).unwrap();
    assert_eq!(to, Some("carol@example.com, bob"));

    desktop.close(&composer);
    desktop.wait_closed(&composer);
    wait_until("the draft is another client's again", || {
        pollster::block_on(mail.client.list_drafts(Some(account)))
            .unwrap()
            .is_empty()
    });
    assert_eq!(mail.imap.state().received("APPEND"), 0);
    assert_eq!(mail.on_server("Drafts"), ["Half typed"]);
}

/// The draft made of such a message has the recipient in its field every time it opens,
/// not only in the window that made it (the app may have gone down with that one open),
/// and a window that was only looked at closes without changing anything.
#[test]
fn an_unfinished_recipient_is_in_its_field_when_the_draft_opens_again() {
    let mail = TestMail::start();
    let account = mail.server_draft(
        b"From: Alice <alice@example.com>\r\n\
          To: carol@example.com, bob\r\n\
          Subject: Half typed\r\n\
          Message-ID: <half-typed@example.com>\r\n\
          \r\n\
          Written there.\r\n",
    );
    let message = pollster::block_on(mail.client.list_server_drafts(Some(account))).unwrap()[0].id;
    pollster::block_on(mail.client.import_server_draft(message)).unwrap();
    let drafts = || pollster::block_on(mail.client.list_drafts(Some(account))).unwrap();
    assert_eq!(drafts().len(), 1);

    let (mut desktop, main) = mail.open();
    let composer = edit_server_draft(&mut desktop, &main, "Half typed");
    let screen = desktop.app.screen();
    let to = screen.input_text(&composer.at("label:To")).unwrap();
    assert_eq!(to, Some("carol@example.com, bob"));

    desktop.close(&composer);
    desktop.wait_closed(&composer);
    assert_eq!(drafts().len(), 1, "a draft made before stays");
    assert_eq!(mail.imap.state().received("APPEND"), 0);
    assert_eq!(mail.on_server("Drafts"), ["Half typed"]);
}

/// Edit is for the draft the reader shows: with another message of its conversation
/// open, it would open one the user isn't looking at.
#[test]
fn edit_is_offered_while_the_reader_shows_the_draft() {
    let question = "From: Bob <bob@example.com>\r\nTo: Alice <alice@example.com>\r\n\
         Subject: Where to?\r\nDate: Sat, 17 Oct 2026 10:10:00 +0800\r\n\
         Message-ID: <q@x>\r\n\r\nWhich place did you mean?\r\n";
    let mail = TestMail::start_with_messages(&[question]);
    mail.server_draft(
        b"From: Alice <alice@example.com>\r\n\
          To: bob@example.com\r\n\
          Subject: Draft answer\r\n\
          Date: Sat, 17 Oct 2026 10:11:00 +0800\r\n\
          Message-ID: <d@x>\r\n\
          In-Reply-To: <q@x>\r\n\
          References: <q@x>\r\n\
          \r\n\
          Written there.\r\n",
    );

    let (mut desktop, main) = mail.open();
    open_server_draft(&mut desktop, &main, "Draft answer");
    let app = &mut desktop.app;
    app.press("id:reader-earlier >> text:1 earlier message")
        .unwrap();
    app.wait_for_within("id:reader-earlier >> text:Bob", WAIT)
        .unwrap();
    app.press("id:reader-earlier >> text:Bob").unwrap();
    app.wait_for_within("id:reader >> text:Where to?", WAIT)
        .unwrap();
    app.wait_for_gone(&main.at("label:Edit"), WAIT).unwrap();

    // Back on the row's own message, it is there again.
    app.press("id:list >> text:Draft answer").unwrap();
    app.wait_for_within(&main.at("label:Edit"), WAIT).unwrap();
}
