//! The sign-in page's ways in: a provider in the browser, or a password; and signing an
//! account in again: to its provider, or with its password given again.

use catmail_core::OAuthProvider;
use catmail_core::test_support::PERSONAL_TENANT;
use nsh_core::Checked;
use nsh_testing::Headless;

use super::{TestMail, WAIT};

#[test]
fn signs_in_with_a_password() {
    let mail = TestMail::without_account();
    let (mut desktop, _main) = mail.open_window();
    let app = &mut desktop.app;
    // The build's providers come first.
    app.wait_for_within("Sign in with password", WAIT).unwrap();
    app.press("Sign in with password").unwrap();
    app.type_text("label:Email", "alice@example.com").unwrap();
    app.type_text("label:Password", "pw").unwrap();
    app.type_text("label:Username", "alice").unwrap();
    for (n, port) in [mail.imap.port(), mail.smtp.port()].into_iter().enumerate() {
        app.type_text(&format!("label:Server >> nth={n}"), "127.0.0.1")
            .unwrap();
        app.type_text(&format!("label:Port >> nth={n}"), &port.to_string())
            .unwrap();
        app.press(&format!("label:None >> nth={n}")).unwrap();
    }
    app.press("Sign in").unwrap();
    // Background sync brings the account's messages.
    app.wait_for_within("Weekend plans", WAIT).unwrap();
    assert!(app.shows("alice@example.com"));
}

#[test]
fn settings_add_another_account() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for_within("Weekend plans", WAIT).unwrap();
    app.press_key("mod+,").unwrap();
    app.press("Accounts").unwrap();
    app.press("Add account").unwrap();
    app.wait_for_within("Sign in with password", WAIT).unwrap();
    // The dialog closed for the page, whose corner goes back to the mailbox.
    app.press("label:Back").unwrap();
    app.wait_for_gone("Sign in with password", WAIT).unwrap();
    assert!(app.shows("Weekend plans"));
}

/// Presses `button`, and signs in on the page it opens in the browser.
fn sign_in(mail: &TestMail, app: &mut Headless, button: &str) {
    let url = mail.provider_page(app, |app| app.press(button).unwrap());
    mail.sign_in_in_the_browser(&url);
}

#[test]
fn signs_in_with_google_in_the_browser() {
    let mail = TestMail::signing_in_with(OAuthProvider::Google);
    let (mut desktop, _main) = mail.open_window();
    let app = &mut desktop.app;
    app.wait_for_within("Sign in with Google", WAIT).unwrap();

    // The password form, and back.
    app.press("Sign in with password").unwrap();
    app.wait_for_within("label:Email", WAIT).unwrap();
    app.press("label:Back").unwrap();
    // The first account's page has nothing to go back to.
    app.wait_for_within("Sign in with Google", WAIT).unwrap();
    assert!(!app.screen().matches("label:Back").unwrap());

    // Given up while the browser has the page: the choice again.
    mail.provider_page(app, |app| app.press("Sign in with Google").unwrap());
    app.wait_for_within("Open the page again", WAIT).unwrap();
    app.press("label:Back").unwrap();

    sign_in(&mail, app, "Sign in with Google");
    // Background sync brings the account's messages.
    app.wait_for_within("Weekend plans", WAIT).unwrap();
    assert_eq!(mail.account_emails(), ["alice@example.com"]);
}

#[test]
fn chooses_the_address_a_microsoft_account_sends_as() {
    let mail = TestMail::signing_in_with(OAuthProvider::Microsoft);
    let provider = mail.provider.as_ref().unwrap();
    provider.endpoint.state().id_claims =
        format!(r#"{{"preferred_username":"alice@example.com","tid":"{PERSONAL_TENANT}"}}"#);
    provider.graph.state().profile_emails =
        vec!["alice@outlook.com".into(), "al@hotmail.com".into()];
    let (mut desktop, _main) = mail.open_window();
    let app = &mut desktop.app;
    app.wait_for_within("Sign in with Microsoft", WAIT).unwrap();
    sign_in(&mail, app, "Sign in with Microsoft");

    app.wait_for_within("Another address", WAIT).unwrap();
    // The first preselected, and screen readers told which.
    let checked = |app: &Headless, label: &str| {
        app.screen()
            .accessibility_state(&format!("role:radio[{label}]"))
            .unwrap()
            .checked
    };
    assert_eq!(checked(app, "alice@outlook.com"), Some(Checked::True));
    assert_eq!(checked(app, "al@hotmail.com"), Some(Checked::False));
    app.press("Another address").unwrap();
    app.press("Continue").unwrap();
    app.wait_for_within("Type the address to send as.", WAIT)
        .unwrap();
    app.press("al@hotmail.com").unwrap();
    assert_eq!(checked(app, "al@hotmail.com"), Some(Checked::True));
    assert_eq!(checked(app, "Another address"), Some(Checked::False));
    app.press("Continue").unwrap();
    app.wait_for_within("Weekend plans", WAIT).unwrap();
    assert_eq!(mail.account_emails(), ["al@hotmail.com"]);
}

#[test]
fn signs_in_again_once_the_sign_in_ended() {
    let mail = TestMail::signing_in_with(OAuthProvider::Google);
    let (mut desktop, _main) = mail.open_window();
    let app = &mut desktop.app;
    app.wait_for_within("Sign in with Google", WAIT).unwrap();
    sign_in(&mail, app, "Sign in with Google");
    app.wait_for_within("Weekend plans", WAIT).unwrap();

    // The servers stop taking the token, and the provider won't hand out another.
    let endpoint = &mail.provider.as_ref().unwrap().endpoint;
    endpoint.state().fail = Some((
        400,
        r#"{"error":"invalid_grant","error_description":"Token has been expired or revoked."}"#
            .into(),
    ));
    {
        let mut imap = mail.imap.state();
        imap.password = "newer-token".into();
        // Logging in again: the one open got in.
        imap.drop_open_connections();
    }
    mail.smtp.state().password = "newer-token".into();
    endpoint.state().access_token = Some("newer-token".into());
    app.press_key("F5").unwrap();
    app.wait_for_within("Sign in to alice@example.com again", WAIT)
        .unwrap();

    endpoint.state().fail = None;
    sign_in(&mail, app, "Sign in again");
    app.wait_for_gone("Sign in again", WAIT).unwrap();
    app.wait_for_gone("Sign in to alice@example.com again", WAIT)
        .unwrap();
}

#[test]
fn takes_a_password_again_once_the_server_rejects_it() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    // The password was changed at the provider: logging in again fails.
    let change_password = |password: &str| {
        let mut imap = mail.imap.state();
        imap.password = password.into();
        imap.drop_open_connections();
    };
    change_password("newer");
    app.press_key("F5").unwrap();
    app.wait_for_within("Can't sign in to alice@example.com", WAIT)
        .unwrap();

    app.press("Enter password").unwrap();
    let field = "label:Password for alice@example.com";
    app.wait_for_within(field, WAIT).unwrap();
    // A wrong one, taken as typed (a name of spaces only is none): the dialog says so
    // and stays, and nothing is stored.
    app.type_text(field, "  ").unwrap();
    app.press("Save").unwrap();
    app.wait_for_within("text:/^Couldn't sign in: /", WAIT)
        .unwrap();
    app.clear(field).unwrap();
    app.type_text(field, "newer").unwrap();
    app.press("Save").unwrap();
    app.wait_for_gone(field, WAIT).unwrap();
    app.wait_for_gone("Enter password", WAIT).unwrap();
    assert_eq!(app.screen().count("id:sidebar-note"), Ok(0));

    // Before the server finds out, from the settings: changed there again.
    change_password("newest");
    app.press_key("mod+,").unwrap();
    app.press("Accounts").unwrap();
    app.press("label:Change password").unwrap();
    app.wait_for_within(field, WAIT).unwrap();
    app.type_text(field, "newest").unwrap();
    app.press_key("enter").unwrap();
    // The server took it: a wrong one keeps the dialog open.
    app.wait_for_gone(field, WAIT).unwrap();
    assert!(app.screen().matches("label:Change password").unwrap());
}
