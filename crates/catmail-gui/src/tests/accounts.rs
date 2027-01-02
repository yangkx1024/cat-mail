//! Headless tests for removing an account from Settings › Accounts.

use catmail_testkit::ServerState;

use super::{QUESTION, TestMail, WAIT, answer, asked, wait_until};

/// Opens Settings › Accounts and presses the first account's Remove account button:
/// alice@example.com's. Returns what is asked.
fn ask_to_remove_alice(app: &mut nsh_testing::Headless) -> String {
    app.press_key("mod+,").unwrap();
    app.press("Accounts").unwrap();
    app.wait_for_within("label:Remove account", WAIT).unwrap();
    app.press("label:Remove account >> nth=0").unwrap();
    asked(app)
}

#[test]
fn removes_an_account_and_its_mail_once_confirmed() {
    let mail = TestMail::start();
    let mut bob = ServerState::new("bob", "pw");
    bob.inbox().append_simple("Bob inbox");
    let (_bob_server, _bob_account) = mail.add_account(bob);
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("4 unread").unwrap();

    let question = ask_to_remove_alice(app);
    assert!(
        question.contains("Remove “alice@example.com”?"),
        "{question}"
    );
    assert!(
        question.contains("Nothing changes on the server."),
        "{question}"
    );
    answer(app, "Cancel");
    app.wait_for_gone(QUESTION, WAIT).unwrap();
    assert_eq!(mail.account_emails().len(), 2);

    app.press("label:Remove account >> nth=0").unwrap();
    answer(app, "Remove");
    wait_until("the account is gone", || {
        mail.account_emails() == ["bob@example.com"]
    });
    // From the settings and, behind them, from the sidebar and the list.
    app.wait_for_gone("alice@example.com", WAIT).unwrap();
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:settings", WAIT).unwrap();
    app.wait_for("1 unread").unwrap();
    assert!(app.shows("Bob inbox"));
    assert!(!app.shows("Weekend plans"));
    assert_eq!(
        mail.on_server("INBOX").len(),
        3,
        "the server keeps its mail"
    );
}

#[test]
fn removing_the_only_account_leaves_the_sign_in_page() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    ask_to_remove_alice(app);
    answer(app, "Remove");
    wait_until("the account is gone", || mail.account_emails().is_empty());
    app.wait_for_within("Sign in with password", WAIT).unwrap();
    assert!(!app.shows("Weekend plans"));
}
