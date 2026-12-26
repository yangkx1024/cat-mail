use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{AccountId, DraftId, IdentityId, OutboxId, ReportedError};

/// Delivery state of a queued [`OutboxEntry`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutboxStatus {
    /// Waiting to be sent; temporary failures retry with backoff.
    Queued,
    Sending,
    /// Accepted by the SMTP server; saving a copy to Sent is pending. Only the Sent
    /// upload retries from this state, never SMTP delivery.
    Accepted,
    /// Accepted by SMTP, but saving to Sent failed repeatedly (`last_error` explains
    /// why). Requires manual action to upload again or discard the copy.
    Unsaved,
    /// Connection dropped after sending the message body but before the server confirmed
    /// receipt. Delivery is uncertain, so automatic retries stop until the user retries,
    /// marks it sent, or cancels.
    Unknown,
    /// Sent and saved to Sent (if applicable). The outbox entry and draft are removed.
    Done,
    /// Permanently rejected by the server or failed after repeated temporary errors
    /// (`last_error` explains why). Retry after fixing the cause, or cancel to restore
    /// the draft.
    Failed,
}

impl OutboxStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Sending => "sending",
            Self::Accepted => "accepted",
            Self::Unsaved => "unsaved",
            Self::Unknown => "unknown",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }

    /// Returns `true` if the SMTP server accepted the message; at most, saving to Sent
    /// remains.
    pub fn went_out(self) -> bool {
        matches!(self, Self::Accepted | Self::Unsaved | Self::Done)
    }

    /// Returns `true` if automatic retries have stopped and the user must decide how to
    /// proceed.
    pub fn needs_user(self) -> bool {
        matches!(self, Self::Unknown | Self::Unsaved | Self::Failed)
    }

    /// Returns the target status for `MailClient::retry_outbox`, or `None` if the entry
    /// cannot be retried right now.
    pub fn retry_to(self) -> Option<Self> {
        match self {
            Self::Failed | Self::Unknown => Some(Self::Queued),
            Self::Unsaved => Some(Self::Accepted),
            Self::Queued | Self::Accepted => Some(self),
            Self::Sending | Self::Done => None,
        }
    }

    pub fn can_retry(self) -> bool {
        self.retry_to().is_some()
    }

    /// Returns `true` if retrying may send a duplicate because the previous attempt's
    /// outcome is unknown.
    pub fn retry_may_duplicate(self) -> bool {
        self == Self::Unknown
    }

    /// Returns `true` if `MailClient::mark_outbox_sent` applies (only in `Unknown`
    /// state).
    pub fn can_mark_sent(self) -> bool {
        self == Self::Unknown
    }

    /// Returns `true` if `MailClient::cancel_outbox` applies: restores a draft for
    /// unsent entries, or skips saving to Sent if [`went_out`](Self::went_out) is true.
    pub fn can_cancel(self) -> bool {
        matches!(
            self,
            Self::Queued | Self::Failed | Self::Unknown | Self::Accepted | Self::Unsaved
        )
    }
}

impl fmt::Display for OutboxStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for OutboxStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s {
            "queued" => Self::Queued,
            "sending" => Self::Sending,
            "accepted" => Self::Accepted,
            "unsaved" => Self::Unsaved,
            "unknown" => Self::Unknown,
            "done" => Self::Done,
            "failed" => Self::Failed,
            other => return Err(format!("unknown outbox status `{other}`")),
        })
    }
}

/// Message queued for sending, holding a snapshot of its draft when queued.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboxEntry {
    pub id: OutboxId,
    pub account_id: AccountId,
    pub identity: IdentityId,
    /// Draft restored if sending is cancelled before delivery.
    pub draft_id: Option<DraftId>,
    pub subject: String,
    /// All envelope recipients, including Bcc.
    pub recipients: Vec<String>,
    /// Message-ID header value without angle brackets.
    pub message_id: String,
    pub status: OutboxStatus,
    /// Attempt count for the current step (SMTP send while `Queued`, Sent upload while
    /// `Accepted`).
    pub attempts: u32,
    /// Next automatic retry time as a Unix timestamp in seconds.
    pub next_attempt_at: Option<i64>,
    /// When the user scheduled this entry for later sending, as a Unix timestamp in
    /// seconds; `None` for immediate sends and retries.
    #[serde(default)]
    pub scheduled_at: Option<i64>,
    pub last_error: Option<String>,
    /// Creation time as a Unix timestamp in seconds.
    pub created_at: i64,
}

/// Summary of flushing an account's outbox.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlushReport {
    /// Outbox entries processed (including postponed ones) in their final state, using
    /// `Done` for completed entries. Per-message failures appear in `last_error`.
    pub entries: Vec<OutboxEntry>,
    /// Connection or login failures grouped by sending identity, which postponed queued
    /// messages for that identity. Check `transient` to see whether retrying later may
    /// succeed.
    pub errors: BTreeMap<IdentityId, ReportedError>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retrying_sends_again_unless_it_went_out() {
        use OutboxStatus::*;
        assert_eq!(Failed.retry_to(), Some(Queued));
        assert_eq!(Unknown.retry_to(), Some(Queued));
        assert_eq!(Queued.retry_to(), Some(Queued));
        // Already sent: only saving to Sent can be retried.
        assert_eq!(Accepted.retry_to(), Some(Accepted));
        assert_eq!(Unsaved.retry_to(), Some(Accepted));
        assert_eq!(Sending.retry_to(), None);
        assert_eq!(Done.retry_to(), None);
    }
}
