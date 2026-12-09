//! Headless tests for creating, renaming, deleting, and folding folders in the sidebar.

use super::{QUESTION, TestMail, WAIT, answer, wait_until};

#[test]
fn folders_are_made_renamed_and_deleted_from_the_sidebar() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;

    app.right_click("text:alice@example.com >> nth=0").unwrap();
    app.choose_menu_item("New folder").unwrap();
    app.type_text("label:New folder", "Projects").unwrap();
    app.press("Create").unwrap();
    app.wait_for_gone("label:New folder", WAIT).unwrap();
    app.wait_for_within("Projects", WAIT).unwrap();
    assert!(mail.has_folder("Projects"));

    app.right_click("Projects").unwrap();
    app.choose_menu_item("Rename").unwrap();
    let rename = "label:Rename “Projects”";
    app.clear(rename).unwrap();
    app.type_text(rename, "Clients").unwrap();
    app.submit(rename).unwrap();
    app.wait_for_within("Clients", WAIT).unwrap();
    app.wait_for_gone("Projects", WAIT).unwrap();
    assert!(mail.has_folder("Clients") && !mail.has_folder("Projects"));

    app.right_click("Clients").unwrap();
    app.choose_menu_item("Delete").unwrap();
    // The question is answered first: Settings would open over it.
    app.wait_for_within(QUESTION, WAIT).unwrap();
    app.press_key("mod+,").unwrap();
    assert!(
        !app.screen().shows("Back up"),
        "Settings opened over the question"
    );
    answer(app, "Delete");
    app.wait_for_gone("Clients", WAIT).unwrap();
    wait_until("Clients is deleted on the server", || {
        !mail.has_folder("Clients")
    });
}

#[test]
fn a_folder_menu_closes_when_its_folder_is_deleted() {
    let mail = TestMail::start();
    let account = mail.account.unwrap();
    let folder = pollster::block_on(mail.client.create_folder(account, None, "Projects")).unwrap();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for_within("Projects", WAIT).unwrap();
    app.right_click("Projects").unwrap();
    assert!(app.menu().is_some());
    // A refresh that keeps the folder leaves its menu open.
    pollster::block_on(mail.client.create_folder(account, None, "Clients")).unwrap();
    app.wait_for_within("Clients", WAIT).unwrap();
    assert!(app.menu().is_some(), "a refresh closed the menu");
    pollster::block_on(mail.client.delete_folder(folder.id)).unwrap();
    app.wait_for_gone("Projects", WAIT).unwrap();
    assert!(
        app.menu().is_none(),
        "the menu of a deleted folder stayed open"
    );
}

#[test]
fn accounts_and_folders_fold_and_unfold() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    let new_folder = |app: &mut nsh_testing::Headless, on: &str, label: &str, name: &str| {
        app.right_click(on).unwrap();
        app.choose_menu_item("New folder").unwrap();
        app.type_text(label, name).unwrap();
        app.press("Create").unwrap();
        app.wait_for_gone(label, WAIT).unwrap();
        app.wait_for_within(name, WAIT).unwrap();
    };
    new_folder(
        app,
        "text:alice@example.com >> nth=0",
        "label:New folder",
        "Projects",
    );
    new_folder(app, "Projects", "label:New folder in “Projects”", "2026");

    app.press("label:Collapse Projects").unwrap();
    app.wait_for_gone("2026", WAIT).unwrap();
    app.press("label:Expand Projects").unwrap();
    app.wait_for_within("2026", WAIT).unwrap();

    // Collapsing an account hides its folders and subfolders, and expanding restores their prior state.
    app.press("text:alice@example.com >> nth=0").unwrap();
    app.wait_for_gone("Projects", WAIT).unwrap();
    app.wait_for_gone("2026", WAIT).unwrap();
    app.press("text:alice@example.com >> nth=0").unwrap();
    app.wait_for_within("Projects", WAIT).unwrap();
    app.wait_for_within("2026", WAIT).unwrap();

    // Double-clicking a folder row toggles its expansion in addition to selecting it.
    app.press("Projects").unwrap();
    app.press("Projects").unwrap();
    app.wait_for_gone("2026", WAIT).unwrap();
    app.press("label:Expand Projects").unwrap();
    app.wait_for_within("2026", WAIT).unwrap();

    // Clicking the account chevron toggles folding while keeping the selected folder open in the list.
    app.press("label:Collapse alice@example.com").unwrap();
    app.wait_for_within("label:Expand alice@example.com", WAIT)
        .unwrap();
    app.wait_for_gone("2026", WAIT).unwrap();
    app.press("label:Expand alice@example.com").unwrap();
    app.wait_for_within("2026", WAIT).unwrap();
}

/// Verifies that the sidebar status note element is omitted when there is no connection note.
#[test]
fn the_sidebar_has_no_empty_note() {
    let mail = TestMail::start();
    let (desktop, _main) = mail.open();
    assert_eq!(desktop.app.screen().count("id:sidebar-note"), Ok(0));
}
