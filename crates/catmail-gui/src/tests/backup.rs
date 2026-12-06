//! Backing up from the settings, and restoring a backup where there is no account yet.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use catmail_core::backup::{BackupOptions, inspect};
use nsh_testing::{DialogAnswer, Headless};

use super::{TestMail, WAIT, open_client};
use crate::shell;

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
    app.press("Back up…").unwrap();
    app.wait_for_within(&format!("Backed up to {}", file.display()), WAIT)
        .unwrap();
    let manifest = inspect(&file).unwrap();
    assert_eq!(manifest.accounts[0].email, "alice@example.com");
    assert!(!manifest.passwords);

    // A dialog closed without a file changes nothing, and the buttons work again.
    app.on_pick_save_path(None).unwrap();
    app.press("Back up…").unwrap();
    app.on_pick_paths(Vec::new()).unwrap();
    app.press("Restore…").unwrap();
    // One that is no backup is said to be none, before anything is asked.
    let not = dir.path().join("notes.catmailbackup");
    std::fs::write(&not, "some notes").unwrap();
    app.on_pick_paths(vec![not]).unwrap();
    app.press("Restore…").unwrap();
    app.wait_for_within(
        "Couldn't restore the backup: this file is not a catmail backup",
        WAIT,
    )
    .unwrap();
    assert_eq!(mail.account_emails(), ["alice@example.com"]);
}

#[test]
fn restores_a_backup_where_there_is_no_account_and_starts_again() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("mail.catmailbackup");
    {
        let mail = TestMail::start();
        let made = mail.client.back_up(&file, BackupOptions::default());
        pollster::block_on(made).unwrap();
    }

    let mail = TestMail::without_account();
    let (mut desktop, _main) = mail.open_window();
    let app = &mut desktop.app;
    app.on_pick_paths(vec![file]).unwrap();
    // The file is read off the app's thread: the question comes after the press is over.
    app.answer_dialogs_myself();
    let asked = |app: &mut Headless| {
        let until = Instant::now() + WAIT;
        loop {
            if let Some(dialog) = app.pending_dialog() {
                return dialog.message.clone().unwrap_or_default();
            }
            assert!(Instant::now() < until, "the app didn't ask");
            app.next_change(Duration::from_millis(50)).unwrap();
        }
    };

    // Asked first, with what the backup has; turned down, nothing changes.
    app.wait_for_within("Restore from a backup…", WAIT).unwrap();
    app.press("Restore from a backup…").unwrap();
    let question = asked(app);
    assert!(question.contains("alice@example.com"), "{question}");
    assert!(question.contains("are put on this computer"), "{question}");
    app.answer_dialog(DialogAnswer::Press("Cancel".into()))
        .unwrap();
    assert!(mail.account_emails().is_empty());

    app.press("Restore from a backup…").unwrap();
    asked(app);
    app.answer_dialog(DialogAnswer::Press("Restore and restart".into()))
        .unwrap();
    desktop.wait_quit();
    assert!(shell::RESTARTED.load(Ordering::SeqCst));
    drop(desktop);

    // The app that starts next opens the backup's accounts.
    let client = open_client(mail.dir.path(), |b| b);
    assert!(client.restored());
    let accounts = pollster::block_on(client.list_accounts()).unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].email, "alice@example.com");
}
