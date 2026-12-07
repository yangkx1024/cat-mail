//! Metadata read from a backup file and summary counts produced when restoring it.

use serde::{Deserialize, Serialize};

/// Contents of `manifest.json` (the first entry in a backup archive), used to preview a
/// backup before restoring.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupManifest {
    /// Backup archive layout version. Archives with a newer version are rejected.
    pub format: u32,
    /// Creation time as a Unix timestamp in seconds.
    pub created_at: i64,
    /// Version of catmail that created the backup, plus its Git commit hash if available.
    pub catmail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// SQLite schema version (`PRAGMA user_version`) inside the backup. Newer versions
    /// are rejected; older versions are migrated on restore.
    pub schema: u32,
    pub scope: BackupScope,
    /// Whether the backup contains passwords and is encrypted. False for unencrypted
    /// backups of passwordless accounts; OAuth tokens are never included.
    #[serde(default)]
    pub passwords: bool,
    pub accounts: Vec<BackupAccount>,
    pub counts: BackupCounts,
}

/// Amount of data included in a backup archive.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackupScope {
    /// Server-independent data only: accounts, identities, rules, blocked senders,
    /// drafts, outbox entries, and referenced folders. Messages are re-downloaded on the
    /// first sync.
    #[default]
    Settings,
    /// Settings plus locally cached messages and pending operations, enabling immediate
    /// offline search without re-downloading mail.
    Full,
}

/// Account entry recorded in a backup manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupAccount {
    pub email: String,
    /// Authentication method (`password` or an OAuth provider name from
    /// [`AccountAuth::as_str`](crate::AccountAuth::as_str)). Stored as plain text so
    /// unknown providers do not block manifest parsing.
    pub auth: String,
}

/// Item counts recorded in a backup manifest.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupCounts {
    /// Sending identities, including each account's default identity.
    pub identities: u64,
    pub rules: u64,
    pub blocked_senders: u64,
    pub drafts: u64,
    /// Messages queued to send or awaiting upload to Sent when the backup was created.
    pub outbox: u64,
    /// Blob files referenced by drafts and outbox entries.
    #[serde(default)]
    pub blobs: u64,
    /// Cached messages included in a full backup.
    #[serde(default)]
    pub messages: u64,
}

/// Summary of what was restored into the data directory from a backup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restored {
    pub manifest: BackupManifest,
    /// Outbox messages withheld from automatic sending after restore, because the source
    /// machine may have already sent them.
    pub withheld: u64,
    /// Referenced blob files that were missing from the backup archive.
    pub missing_blobs: u64,
    /// Passwords imported into the local keyring so accounts and identities do not need
    /// re-authentication.
    pub passwords: u64,
}
