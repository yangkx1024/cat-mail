use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{AccountId, Flags, FolderId, MessageId, PendingOpId, ReportedError};

/// Server action represented by a queued operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OpKind {
    /// Sets and clears only the flags that changed locally.
    Flags {
        add: Flags,
        remove: Flags,
    },
    Move {
        to: FolderId,
    },
    /// Permanently deletes the message (`\Deleted` followed by expunge).
    Delete,
    /// Adds or removes a Gmail label when that state changed locally.
    Label {
        label: FolderId,
        add: bool,
    },
}

/// Summary of a local message change and the server operations it queued.
///
/// Any operation ID still returned by `MailClient::list_pending` is pending, failed, or
/// in conflict; all other IDs succeeded. Tracked by operation rather than message ID
/// because a conflicted move may remove the local message row until the next sync.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangeReport {
    pub accounts: Vec<AccountId>,
    pub ops: BTreeSet<PendingOpId>,
}

/// Current state of a queued operation. Completed operations are deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OpStatus {
    /// Waiting to run on the server during the next sync or flush.
    Pending,
    /// Rejected by the server (`last_error` explains why); the local change was reverted.
    Failed,
    /// The target folder was rebuilt (new UIDVALIDITY) or deleted before the operation
    /// ran, so the folder was refetched instead.
    Conflict,
}

impl OpStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Failed => "failed",
            Self::Conflict => "conflict",
        }
    }
}

impl fmt::Display for OpStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for OpStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s {
            "pending" => Self::Pending,
            "failed" => Self::Failed,
            "conflict" => Self::Conflict,
            other => return Err(format!("unknown operation status `{other}`")),
        })
    }
}

/// Local message change (flag update, move, or deletion) queued for the server or
/// awaiting resolution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingOp {
    pub id: PendingOpId,
    pub account_id: AccountId,
    /// Server folder containing the message.
    pub folder_id: FolderId,
    /// Local message row reflecting the change, if it still exists.
    pub message_id: Option<MessageId>,
    pub subject: Option<String>,
    #[serde(flatten)]
    pub kind: OpKind,
    pub status: OpStatus,
    /// Number of attempts that ended with a lost connection.
    pub attempts: u32,
    pub last_error: Option<String>,
    /// Creation time as a Unix timestamp in seconds.
    pub created_at: i64,
}

/// Summary of replaying an account's queued operations.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayReport {
    pub applied: u32,
    /// Operations rejected by the server and reverted locally.
    pub failed: u32,
    /// Operations still pending because the folder could not be opened, needs a
    /// UIDVALIDITY sync first, or `error` halted replay early.
    pub pending: u32,
    pub drafts_uploaded: u32,
    /// Drafts the server rejected; [`Draft::upload_error`](crate::Draft::upload_error)
    /// explains why.
    pub drafts_failed: u32,
    /// Connection or server error that stopped replay before finishing. Counts reflect
    /// operations processed before the failure.
    pub error: Option<ReportedError>,
}

impl ReplayReport {
    /// Merges counts from an earlier replay pass (such as during sync) into this report,
    /// keeping this pass's `pending`, `drafts_failed`, and `error`.
    pub fn add(&mut self, earlier: ReplayCounts) {
        // Destructure every field so adding a new count causes a compile error here.
        let ReplayCounts {
            applied,
            failed,
            drafts_uploaded,
        } = earlier;
        self.applied += applied;
        self.failed += failed;
        self.drafts_uploaded += drafts_uploaded;
    }
}

/// Cumulative counts from replaying an account's queued operations.
///
/// Tracks applied operations, permanently rejected operations, and uploaded drafts.
/// Pending operations and failed drafts are excluded because a subsequent replay retries
/// them and reports their outcomes in [`ReplayReport`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayCounts {
    pub applied: u32,
    /// Operations rejected by the server and reverted locally.
    pub failed: u32,
    pub drafts_uploaded: u32,
}

impl ReplayCounts {
    pub fn add(&mut self, other: ReplayCounts) {
        // Destructure every field to stay in sync with `ReplayReport::add`.
        let ReplayCounts {
            applied,
            failed,
            drafts_uploaded,
        } = other;
        self.applied += applied;
        self.failed += failed;
        self.drafts_uploaded += drafts_uploaded;
    }
}
