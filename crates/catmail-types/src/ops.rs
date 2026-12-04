use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{AccountId, Flags, FolderId, MessageId, PendingOpId, ReportedError};

/// What a queued change does on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OpKind {
    /// Sets and clears flags; only the ones that changed locally.
    Flags {
        add: Flags,
        remove: Flags,
    },
    Move {
        to: FolderId,
    },
    /// Deletes the message for good (`\Deleted` and expunge).
    Delete,
    /// Adds a Gmail label to the message, or takes it off; only if that changed locally.
    Label {
        label: FolderId,
        add: bool,
    },
}

/// What a change to messages did: the accounts whose messages changed, and the ops it
/// queued for their servers (or sent elsewhere: a move still on its way). Of those, the
/// ones `MailClient::list_pending` still has are on their way, refused or in conflict;
/// the others were made. By op rather than by message, as a message's row can go (a move
/// that turned into a conflict leaves where the server has it to the next sync).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangeReport {
    pub accounts: Vec<AccountId>,
    pub ops: BTreeSet<PendingOpId>,
}

/// Where a queued change is. Applied changes are gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OpStatus {
    /// Waiting to be made on the server, at the next sync or flush.
    Pending,
    /// The server refused it (`last_error` says why); the local change was undone.
    Failed,
    /// The folder was rebuilt on the server (new UIDVALIDITY) or deleted before the
    /// change was made, so it no longer applies; the folder was refetched instead.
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

/// A change made locally to one message (marked read, moved, deleted) that is still to
/// be made on the server, or that couldn't be.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingOp {
    pub id: PendingOpId,
    pub account_id: AccountId,
    /// Where the message is on the server.
    pub folder_id: FolderId,
    /// The local message showing the change, while there is one.
    pub message_id: Option<MessageId>,
    pub subject: Option<String>,
    #[serde(flatten)]
    pub kind: OpKind,
    pub status: OpStatus,
    /// Tries that ended in a lost connection.
    pub attempts: u32,
    pub last_error: Option<String>,
    /// Unix timestamp, seconds.
    pub created_at: i64,
}

/// What replaying an account's queued changes did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayReport {
    pub applied: u32,
    /// Refused by the server, and undone locally.
    pub failed: u32,
    /// Still pending: their folder couldn't be opened, or was rebuilt on the server and
    /// needs a sync first, or `error` stopped the replay before them.
    pub pending: u32,
    pub drafts_uploaded: u32,
    /// Drafts the server refused to store; [`Draft::upload_error`](crate::Draft::upload_error) says why.
    pub drafts_failed: u32,
    /// Why the replay stopped before the end: the server couldn't be reached, the
    /// connection broke. The counts say what was done before.
    pub error: Option<ReportedError>,
}

impl ReplayReport {
    /// Adds what an earlier replay of the account made of its queue (one a sync made,
    /// say) to this one, which took up whatever that left. What is still pending, the
    /// drafts refused, and why it stopped stay this one's.
    pub fn add(&mut self, earlier: ReplayCounts) {
        // Every field named: one added to the counts is added here too, or this fails to
        // compile.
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

/// What a replay of an account's queued changes made of them, as far as replays add up:
/// the changes made, those refused (undone, never tried again), and the drafts stored.
/// Not what it left pending, nor the drafts the server refused: a later replay takes
/// those up again (every draft, `MailClient::replay_pending`'s), and its
/// [`ReplayReport`] tells how that went.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayCounts {
    pub applied: u32,
    /// Refused by the server, and undone locally.
    pub failed: u32,
    pub drafts_uploaded: u32,
}

impl ReplayCounts {
    pub fn add(&mut self, other: ReplayCounts) {
        // Every field named, as in `ReplayReport::add`.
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
