//! View helpers and confirmation prompts for backup and restore dialogs, wrapping
//! `catmail_core::backup`.

use std::path::Path;

use catmail_core::{BackupManifest, BackupScope, SecretString, backup, display};

use crate::confirm::Confirm;
use crate::i18n::Text;

/// Backup file extension used by file dialogs.
pub const EXTENSION: &str = backup::EXTENSION;

/// Returns a timestamped default filename for the save dialog.
pub fn file_name() -> String {
    backup::file_name()
}

/// Returns the file filter label shown in file dialogs.
pub fn file_type() -> Text {
    Text::key("backup.file_type")
}

/// Formats the completion message using only the filename, because portals (such as in
/// Flatpak) can obscure the real save path.
pub fn backed_up(file: &Path) -> Text {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    Text::key("backup.done").arg("name", name.into_owned())
}

/// Returns the confirmation banner shown after restarting into a restored backup.
pub fn restored() -> Text {
    Text::key("backup.restored")
}

/// Validates and returns an encryption passphrase entered twice, preserving spaces
/// verbatim.
pub fn new_passphrase(first: &str, again: &str) -> Result<SecretString, Text> {
    if first.is_empty() {
        return Err(Text::key("backup.passphrase_empty"));
    }
    if first != again {
        return Err(Text::key("backup.passphrase_differs"));
    }
    Ok(first.into())
}

/// Returns the title for the backup options dialog (mail inclusion, password export, and
/// passphrase).
pub fn options_title() -> Text {
    Text::key("backup.options_title")
}

/// Maps the "include mail" toggle to a [`BackupScope`].
pub fn scope(with_mail: bool) -> BackupScope {
    match with_mail {
        true => BackupScope::Full,
        false => BackupScope::Settings,
    }
}

/// Returns `true` when the backup scope is slow enough to show progress and cancellation
/// (full mail backups take minutes; settings-only finish immediately).
pub fn takes_a_while(scope: BackupScope) -> bool {
    scope == BackupScope::Full
}

/// Returns the progress dialog title while writing a backup.
pub fn backing_up_title() -> Text {
    Text::key("backup.progress_title")
}

/// Returns the progress dialog title while reading a backup.
pub fn restoring_title() -> Text {
    Text::key("backup.restoring_title")
}

/// Returns the dialog title requesting an encrypted backup's passphrase.
pub fn passphrase_title() -> Text {
    Text::key("backup.passphrase_title")
}

/// Builds the restore confirmation prompt, warning when existing accounts will be replaced
/// and summarizing mail and password scope.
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

/// Builds the notice shown when a staged restore could not write settings (`error`).
/// Accounts still restore on restart; the single action button restarts the app
/// immediately.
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
        assert_eq!(name.len(), "catmail-2026-12-06-093015.catmailbackup".len());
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
