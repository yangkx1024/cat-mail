//! What a backup file says of itself, and what restoring one found.

use serde::{Deserialize, Serialize};

/// A backup file's `manifest.json`, its first entry: what is in the file, for whoever is
/// asked whether to restore it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupManifest {
    /// The version of the file's layout. A file with a later one is refused.
    pub format: u32,
    /// When it was made, in Unix seconds.
    pub created_at: i64,
    /// The catmail that made it, and the commit that one was built from if it knew.
    pub catmail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// The schema of the database in it (`PRAGMA user_version`). One later than this
    /// catmail's is refused; an earlier one is migrated as it is restored.
    pub schema: u32,
    pub scope: BackupScope,
    /// Whether any password is in it, which the file is then encrypted for: not so for
    /// an encrypted one of accounts that have none. Never a provider's sign-in.
    #[serde(default)]
    pub passwords: bool,
    pub accounts: Vec<BackupAccount>,
    pub counts: BackupCounts,
}

/// How much of the data directory a backup holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackupScope {
    /// What the servers don't have: accounts, sending addresses, rules, blocked senders,
    /// drafts and the outbox, with the folders those refer to. The mail comes back with
    /// the first sync.
    #[default]
    Settings,
    /// The mail kept on this computer too, as much of it as was downloaded, with the
    /// changes to it that hadn't reached the server: nothing to download again after
    /// restoring it, and the search works at once.
    Full,
}

/// An account in a backup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupAccount {
    pub email: String,
    /// `password`, or the provider it signs in with: as
    /// [`AccountAuth::as_str`](crate::AccountAuth::as_str). Text, so that a provider
    /// this catmail doesn't know doesn't keep the manifest from being read.
    pub auth: String,
}

/// How many of each a backup holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupCounts {
    /// Sending addresses, each account's own included.
    pub identities: u64,
    pub rules: u64,
    pub blocked_senders: u64,
    pub drafts: u64,
    /// Messages not sent, or not saved to Sent, when the backup was made.
    pub outbox: u64,
    /// The files the rows refer to: attachments of drafts, messages waiting to be sent.
    #[serde(default)]
    pub blobs: u64,
    /// The messages kept on the computer that made it, in a backup that holds the mail.
    #[serde(default)]
    pub messages: u64,
}

/// What restoring a backup put in the data directory's place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restored {
    pub manifest: BackupManifest,
    /// Messages that were waiting to be sent when the backup was made, held back now:
    /// the computer the backup came from has most likely sent them since.
    pub withheld: u64,
    /// Files the backup's rows refer to that the file didn't hold.
    pub missing_blobs: u64,
    /// Passwords the backup brought, put in this computer's keyring: accounts and
    /// sending addresses that needn't be given theirs again.
    pub passwords: u64,
}
