//! Headless tests for creating backups from Settings and restoring backups from onboarding or startup error screens.

use std::sync::atomic::Ordering;

use catmail_core::BackupScope;
use catmail_core::backup::{BackupOptions, Job, inspect, is_encrypted, unlock};
use nsh_engine::{Points, Size};

use super::{QUESTION, TestMail, WAIT, answer, asked, open_app_on, open_client};
use crate::shell;

/// Creates a settings-only backup of [`TestMail::start`] in `dir`.
fn backup_in(dir: &std::path::Path) -> std::path::PathBuf {
    backup_with(dir, None)
}

/// Creates a settings-only backup, encrypted with `passphrase` when provided.
fn backup_with(dir: &std::path::Path, passphrase: Option<&str>) -> std::path::PathBuf {
    backup_of(dir, BackupScope::Settings, passphrase)
}

/// Creates a backup with the given `scope` and optional `passphrase`.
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

#[test]
fn a_note_hovered_in_the_settings_still_expires_after_they_close() {
    let mail = TestMail::start();
    // The clock is the test's to move: a note stays for seconds.
    let (mut desktop, _main) = mail.open_on_held_clock();
    let app = &mut desktop.app;
    let dir = tempfile::tempdir().unwrap();
    app.on_save_dialog(Some(dir.path().join("mail.catmailbackup")))
        .unwrap();
    app.press_key("mod+,").unwrap();
    app.press("Back up").unwrap();
    app.press("Continue").unwrap();
    let note = "text:Backed up to “mail.catmailbackup”";
    app.wait_for_within(&format!("role:dialog >> {note}"), WAIT)
        .unwrap();
    // Longer than any note stays.
    let long = std::time::Duration::from_secs(10);
    // Hovering holds the note; closing the settings moves it to the window, where nothing is
    // hovered, so it times out as usual.
    app.hover(note).unwrap();
    app.run_for(long).unwrap();
    assert!(app.screen().matches(note).unwrap(), "a hovered note left");
    app.press_key("escape").unwrap();
    app.wait_for_gone("role:dialog", WAIT).unwrap();
    app.hover("Inbox >> nth=0").unwrap();
    assert!(app.screen().matches(note).unwrap());
    app.run_for(long).unwrap();
    app.wait_for_gone(note, WAIT).unwrap();
}

#[test]
fn backs_up_from_the_settings() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("mail.catmailbackup");
    // Pre-create the file so the save dialog simulates confirming an overwrite.
    std::fs::write(&file, "an older one").unwrap();
    app.on_save_dialog(Some(file.clone())).unwrap();

    app.press_key("mod+,").unwrap();
    app.press("Back up").unwrap();
    app.press("Continue").unwrap();
    // The note shows in the settings, which stay open: toasts follow the newest dialog.
    // Assert only the filename because sandbox portals (e.g., Flatpak) hide the real path.
    app.wait_for_within(
        "role:dialog >> text:Backed up to “mail.catmailbackup”",
        WAIT,
    )
    .unwrap();
    let manifest = inspect(&file, None).unwrap();
    assert_eq!(manifest.accounts[0].email, "alice@example.com");
    assert!(!manifest.passwords);
    assert!(app.screen().shows("Back up"));

    // Cancelling either save or open file pickers leaves state unchanged and re-enables buttons.
    app.on_save_dialog(None).unwrap();
    app.press("Back up").unwrap();
    app.press("Continue").unwrap();
    app.on_open_dialog(Vec::new()).unwrap();
    app.press("Restore").unwrap();
    // Selecting an invalid file shows an error immediately without prompting for confirmation.
    let not = dir.path().join("notes.catmailbackup");
    std::fs::write(&not, "some notes").unwrap();
    app.on_open_dialog(vec![not]).unwrap();
    app.press("Restore").unwrap();
    app.wait_for_within(
        "role:dialog >> text:Couldn't restore the backup: this file is not a catmail backup",
        WAIT,
    )
    .unwrap();
    assert!(app.screen().shows("Restore"));
    assert_eq!(mail.account_emails(), ["alice@example.com"]);
}

#[test]
fn asks_over_the_settings_before_restoring_from_them() {
    let dir = tempfile::tempdir().unwrap();
    let file = backup_in(dir.path());
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.on_open_dialog(vec![file]).unwrap();

    app.press_key("mod+,").unwrap();
    app.press("Restore").unwrap();
    let question = asked(app);
    assert!(question.contains("alice@example.com"), "{question}");
    // The question is the topmost layer: Escape closes it and leaves the settings open.
    app.press_key("escape").unwrap();
    app.wait_for_gone(QUESTION, WAIT).unwrap();
    assert!(app.screen().shows("Restore"));
    assert_eq!(mail.account_emails(), ["alice@example.com"]);
}

#[test]
fn a_restore_question_keeps_its_buttons_in_a_short_window() {
    let dir = tempfile::tempdir().unwrap();
    let file = backup_in(dir.path());
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.on_open_dialog(vec![file]).unwrap();
    // Shorter than the question with all its description: that scrolls, the buttons stay.
    let height = 200.0;
    app.set_viewport(Size::new(Points(480.0), Points(height)))
        .unwrap();
    app.press_key("mod+,").unwrap();
    app.press("Restore").unwrap();
    asked(app);
    let restore = format!("{QUESTION} >> role:button[Restore and restart]");
    let shown = app.screen().layout(&restore).unwrap().unwrap();
    let bottom = shown.bounds.origin.y.0 + shown.bounds.size.height.0;
    assert!(!shown.clipped && bottom <= height, "{shown:?}");
}

#[test]
fn backs_up_with_the_mail_kept_here_when_asked_to() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("full.catmailbackup");
    app.on_save_dialog(Some(file.clone())).unwrap();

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
    // Verify the backup progress overlay closed once completion finished.
    assert!(!app.screen().shows("Backing up"));

    // Opening Back up again must reset the scope checkbox to settings-only.
    let other = dir.path().join("other.catmailbackup");
    app.on_save_dialog(Some(other.clone())).unwrap();
    app.press_key("mod+,").unwrap();
    app.press("Back up").unwrap();
    app.press("Continue").unwrap();
    app.wait_for_within("Backed up to “other.catmailbackup”", WAIT)
        .unwrap();
    assert_eq!(inspect(&other, None).unwrap().scope, BackupScope::Settings);
}

/// Blocks backup progress mid-flight by replacing a blob with an unopened FIFO so the test can verify the progress UI and cancellation.
#[cfg(unix)]
#[test]
fn a_backup_with_the_mail_says_it_is_under_way_and_stops_when_cancelled() {
    let mail = TestMail::start();
    // Fetch one raw message so a blob file exists to include in the full backup.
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
    // Replace one blob with a FIFO so the backup pauses until the test unblocks it.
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
    app.on_save_dialog(Some(file.clone())).unwrap();

    app.press_key("mod+,").unwrap();
    app.press("Back up").unwrap();
    app.press("Include downloaded mail").unwrap();
    app.press("Continue").unwrap();
    app.wait_for_within("Backing up", WAIT).unwrap();
    app.press("Cancel").unwrap();
    // Open the FIFO read-write (non-blocking) and hold it open until the job exits so the
    // backup unblocks and observes cancellation.
    let pipe = std::fs::File::options().read(true).write(true).open(&blob);
    app.wait_for_gone("Backing up", WAIT).unwrap();
    drop(pipe.unwrap());
    std::fs::remove_file(&blob).unwrap();

    // Cancellation must neither write the output file nor show a failure toast.
    assert!(!file.exists());
    assert!(!app.screen().shows("Backed up to “held.catmailbackup”"));
    assert!(!app.screen().shows("Couldn't back up"));
    // Confirm Settings remains interactive after cancellation.
    let again = dir.path().join("again.catmailbackup");
    app.on_save_dialog(Some(again.clone())).unwrap();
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
    app.on_open_dialog(vec![file]).unwrap();

    app.wait_for_within("Restore from a backup", WAIT).unwrap();
    app.press("Restore from a backup").unwrap();
    // Confirm the prompt notes that downloaded mail is included.
    let question = asked(app);
    assert!(question.contains("alice@example.com"), "{question}");
    assert!(question.contains("comes with it"), "{question}");
    answer(app, "Restore and restart");
    desktop.wait_quit();
    assert!(shell::RESTARTED.load(Ordering::SeqCst));
    drop(desktop);

    // Verify the restored client contains synced INBOX counts without syncing again.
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
    app.on_open_dialog(vec![file]).unwrap();

    // Declining the confirmation prompt leaves no accounts configured.
    app.wait_for_within("Restore from a backup", WAIT).unwrap();
    app.press("Restore from a backup").unwrap();
    let question = asked(app);
    assert!(question.contains("alice@example.com"), "{question}");
    assert!(question.contains("are put on this computer"), "{question}");
    answer(app, "Cancel");
    assert!(mail.account_emails().is_empty());

    app.press("Restore from a backup").unwrap();
    asked(app);
    answer(app, "Restore and restart");
    desktop.wait_quit();
    assert!(shell::RESTARTED.load(Ordering::SeqCst));
    drop(desktop);

    // Verify settings from the backup were written and the account opens on restart.
    let settings = std::fs::read_to_string(config.join("settings.json")).unwrap();
    assert_eq!(settings, r#"{"from":"the backup"}"#);
    restored_in(mail.dir.path());
}

/// Opens a client on `dir` and verifies it reports `restored() == true` with Alice's account.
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
    // Verify the startup failure view displays the database error and restore option.
    app.wait_for_within("Couldn't open the mail data", WAIT)
        .unwrap();
    app.wait_for_within("database error: file is not a database", WAIT)
        .unwrap();
    // Selecting an invalid file shows an error while keeping the recovery page open.
    let not = dir.path().join("notes.catmailbackup");
    std::fs::write(&not, "some notes").unwrap();
    app.on_open_dialog(vec![not]).unwrap();
    app.press("Restore from a backup").unwrap();
    app.wait_for_within(
        "Couldn't restore the backup: this file is not a catmail backup",
        WAIT,
    )
    .unwrap();

    app.on_open_dialog(vec![file]).unwrap();
    app.press("Restore from a backup").unwrap();
    // Verify the confirmation warns that restoring replaces existing data.
    let question = asked(app);
    assert!(question.contains("alice@example.com"), "{question}");
    assert!(question.contains("replaces everything"), "{question}");
    answer(app, "Restore and restart");
    desktop.wait_quit();
    assert!(shell::RESTARTED.load(Ordering::SeqCst));
    drop(desktop);

    restored_in(&data);
}

/// Verifies that the passphrase modal works from the startup error recovery page.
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
    app.on_open_dialog(vec![file]).unwrap();
    // Cancelling the passphrase prompt re-enables Restore.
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
    answer(app, "Restore and restart");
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
    // Point config dir beneath a regular file so writing settings fails.
    let in_the_way = dir.path().join("in-the-way");
    std::fs::write(&in_the_way, "").unwrap();
    *shell::lock(&shell::TEST_CONFIG_DIR) = Some(in_the_way.join("config"));
    let app = &mut desktop.app;
    app.on_open_dialog(vec![file]).unwrap();

    app.wait_for_within("Restore from a backup", WAIT).unwrap();
    app.press("Restore from a backup").unwrap();
    asked(app);
    answer(app, "Restore and restart");
    // Show a blocking modal explaining that mail data succeeded while settings failed.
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
    // Restarting still opens the restored accounts staged in the data directory.
    answer(app, "Restart");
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
    // Point config dir beneath a regular file to trigger a partial-restore error dialog.
    let in_the_way = dir.path().join("in-the-way");
    std::fs::write(&in_the_way, "").unwrap();
    *shell::lock(&shell::TEST_CONFIG_DIR) = Some(in_the_way.join("config"));
    let app = &mut desktop.app;
    app.on_open_dialog(vec![file]).unwrap();

    app.wait_for_within("Restore from a backup", WAIT).unwrap();
    app.press("Restore from a backup").unwrap();
    asked(app);
    answer(app, "Restore and restart");
    let told = asked(app);
    assert!(told.contains("settings couldn't be restored"), "{told}");
    // Hide the progress overlay once staging completes so Cancel cannot be pressed.
    app.wait_for_gone("Restoring the backup", WAIT).unwrap();
    assert!(!shell::RESTARTED.load(Ordering::SeqCst));
    answer(app, "Restart");
    desktop.wait_quit();
    assert!(shell::RESTARTED.load(Ordering::SeqCst));
}

#[test]
fn a_restore_agreed_to_goes_on_when_its_window_is_closed() {
    let dir = tempfile::tempdir().unwrap();
    let file = backup_in(dir.path());

    let mail = TestMail::without_account();
    let (mut desktop, main) = mail.open_window();
    // Keep `keep_running` enabled so closing the window doesn't quit the app by itself.
    shell::update_settings(|settings| settings.keep_running = true);
    // Fail writing the settings so the restore waits on a notice in the window.
    let in_the_way = dir.path().join("in-the-way");
    std::fs::write(&in_the_way, "").unwrap();
    *shell::lock(&shell::TEST_CONFIG_DIR) = Some(in_the_way.join("config"));
    desktop.app.on_open_dialog(vec![file]).unwrap();
    desktop
        .app
        .wait_for_within("Restore from a backup", WAIT)
        .unwrap();
    desktop.app.press("Restore from a backup").unwrap();
    answer(&mut desktop.app, "Restore and restart");
    let told = asked(&mut desktop.app);
    assert!(told.contains("settings couldn't be restored"), "{told}");
    assert!(!shell::RESTARTED.load(Ordering::SeqCst));
    // Closing the window takes the notice with it; the restore still restarts the app.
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
    app.on_save_dialog(Some(file.clone())).unwrap();

    app.press_key("mod+,").unwrap();
    app.press("Back up").unwrap();
    // Passphrase fields appear only when "Include passwords" is toggled on.
    app.wait_for_within("Include passwords", WAIT).unwrap();
    assert!(!app.screen().shows("Passphrase again"));
    app.press("Include passwords").unwrap();
    // Mismatched passphrases must be rejected before writing any file.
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

    // Toggling "Include passwords" off and back on clears previously entered passphrases.
    let hidden = dir.path().join("hidden.catmailbackup");
    app.on_save_dialog(Some(hidden.clone())).unwrap();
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

    // Cancelling the backup options dialog writes nothing and keeps Settings working.
    let other = dir.path().join("other.catmailbackup");
    app.on_save_dialog(Some(other.clone())).unwrap();
    app.press_key("mod+,").unwrap();
    app.press("Back up").unwrap();
    app.wait_for_within("Include passwords", WAIT).unwrap();
    app.press("Cancel").unwrap();
    assert!(!app.screen().shows("Include passwords"));
    assert!(!other.exists());
    // Verify "Include passwords" resets to unchecked on the next backup.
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
    app.on_open_dialog(vec![file]).unwrap();

    // Cancelling the passphrase prompt aborts restore without showing confirmation.
    app.wait_for_within("Restore from a backup", WAIT).unwrap();
    app.press("Restore from a backup").unwrap();
    app.wait_for_within("Passphrase of the backup", WAIT)
        .unwrap();
    app.press("Cancel").unwrap();
    assert!(!app.screen().shows("Passphrase of the backup"));
    assert!(!app.screen().matches(QUESTION).unwrap());

    // Entering a wrong passphrase shows an error and keeps the prompt open for retry.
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
    answer(app, "Restore and restart");
    desktop.wait_quit();
    assert!(shell::RESTARTED.load(Ordering::SeqCst));
    drop(desktop);

    restored_in(mail.dir.path());
}
