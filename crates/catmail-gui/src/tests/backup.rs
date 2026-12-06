//! Backing up from the settings, and restoring a backup: where there is no account yet,
//! and over mail data that can't be opened.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use catmail_core::backup::{BackupOptions, inspect};
use nsh_testing::{DialogAnswer, Headless};

use super::{TestMail, WAIT, open_app_on, open_client};
use crate::shell;

/// A backup of [`TestMail::start`]'s account in `dir`, carrying a settings file.
fn backup_in(dir: &std::path::Path) -> std::path::PathBuf {
    let file = dir.join("mail.catmailbackup");
    let config = dir.join("made-with");
    std::fs::create_dir(&config).unwrap();
    std::fs::write(config.join("settings.json"), r#"{"from":"the backup"}"#).unwrap();
    let mail = TestMail::start();
    let options = BackupOptions {
        config_dir: Some(config),
        replace: false,
    };
    pollster::block_on(mail.client.back_up(&file, options)).unwrap();
    file
}

/// What the dialog the app shows next says, once it shows: one that comes of work off
/// the app's thread comes after the press is over. With
/// [`Headless::answer_dialogs_myself`].
fn asked(app: &mut Headless) -> String {
    let until = Instant::now() + WAIT;
    loop {
        if let Some(dialog) = app.pending_dialog() {
            let title = dialog.title.clone().unwrap_or_default();
            let message = dialog.message.clone().unwrap_or_default();
            return format!("{title}\n{message}");
        }
        assert!(Instant::now() < until, "the app didn't ask");
        app.next_change(Duration::from_millis(50)).unwrap();
    }
}

#[test]
fn backs_up_from_the_settings() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("mail.catmailbackup");
    // The dialog asked: a file that is there is the user's to replace.
    std::fs::write(&file, "an older one").unwrap();
    app.on_pick_save_path(Some(file.clone())).unwrap();

    app.press_key("mod+,").unwrap();
    app.press("Back up").unwrap();
    // By its name: the path isn't always where the file is (a Flatpak's portal).
    app.wait_for_within("Backed up to “mail.catmailbackup”", WAIT)
        .unwrap();
    let manifest = inspect(&file).unwrap();
    assert_eq!(manifest.accounts[0].email, "alice@example.com");
    assert!(!manifest.passwords);
    // The settings went once the file was picked: they cover what the window says.
    assert!(!app.screen().shows("Back up"));

    // A dialog closed without a file changes nothing, and the buttons work again.
    // The settings stay, too.
    app.on_pick_save_path(None).unwrap();
    app.press_key("mod+,").unwrap();
    app.press("Back up").unwrap();
    app.on_pick_paths(Vec::new()).unwrap();
    app.press("Restore").unwrap();
    // One that is no backup is said to be none, before anything is asked.
    let not = dir.path().join("notes.catmailbackup");
    std::fs::write(&not, "some notes").unwrap();
    app.on_pick_paths(vec![not]).unwrap();
    app.press("Restore").unwrap();
    app.wait_for_within(
        "Couldn't restore the backup: this file is not a catmail backup",
        WAIT,
    )
    .unwrap();
    assert!(!app.screen().shows("Restore"));
    assert_eq!(mail.account_emails(), ["alice@example.com"]);
}

#[test]
fn restores_a_backup_where_there_is_no_account_and_starts_again() {
    let dir = tempfile::tempdir().unwrap();
    let file = backup_in(dir.path());

    let mail = TestMail::without_account();
    let (mut desktop, _main) = mail.open_window();
    let config = dir.path().join("config");
    *shell::lock(&shell::TEST_CONFIG_DIR) = Some(config.clone());
    let app = &mut desktop.app;
    app.on_pick_paths(vec![file]).unwrap();
    app.answer_dialogs_myself();

    // Asked first, with what the backup has; turned down, nothing changes.
    app.wait_for_within("Restore from a backup", WAIT).unwrap();
    app.press("Restore from a backup").unwrap();
    let question = asked(app);
    assert!(question.contains("alice@example.com"), "{question}");
    assert!(question.contains("are put on this computer"), "{question}");
    app.answer_dialog(DialogAnswer::Press("Cancel".into()))
        .unwrap();
    assert!(mail.account_emails().is_empty());

    app.press("Restore from a backup").unwrap();
    asked(app);
    app.answer_dialog(DialogAnswer::Press("Restore and restart".into()))
        .unwrap();
    desktop.wait_quit();
    assert!(shell::RESTARTED.load(Ordering::SeqCst));
    drop(desktop);

    // The app that starts next has the backup's settings to read, and opens its
    // accounts.
    let settings = std::fs::read_to_string(config.join("settings.json")).unwrap();
    assert_eq!(settings, r#"{"from":"the backup"}"#);
    restored_in(mail.dir.path());
}

/// The app that starts next on `dir` opens the backup's account, and knows it was
/// restored.
fn restored_in(dir: &std::path::Path) {
    let client = open_client(dir, |b| b);
    assert!(client.restored());
    let accounts = pollster::block_on(client.list_accounts()).unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].email, "alice@example.com");
}

#[test]
fn restores_a_backup_over_mail_data_that_cannot_be_opened() {
    let dir = tempfile::tempdir().unwrap();
    let file = backup_in(dir.path());
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::write(data.join("catmail.db"), "no database at all").unwrap();

    let (_turn, mut desktop, _main) = open_app_on(&data);
    let app = &mut desktop.app;
    // The window says why there is no mailbox, and what can be done about it.
    app.wait_for_within("Couldn't open the mail data", WAIT)
        .unwrap();
    app.wait_for_within("database error: file is not a database", WAIT)
        .unwrap();
    // A file that is no backup leaves the page as it is, to pick another.
    let not = dir.path().join("notes.catmailbackup");
    std::fs::write(&not, "some notes").unwrap();
    app.on_pick_paths(vec![not]).unwrap();
    app.press("Restore from a backup").unwrap();
    app.wait_for_within(
        "Couldn't restore the backup: this file is not a catmail backup",
        WAIT,
    )
    .unwrap();

    app.on_pick_paths(vec![file]).unwrap();
    app.answer_dialogs_myself();
    app.press("Restore from a backup").unwrap();
    // What can't be opened is the user's all the same: the question says it goes.
    let question = asked(app);
    assert!(question.contains("alice@example.com"), "{question}");
    assert!(question.contains("replaces everything"), "{question}");
    app.answer_dialog(DialogAnswer::Press("Restore and restart".into()))
        .unwrap();
    desktop.wait_quit();
    assert!(shell::RESTARTED.load(Ordering::SeqCst));
    drop(desktop);

    restored_in(&data);
}

#[test]
fn says_that_the_settings_of_a_backup_could_not_be_written_and_starts_again() {
    let dir = tempfile::tempdir().unwrap();
    let file = backup_in(dir.path());

    let mail = TestMail::without_account();
    let (mut desktop, _main) = mail.open_window();
    // No folder can be made under a file.
    let in_the_way = dir.path().join("in-the-way");
    std::fs::write(&in_the_way, "").unwrap();
    *shell::lock(&shell::TEST_CONFIG_DIR) = Some(in_the_way.join("config"));
    let app = &mut desktop.app;
    app.on_pick_paths(vec![file]).unwrap();
    app.answer_dialogs_myself();

    app.wait_for_within("Restore from a backup", WAIT).unwrap();
    app.press("Restore from a backup").unwrap();
    asked(app);
    app.answer_dialog(DialogAnswer::Press("Restore and restart".into()))
        .unwrap();
    // Not a note that goes away: which half is restored, and why the other isn't.
    let told = asked(app);
    assert!(
        told.contains("The backup's settings couldn't be restored"),
        "{told}"
    );
    assert!(
        told.contains("The accounts, rules and drafts of the backup are restored"),
        "{told}"
    );
    assert!(told.contains("couldn't all be written ("), "{told}");
    assert!(!shell::RESTARTED.load(Ordering::SeqCst));
    // Its one button starts the app again: the accounts are staged whatever the user
    // does.
    app.answer_dialog(DialogAnswer::Press("Restart".into()))
        .unwrap();
    desktop.wait_quit();
    assert!(shell::RESTARTED.load(Ordering::SeqCst));
    drop(desktop);

    restored_in(mail.dir.path());
}

#[test]
fn a_restore_agreed_to_goes_on_when_its_window_is_closed() {
    let dir = tempfile::tempdir().unwrap();
    let file = backup_in(dir.path());

    let mail = TestMail::without_account();
    let (mut desktop, main) = mail.open_window();
    // The app stays without a window: left to the window that asked, the backup would
    // be staged and the app go on with mail data about to be replaced.
    shell::update_settings(|settings| settings.keep_running = true);
    desktop.app.on_pick_paths(vec![file]).unwrap();
    desktop.app.answer_dialogs_myself();
    desktop
        .app
        .wait_for_within("Restore from a backup", WAIT)
        .unwrap();
    desktop.app.press("Restore from a backup").unwrap();
    asked(&mut desktop.app);
    desktop
        .app
        .answer_dialog(DialogAnswer::Press("Restore and restart".into()))
        .unwrap();
    desktop.close(&main);

    desktop.wait_quit();
    assert!(shell::RESTARTED.load(Ordering::SeqCst));
    drop(desktop);
    restored_in(mail.dir.path());
}
