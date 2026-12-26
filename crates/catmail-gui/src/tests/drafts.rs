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
    // Draft rows show their recipients (and the recipient's avatar) instead of the sender.
    app.wait_for_within("bob@example.com", WAIT).unwrap();
    app.wait_for_within("id:list >> text:B", WAIT).unwrap();
    assert!(app.screen().layout("id:list >> text:A").unwrap().is_none());
    assert!(
        !app.screen().texts().contains(&"Alice"),
        "the sender appeared in the Drafts list"
    );

    // One arriving while they are shown is listed too.
    mail.imap
        .state()
        .mailbox_mut("Drafts")
        .append_text("Another one", "Written there too.\r\n");
    let account = mail.account.expect("an account");
    pollster::block_on(mail.client.sync_account(account)).unwrap();
    app.wait_for_within("Another one", WAIT).unwrap();
}
