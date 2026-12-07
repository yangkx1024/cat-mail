use serde::{Deserialize, Serialize};

use crate::{AccountId, FolderId, MessageId, OutboxId};

/// Change notifications broadcast by the engine. Frontends subscribe and re-query the
/// affected data instead of receiving full payloads, so a lagging subscriber can always
/// recover by refreshing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    AccountAdded {
        account: AccountId,
    },
    AccountRemoved {
        account: AccountId,
    },
    /// Server connectivity status changed for the account; see
    /// `MailClient::account_status`.
    AccountStatusChanged {
        account: AccountId,
    },
    /// Account metadata changed, including added, updated, or removed identities, or
    /// updated server capabilities used by `Identity::server_saves_sent` and
    /// `Account::all_mail_hidden`.
    AccountChanged {
        account: AccountId,
    },
    /// Folders were added, removed, or renamed.
    FoldersChanged {
        account: AccountId,
    },
    /// Messages in the folder were added, removed, or updated, which may affect unread
    /// and total counts.
    MessagesChanged {
        account: AccountId,
        folder: FolderId,
    },
    /// Unread messages arrived in the account's INBOX since the last sync (excluding
    /// older messages fetched during backfill).
    ///
    /// Emitted alongside `MessagesChanged` after storing the messages, except during an
    /// initial sync or after a UIDVALIDITY reset. Re-query these messages before
    /// notifying the user because they may have been read or moved since arrival.
    NewMail {
        account: AccountId,
        messages: Vec<MessageId>,
    },
    /// Drafts were created, updated, queued for sending, or deleted.
    DraftsChanged {
        account: AccountId,
    },
    /// Outbox entries were added, updated, or removed.
    OutboxChanged {
        account: AccountId,
    },
    /// Queued message operations were added, applied, refused, or marked as conflicts;
    /// see `MailClient::list_pending`.
    PendingOpsChanged {
        account: AccountId,
    },
    /// One or more queued operations were refused by the server or hit a conflict, and
    /// were reverted locally.
    ///
    /// Emitted alongside `PendingOpsChanged` only when a revert occurs; see
    /// `MailClient::dismiss_settled`.
    ChangesRefused {
        account: AccountId,
    },
    /// Account rules or rule drafts were added, updated, reordered, or removed.
    ///
    /// Also emitted when deleting a folder clears a rule's destination, when removing an
    /// account (after `AccountRemoved`), or when a sync batch matches rules and updates
    /// their hit counts.
    RulesChanged {
        account: AccountId,
    },
    /// Blocked senders were added or removed across accounts.
    BlockedChanged,
    /// The SMTP server accepted a message for delivery.
    MessageSent {
        account: AccountId,
        outbox: OutboxId,
    },
}
