//! Headless tests for marking a message unread or flagged, and the list's filters.

use nsh_testing::Headless;

use super::{TestMail, WAIT, open_message, wait_until};

/// Whether "Lunch on Friday" has `flag` on the server.
fn has(mail: &TestMail, flag: &str) -> bool {
    let flags = mail.flags_on_server("INBOX", "Lunch on Friday");
    flags.iter().any(|f| f == flag)
}

/// Chooses `which` from the list's Filter menu.
fn filter(app: &mut Headless, which: &str) {
    app.press("label:Filter").unwrap();
    app.choose_menu_item(which).unwrap();
}

#[test]
fn marks_the_message_open_as_unread_again() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    open_message(app, "Lunch on Friday");
    app.wait_for("2 unread").unwrap();
    wait_until("the server has it read", || has(&mail, "\\Seen"));

    app.press("label:Mark as unread").unwrap();
    app.wait_for("3 unread").unwrap();
    wait_until("the server has it unread", || !has(&mail, "\\Seen"));
    app.wait_for_within("label:Mark as read", WAIT).unwrap();
}

#[test]
fn flags_the_message_open_and_takes_the_flag_off() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    open_message(app, "Lunch on Friday");
    app.press("label:Flag").unwrap();
    wait_until("the server has it flagged", || has(&mail, "\\Flagged"));
    app.wait_for_within("label:Remove flag", WAIT).unwrap();
    app.press("label:Remove flag").unwrap();
    wait_until("the server has the flag off", || !has(&mail, "\\Flagged"));
    app.wait_for_within("label:Flag", WAIT).unwrap();
}

#[test]
fn the_filter_shows_the_unread_the_read_or_the_flagged_alone() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    // One of the three read and flagged.
    open_message(app, "Lunch on Friday");
    app.wait_for("2 unread").unwrap();
    app.press("label:Flag").unwrap();
    app.wait_for_within("label:Remove flag", WAIT).unwrap();
    app.press_key("escape").unwrap();

    let others = ["Weekend plans", "Quarterly report"];
    for (which, listed) in [
        ("Unread", &others[..]),
        ("Read", &["Lunch on Friday"]),
        ("Flagged", &["Lunch on Friday"]),
        ("Unflagged", &others),
        (
            "All",
            &["Weekend plans", "Quarterly report", "Lunch on Friday"],
        ),
    ] {
        filter(app, which);
        let shown = |screen: &nsh_testing::Screen| {
            let subjects = super::INBOX.iter().map(|(subject, _)| *subject);
            subjects.into_iter().all(|subject| {
                let row = format!("id:list >> text:{subject}");
                screen.matches(&row).unwrap() == listed.contains(&subject)
            })
        };
        app.wait_until(&format!("the list shows the {which}"), WAIT, shown)
            .unwrap_or_else(|e| panic!("{e}"));
    }
}

#[test]
fn a_filter_with_nothing_to_show_says_so() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    filter(app, "Flagged");
    app.wait_for_within("No flagged messages", WAIT).unwrap();
    assert!(
        !app.screen()
            .matches("id:list >> text:Weekend plans")
            .unwrap()
    );
}
