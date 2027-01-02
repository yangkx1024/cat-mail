//! Headless tests for attachments: attaching a file to a message written here, and saving
//! one from a message read.

use super::{TestMail, WAIT, compose, open_message, parse, wait_until};

/// A message from Bob with `figures.csv` attached.
const WITH_FIGURES: &str = "From: Bob <bob@example.com>\r\n\
    To: alice@example.com\r\n\
    Subject: The figures\r\n\
    Date: Sat, 17 Oct 2026 10:00:00 +0800\r\n\
    Message-ID: <figures@example.com>\r\n\
    MIME-Version: 1.0\r\n\
    Content-Type: multipart/mixed; boundary=\"cut\"\r\n\
    \r\n\
    --cut\r\n\
    Content-Type: text/plain; charset=utf-8\r\n\
    \r\n\
    Attached.\r\n\
    --cut\r\n\
    Content-Type: text/csv; name=\"figures.csv\"\r\n\
    Content-Disposition: attachment; filename=\"figures.csv\"\r\n\
    \r\n\
    q1,q2\r\n1,2\r\n\
    --cut--\r\n";

#[test]
fn sends_a_file_attached_in_the_composer() {
    let mail = TestMail::start();
    let (mut desktop, main) = mail.open();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("notes.txt");
    std::fs::write(&file, "Bring the maps.\n").unwrap();
    let composer = compose(&mut desktop, &main);
    let app = &mut desktop.app;
    app.on_open_dialog(vec![file]).unwrap();
    app.type_text(&composer.at("label:To"), "bob@example.com")
        .unwrap();
    app.type_text(&composer.at("label:Subject"), "Notes")
        .unwrap();
    app.press(&composer.at("label:Attach files")).unwrap();
    app.wait_for_within(&composer.at(r"text:/^notes\.txt · /"), WAIT)
        .unwrap();
    app.press(&composer.at("Send")).unwrap();
    desktop.wait_closed(&composer);

    wait_until("the message is delivered", || !mail.delivered().is_empty());
    let sent = &mail.delivered()[0];
    let sent = parse(sent);
    let attached: Vec<_> = sent.attachments().collect();
    assert_eq!(attached.len(), 1);
    assert_eq!(attached[0].attachment_name(), Some("notes.txt"));
    assert_eq!(attached[0].decoded().as_ref(), b"Bring the maps.\n");
}

#[test]
fn saves_an_attachment_of_the_message_open() {
    let mail = TestMail::start_with_messages(&[WITH_FIGURES]);
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("kept.csv");
    app.on_save_dialog(Some(file.clone())).unwrap();
    open_message(app, "The figures");
    let chip = r"id:reader >> text:/^figures\.csv · /";
    app.wait_for_within(chip, WAIT).unwrap();
    app.press(chip).unwrap();
    app.wait_for_within("text:Saved “kept.csv”", WAIT).unwrap();
    // Under the name chosen, not the attachment's own.
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "q1,q2\r\n1,2");
}
