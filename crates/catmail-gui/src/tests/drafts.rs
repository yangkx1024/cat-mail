//! Headless tests for the Drafts list combining local and server-side drafts.

use super::{TestMail, WAIT};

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

#[test]
fn sending_a_server_draft_removes_it_from_the_open_drafts_list() {
    let mail = TestMail::start();
    let account = mail.account.expect("an account");
    let uid = mail
        .imap
        .state()
        .mailbox_mut("Drafts")
        .append_text("From another client", "Written there.\r\n");
    pollster::block_on(mail.client.sync_account(account)).unwrap();

    let (mut desktop, main) = mail.open();
    let app = &mut desktop.app;
    app.press(&main.at("Drafts")).unwrap();
    app.wait_for_within("From another client", WAIT).unwrap();

    // Sending it from another client removes the draft from the server's Drafts folder.
    mail.imap.state().mailbox_mut("Drafts").expunge(uid);
    pollster::block_on(mail.client.sync_account(account)).unwrap();
    app.wait_for_gone(&main.at("From another client"), WAIT)
        .unwrap();
    assert!(
        !app.screen().shows("From another client"),
        "the sent draft stayed in the Drafts list"
    );
}
