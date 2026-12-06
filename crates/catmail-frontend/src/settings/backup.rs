//! Backing up and restoring without their widgets: what the save dialog starts with, and
//! what restoring asks first. The file is the engine's (`catmail_core::backup`).

use std::path::Path;

use catmail_core::{BackupManifest, backup, display};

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

/// Asked before the backup takes the place of what this computer has, with accounts or
/// (`replaces` false) without any: the first leaves nothing of them.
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
            .arg("accounts", accounts),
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
    use catmail_core::{BackupAccount, BackupCounts, BackupScope};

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
    }
}
