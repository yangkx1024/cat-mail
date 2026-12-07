//! Backing up from the settings, and restoring a backup: where there is no account yet,
//! and over mail data that can't be opened.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use catmail_core::BackupScope;
use catmail_core::backup::{BackupOptions, Job, inspect, is_encrypted, unlock};
use nsh_testing::{DialogAnswer, Headless};

use super::{TestMail, WAIT, open_app_on, open_client};
use crate::shell;

/// A backup of [`TestMail::start`]'s account in `dir`, carrying a settings file.
fn backup_in(dir: &std::path::Path) -> std::path::PathBuf {
    backup_with(dir, None)
}

/// [`backup_in`], with the account's password in it if it has a passphrase.
fn backup_with(dir: &std::path::Path, passphrase: Option<&str>) -> std::path::PathBuf {
    backup_of(dir, BackupScope::Settings, passphrase)
}

/// [`backup_with`], of that scope: with the mail the account has synced, or without.
fn backup_of(
    dir: &std::path::Path,
    scope: BackupScope,
    passphrase: Option<&str>,
) -> std::path::PathBuf {
    let file = dir.join("mail.catmailbackup");
    let config = dir.join("made-with");
    std::fs::create_dir(&config).unwrap();
    std::fs::write(config.join("settings.json"), r#"{"from":"the backup"}"#).unwrap();
    let mail = TestMail::start();
    let options = BackupOptions {
        config_dir: Some(config),
        replace: false,
        passphrase: passphrase.map(Into::into),
        scope,
    };
    pollster::block_on(mail.client.back_up(&file, options, Job::new())).unwrap();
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
    app.press("Continue").unwrap();
    // By its name: the path isn't always where the file is (a Flatpak's portal).
    app.wait_for_within("Backed up to “mail.catmailbackup”", WAIT)
        .unwrap();
    let manifest = inspect(&file, None).unwrap();
    assert_eq!(manifest.accounts[0].email, "alice@example.com");
    assert!(!manifest.passwords);
    // The settings went once the file was picked: they cover what the window says.
    assert!(!app.screen().shows("Back up"));

    // A dialog closed without a file changes nothing, and the buttons work again.
    // The settings stay, too.
    app.on_pick_save_path(None).unwrap();
    app.press_key("mod+,").unwrap();
    app.press("Back up").unwrap();
    app.press("Continue").unwrap();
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
fn backs_up_with_the_mail_kept_here_when_asked_to() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("full.catmailbackup");
    app.on_pick_save_path(Some(file.clone())).unwrap();

    app.press_key("mod+,").unwrap();
    app.press("Back up").unwrap();
    app.wait_for_within("Include downloaded mail", WAIT)
        .unwrap();
    app.press("Include downloaded mail").unwrap();
    app.press("Continue").unwrap();
    app.wait_for_within("Backed up to “full.catmailbackup”", WAIT)
        .unwrap();
    let manifest = inspect(&file, None).unwrap();
    assert_eq!(manifest.scope, BackupScope::Full);
    assert!(manifest.counts.messages > 0);
    // What followed it went with it.
    assert!(!app.screen().shows("Backing up"));

    // Asked anew each time, and without the mail unless told.
    let other = dir.path().join("other.catmailbackup");
    app.on_pick_save_path(Some(other.clone())).unwrap();
    app.press_key("mod+,").unwrap();
    app.press("Back up").unwrap();
    app.press("Continue").unwrap();
    app.wait_for_within("Backed up to “other.catmailbackup”", WAIT)
        .unwrap();
    assert_eq!(inspect(&other, None).unwrap().scope, BackupScope::Settings);
}

/// The backup is held partway, for the test to look at what the window shows meanwhile:
/// a file it reads gives nothing until someone writes to it (a FIFO). Stopped before it
/// got there, it ends the same way, and the test waits for neither.
#[cfg(unix)]
#[test]
fn a_backup_with_the_mail_says_it_is_under_way_and_stops_when_cancelled() {
    let mail = TestMail::start();
    // A message read here: its file is kept, and goes into the backup.
    let account = pollster::block_on(mail.client.list_accounts()).unwrap()[0].id;
    let inbox = pollster::block_on(mail.client.find_folder(account, "INBOX")).unwrap();
    let listed = mail
        .client
        .list_messages(inbox.unwrap().id, catmail_core::ListQuery::new(1));
    let read = pollster::block_on(listed).unwrap()[0].id;
    pollster::block_on(mail.client.raw_message(read)).unwrap();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("held.catmailbackup");
    // One of the files the backup takes along is a pipe nobody writes to: the backup
    // waits to read it, for as long as the test likes.
    let blobs = mail.dir.path().join("blobs");
    let kept = std::fs::read_dir(&blobs).unwrap().find_map(|entry| {
        let within = entry.unwrap().path();
        if within.ends_with("tmp") {
            return None;
        }
        std::fs::read_dir(within).unwrap().next()
    });
    let blob = kept.expect("no mail kept here").unwrap().path();
    std::fs::remove_file(&blob).unwrap();
    let made = std::process::Command::new("mkfifo").arg(&blob).status();
    assert!(made.unwrap().success());
    app.on_pick_save_path(Some(file.clone())).unwrap();

    app.press_key("mod+,").unwrap();
    app.press("Back up").unwrap();
    app.press("Include downloaded mail").unwrap();
    app.press("Continue").unwrap();
    app.wait_for_within("Backing up", WAIT).unwrap();
    app.press("Cancel").unwrap();
    // Let it go on, whether it got as far as the pipe or gets there yet: it finds itself
    // stopped at the next thing it reads. Open for both, which waits for no other end,
    // and held until it is over: closed before the backup opened it, the backup would
    // wait again.
    let pipe = std::fs::File::options().read(true).write(true).open(&blob);
    app.wait_for_gone("Backing up", WAIT).unwrap();
    drop(pipe.unwrap());
    std::fs::remove_file(&blob).unwrap();

    // Nothing was backed up, and nothing went wrong.
    assert!(!file.exists());
    assert!(!app.screen().shows("Backed up to “held.catmailbackup”"));
    assert!(!app.screen().shows("Couldn't back up"));
    // The buttons work again.
    let again = dir.path().join("again.catmailbackup");
    app.on_pick_save_path(Some(again.clone())).unwrap();
    app.press_key("mod+,").unwrap();
    app.press("Back up").unwrap();
    app.press("Continue").unwrap();
    app.wait_for_within("Backed up to “again.catmailbackup”", WAIT)
        .unwrap();
}

#[test]
fn restores_a_backup_with_the_mail_in_it_and_starts_again() {
    let dir = tempfile::tempdir().unwrap();
    let file = backup_of(dir.path(), BackupScope::Full, None);

    let mail = TestMail::without_account();
    let (mut desktop, _main) = mail.open_window();
    *shell::lock(&shell::TEST_CONFIG_DIR) = Some(dir.path().join("config"));
    let app = &mut desktop.app;
    app.on_pick_paths(vec![file]).unwrap();
    app.answer_dialogs_myself();

    app.wait_for_within("Restore from a backup", WAIT).unwrap();
    app.press("Restore from a backup").unwrap();
    // The question says the mail needn't come from the servers.
    let question = asked(app);
    assert!(question.contains("alice@example.com"), "{question}");
    assert!(question.contains("comes with it"), "{question}");
    app.answer_dialog(DialogAnswer::Press("Restore and restart".into()))
        .unwrap();
    desktop.wait_quit();
    assert!(shell::RESTARTED.load(Ordering::SeqCst));
    drop(desktop);

    // The app that starts next has the mail before any sync.
    let client = open_client(mail.dir.path(), |b| b);
    assert!(client.restored());
    let account = pollster::block_on(client.list_accounts()).unwrap()[0].id;
    let inbox = pollster::block_on(client.find_folder(account, "INBOX")).unwrap();
    assert!(inbox.unwrap().total_count > 0);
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

/// The page without a mailbox asks in the window's dialogs, as every page does.
#[test]
fn asks_for_the_passphrase_over_mail_data_that_cannot_be_opened() {
    let dir = tempfile::tempdir().unwrap();
    let file = backup_with(dir.path(), Some("correct horse"));
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::write(data.join("catmail.db"), "no database at all").unwrap();

    let (_turn, mut desktop, _main) = open_app_on(&data);
    let app = &mut desktop.app;
    app.wait_for_within("Couldn't open the mail data", WAIT)
        .unwrap();
    app.on_pick_paths(vec![file]).unwrap();
    app.answer_dialogs_myself();
    // Given up on: the button works again.
    app.press("Restore from a backup").unwrap();
    app.wait_for_within("Passphrase of the backup", WAIT)
        .unwrap();
    app.press("Cancel").unwrap();
    assert!(!app.screen().shows("Passphrase of the backup"));

    app.press("Restore from a backup").unwrap();
    app.wait_for_within("Passphrase of the backup", WAIT)
        .unwrap();
    app.type_text("label:Passphrase of the backup", "correct horse")
        .unwrap();
    app.press("Continue").unwrap();
    let question = asked(app);
    assert!(question.contains("alice@example.com"), "{question}");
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
fn the_dialog_of_a_restore_is_gone_once_there_is_nothing_left_to_stop() {
    let dir = tempfile::tempdir().unwrap();
    let file = backup_of(dir.path(), BackupScope::Full, None);

    let mail = TestMail::without_account();
    let (mut desktop, _main) = mail.open_window();
    // No folder can be made under a file: the settings aren't written, and the app
    // says so before it starts again.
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
    let told = asked(app);
    assert!(told.contains("settings couldn't be restored"), "{told}");
    // The backup is staged: its Cancel would stop nothing.
    app.wait_for_gone("Restoring the backup", WAIT).unwrap();
    assert!(!shell::RESTARTED.load(Ordering::SeqCst));
    app.answer_dialog(DialogAnswer::Press("Restart".into()))
        .unwrap();
    desktop.wait_quit();
    assert!(shell::RESTARTED.load(Ordering::SeqCst));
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

#[test]
fn backs_up_with_the_passwords_under_a_passphrase_typed_twice() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sealed.catmailbackup");
    app.on_pick_save_path(Some(file.clone())).unwrap();

    app.press_key("mod+,").unwrap();
    app.press("Back up").unwrap();
    // Before any file is asked for; the passphrase only once the passwords go along.
    app.wait_for_within("Include passwords", WAIT).unwrap();
    assert!(!app.screen().shows("Passphrase again"));
    app.press("Include passwords").unwrap();
    // A slip in one of the two is caught here.
    app.type_text("label:Passphrase", "correct horse").unwrap();
    app.type_text("label:Passphrase again", "correct hrose")
        .unwrap();
    app.press("Continue").unwrap();
    app.wait_for_within("The two passphrases differ", WAIT)
        .unwrap();
    assert!(!file.exists());
    app.clear("label:Passphrase again").unwrap();
    app.type_text("label:Passphrase again", "correct horse")
        .unwrap();
    app.press("Continue").unwrap();
    app.wait_for_within("Backed up to “sealed.catmailbackup”", WAIT)
        .unwrap();

    assert!(is_encrypted(&file).unwrap());
    let key = unlock(&file, &"correct horse".into()).unwrap();
    let manifest = inspect(&file, Some(&key)).unwrap();
    assert!(manifest.passwords);
    assert_eq!(manifest.accounts[0].email, "alice@example.com");

    // Turned off and on again, the fields are empty, and so is what is taken from them.
    let hidden = dir.path().join("hidden.catmailbackup");
    app.on_pick_save_path(Some(hidden.clone())).unwrap();
    app.press_key("mod+,").unwrap();
    app.press("Back up").unwrap();
    app.wait_for_within("Include passwords", WAIT).unwrap();
    app.press("Include passwords").unwrap();
    app.type_text("label:Passphrase", "correct horse").unwrap();
    app.type_text("label:Passphrase again", "correct horse")
        .unwrap();
    app.press("Include passwords").unwrap();
    app.press("Include passwords").unwrap();
    app.press("Continue").unwrap();
    app.wait_for_within("Enter a passphrase", WAIT).unwrap();
    assert!(!hidden.exists());
    app.press("Cancel").unwrap();

    // Given up on at the question: nothing written, and the buttons work again.
    let other = dir.path().join("other.catmailbackup");
    app.on_pick_save_path(Some(other.clone())).unwrap();
    app.press_key("mod+,").unwrap();
    app.press("Back up").unwrap();
    app.wait_for_within("Include passwords", WAIT).unwrap();
    app.press("Cancel").unwrap();
    assert!(!app.screen().shows("Include passwords"));
    assert!(!other.exists());
    // Asked anew each time, and without them unless told.
    app.press("Back up").unwrap();
    app.wait_for_within("Include passwords", WAIT).unwrap();
    app.press("Continue").unwrap();
    app.wait_for_within("Backed up to “other.catmailbackup”", WAIT)
        .unwrap();
    assert!(!is_encrypted(&other).unwrap());
}

#[test]
fn restores_an_encrypted_backup_once_given_its_passphrase() {
    let dir = tempfile::tempdir().unwrap();
    let file = backup_with(dir.path(), Some("correct horse"));

    let mail = TestMail::without_account();
    let (mut desktop, _main) = mail.open_window();
    *shell::lock(&shell::TEST_CONFIG_DIR) = Some(dir.path().join("config"));
    let app = &mut desktop.app;
    app.on_pick_paths(vec![file]).unwrap();
    app.answer_dialogs_myself();

    // Given up on at the passphrase: nothing is asked, and the page is as it was.
    app.wait_for_within("Restore from a backup", WAIT).unwrap();
    app.press("Restore from a backup").unwrap();
    app.wait_for_within("Passphrase of the backup", WAIT)
        .unwrap();
    app.press("Cancel").unwrap();
    assert!(!app.screen().shows("Passphrase of the backup"));
    assert!(app.pending_dialog().is_none());

    // Another than its own is said to be, with the dialog left open to try again.
    app.press("Restore from a backup").unwrap();
    app.wait_for_within("Passphrase of the backup", WAIT)
        .unwrap();
    app.type_text("label:Passphrase of the backup", "correct hrose")
        .unwrap();
    app.press("Continue").unwrap();
    app.wait_for_within(
        "Couldn't open the backup: the passphrase isn't the one the backup was made with",
        WAIT,
    )
    .unwrap();
    app.clear("label:Passphrase of the backup").unwrap();
    app.type_text("label:Passphrase of the backup", "correct horse")
        .unwrap();
    app.press("Continue").unwrap();
    let question = asked(app);
    assert!(question.contains("alice@example.com"), "{question}");
    assert!(
        question.contains("The passwords are in the backup and come along"),
        "{question}"
    );
    app.answer_dialog(DialogAnswer::Press("Restore and restart".into()))
        .unwrap();
    desktop.wait_quit();
    assert!(shell::RESTARTED.load(Ordering::SeqCst));
    drop(desktop);

    restored_in(mail.dir.path());
}
