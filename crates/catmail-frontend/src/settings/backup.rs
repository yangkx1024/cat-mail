//! Backing up and restoring without their widgets: what the save dialog starts with, and
//! what restoring asks first. The file is the engine's (`catmail_core::backup`).

use std::path::Path;

use catmail_core::{BackupManifest, BackupScope, SecretString, backup, display};

use crate::confirm::Confirm;
use crate::i18n::Text;

/// The extension a backup file has, for the dialogs to show those.
pub const EXTENSION: &str = backup::EXTENSION;

/// What the save dialog offers as the file's name: `catmail-2026-12-06.catmailbackup`,
/// after today.
pub fn file_name() -> String {
    let today = jiff::ZonedDateTime::now().strftime("%Y-%m-%d");
    format!("catmail-{today}.{EXTENSION}")
}

/// What the dialogs call the files they show.
pub fn file_type() -> Text {
    Text::key("backup.file_type")
}

/// Said once the backup is written: by the file's name, as for a saved attachment. The
/// path a save dialog gives isn't always where the file is (in a Flatpak it is the
/// document portal's).
pub fn backed_up(file: &Path) -> Text {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    Text::key("backup.done").arg("name", name.into_owned())
}

/// Said by the app that came up with the backup in place.
pub fn restored() -> Text {
    Text::key("backup.restored")
}

/// The passphrase a backup with the passwords in it is encrypted with, from the two
/// fields that take it: twice, since a slip of the hand in one would lock the backup for
/// good. As typed, spaces and all.
pub fn new_passphrase(first: &str, again: &str) -> Result<SecretString, Text> {
    if first.is_empty() {
        return Err(Text::key("backup.passphrase_empty"));
    }
    if first != again {
        return Err(Text::key("backup.passphrase_differs"));
    }
    Ok(first.into())
}

/// What the dialog a backup starts with is called: it asks whether the mail kept here
/// and the passwords go along, and the passphrase for those.
pub fn options_title() -> Text {
    Text::key("backup.options_title")
}

/// What a backup's options make of it: the mail kept here goes along or it doesn't.
pub fn scope(with_mail: bool) -> BackupScope {
    match with_mail {
        true => BackupScope::Full,
        false => BackupScope::Settings,
    }
}

/// Whether a backup of that scope takes long enough, written or read, to say how far it
/// is and to offer to stop it: one with the mail in it does, minutes. One of the
/// settings is over before a dialog would be read.
pub fn takes_a_while(scope: BackupScope) -> bool {
    scope == BackupScope::Full
}

/// What the dialog that follows a backup being written is called.
pub fn backing_up_title() -> Text {
    Text::key("backup.progress_title")
}

/// What the dialog that follows a backup being read is called.
pub fn restoring_title() -> Text {
    Text::key("backup.restoring_title")
}

/// What the dialog that asks for an encrypted backup's passphrase is called.
pub fn passphrase_title() -> Text {
    Text::key("backup.passphrase_title")
}

/// Asked before the backup takes the place of what this computer has, with accounts or
/// (`replaces` false) without any: the first leaves nothing of them. Says whether the
/// mail comes with it or from the servers, and whether the passwords come with it or are
/// asked for after.
pub fn restore(manifest: &BackupManifest, replaces: bool) -> Confirm {
    let accounts = match manifest.accounts.is_empty() {
        true => Text::key("backup.no_accounts"),
        false => Text::list(manifest.accounts.iter().map(|a| a.email.as_str())),
    };
    let description = match replaces {
        true => "backup.restore_replaces",
        false => "backup.restore_new",
    };
    Confirm {
        title: Text::key("backup.restore_title"),
        description: Text::key(description)
            .arg("date", display::date(Some(manifest.created_at)))
            .arg("accounts", accounts)
            .arg(
                "mail",
                Text::key(match manifest.scope {
                    BackupScope::Settings => "backup.mail_from_servers",
                    BackupScope::Full => "backup.mail_in_backup",
                }),
            )
            .arg(
                "passwords",
                Text::key(match manifest.passwords {
                    true => "backup.with_passwords",
                    false => "backup.without_passwords",
                }),
            ),
        action: Text::key("backup.restore_action"),
    }
}

/// Told once the backup is staged and its settings couldn't be written (`error`): the
/// accounts are restored all the same, as the app starts again, which its one button
/// does. Not a question: what is staged takes the place of what the app has whenever it
/// next starts, so nothing done in it meanwhile would last.
pub fn settings_not_restored(error: &str) -> Confirm {
    Confirm {
        title: Text::key("backup.settings_failed_title"),
        description: Text::key("backup.settings_failed").arg("error", error),
        action: Text::key("backup.restart"),
    }
}

#[cfg(test)]
mod tests {
    use catmail_core::{BackupAccount, BackupCounts};

    use super::*;

    #[test]
    fn the_file_is_named_after_today() {
        let name = file_name();
        assert!(name.starts_with("catmail-20") && name.ends_with(".catmailbackup"));
        assert_eq!(name.len(), "catmail-2026-12-06.catmailbackup".len());
    }

    #[test]
    fn restoring_says_what_it_replaces() {
        let mut manifest = BackupManifest {
            format: 1,
            created_at: 1_700_000_000,
            catmail: "0.1.3".into(),
            commit: None,
            schema: 2,
            scope: BackupScope::Settings,
            passwords: false,
            accounts: vec![BackupAccount {
                email: "alice@example.com".into(),
                auth: "password".into(),
            }],
            counts: BackupCounts::default(),
        };
        let over = restore(&manifest, true);
        assert_eq!(over.description.key_of(), Some("backup.restore_replaces"));
        assert_eq!(over.action.key_of(), Some("backup.restore_action"));
        let new = restore(&manifest, false);
        assert_eq!(new.description.key_of(), Some("backup.restore_new"));
        assert_ne!(over, new);
        manifest.accounts.clear();
        assert_ne!(restore(&manifest, false), new, "says there are none");
        let without = restore(&manifest, false);
        manifest.passwords = true;
        assert_ne!(restore(&manifest, false), without, "says they come along");
        let from_servers = restore(&manifest, false);
        manifest.scope = BackupScope::Full;
        assert_ne!(
            restore(&manifest, false),
            from_servers,
            "says the mail does"
        );
    }

    #[test]
    fn only_a_backup_with_the_mail_is_followed() {
        assert_eq!(scope(false), BackupScope::Settings);
        assert_eq!(scope(true), BackupScope::Full);
        assert!(!takes_a_while(scope(false)));
        assert!(takes_a_while(scope(true)));
    }

    #[test]
    fn a_new_passphrase_is_typed_twice_the_same() {
        use catmail_core::ExposeSecret;

        let empty = new_passphrase("", "").unwrap_err();
        assert_eq!(empty.key_of(), Some("backup.passphrase_empty"));
        let differs = new_passphrase("correct horse", "correct hrose").unwrap_err();
        assert_eq!(differs.key_of(), Some("backup.passphrase_differs"));
        let taken = new_passphrase(" correct horse ", " correct horse ").unwrap();
        assert_eq!(taken.expose_secret(), " correct horse ");
    }
}
