use std::fmt;
use std::ops::{BitOr, BitOrAssign};

use serde::{Deserialize, Serialize};

use crate::{AccountId, AttachmentId, FolderId, FolderRole, MessageId, ThreadId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    pub name: Option<String>,
    pub email: String,
}

/// Formats as `Name <a@example.com>`, or just the email address. For display only;
/// names are not quoted for email headers.
impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.name {
            Some(name) => write!(f, "{name} <{}>", self.email),
            None => f.write_str(&self.email),
        }
    }
}

/// IMAP system flags stored as a bitmask in an `INTEGER` column.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Flags(u32);

impl Flags {
    pub const SEEN: Self = Self(1 << 0);
    pub const FLAGGED: Self = Self(1 << 1);
    pub const ANSWERED: Self = Self(1 << 2);
    pub const DRAFT: Self = Self(1 << 3);
    pub const DELETED: Self = Self(1 << 4);

    pub const fn empty() -> Self {
        Self(0)
    }

    /// Returns the names of set flags (`seen`, `flagged`, `answered`, `draft`, `deleted`)
    /// for scripts and agents.
    pub fn names(self) -> Vec<&'static str> {
        [
            (Self::SEEN, "seen"),
            (Self::FLAGGED, "flagged"),
            (Self::ANSWERED, "answered"),
            (Self::DRAFT, "draft"),
            (Self::DELETED, "deleted"),
        ]
        .into_iter()
        .filter(|&(flag, _)| self.contains(flag))
        .map(|(_, name)| name)
        .collect()
    }

    pub const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    pub const fn difference(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    /// Returns these flags with `add` set and `remove` cleared.
    pub const fn apply(self, add: Self, remove: Self) -> Self {
        Self((self.0 | add.0) & !remove.0)
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    pub fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }
}

impl BitOr for Flags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for Flags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

/// Current server flags and labels for a message in one mailbox.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlagState {
    pub uid: u32,
    pub flags: Flags,
    /// Non-system flags such as `$Junk` or `$Forwarded`.
    pub keywords: Vec<String>,
    /// `MODSEQ` value when `CONDSTORE` is supported.
    pub modseq: Option<u64>,
    /// Gmail labels (`X-GM-LABELS`) fetched from a location mailbox; `None` preserves
    /// existing labels.
    pub labels: Option<Vec<GmailLabel>>,
}

/// Label on a Gmail message from `X-GM-LABELS`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GmailLabel {
    /// System label (`\Inbox`, `\Sent`, `\Draft`, `\Important`), matched by folder role.
    System(FolderRole),
    /// User-created label matched by mailbox name.
    User {
        /// Raw mailbox name from `LIST` (modified UTF-7).
        remote_name: String,
        /// Decoded display name.
        name: String,
    },
}

impl GmailLabel {
    /// Folder roles represented as Gmail system labels.
    pub const SYSTEM_ROLES: [FolderRole; 4] = [
        FolderRole::Inbox,
        FolderRole::Sent,
        FolderRole::Drafts,
        FolderRole::Important,
    ];

    pub fn user(remote_name: impl Into<String>, name: impl Into<String>) -> Self {
        Self::User {
            remote_name: remote_name.into(),
            name: name.into(),
        }
    }

    /// Returns the `GmailLabel` for a label mailbox, mapping system roles to `System`
    /// and others to `User`.
    pub fn for_mailbox(role: Option<FolderRole>, remote_name: String, name: String) -> Self {
        match role {
            Some(role) if Self::SYSTEM_ROLES.contains(&role) => Self::System(role),
            _ => Self::User { remote_name, name },
        }
    }
}

/// Message metadata for list rows; bodies and attachments are loaded separately.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageSummary {
    pub id: MessageId,
    pub account_id: AccountId,
    pub folder_id: FolderId,
    /// The message's conversation; rows with the same one belong together.
    pub thread_id: ThreadId,
    pub subject: Option<String>,
    pub from: Vec<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    /// Message timestamp in Unix seconds.
    pub date: Option<i64>,
    pub snippet: Option<String>,
    pub flags: Flags,
    pub has_attachments: bool,
    /// Gmail label folder IDs on this message (including unlisted labels, excluding
    /// Starred which maps to `\Flagged`). Empty on standard accounts.
    pub labels: Vec<FolderId>,
}

impl MessageSummary {
    /// Returns a pagination cursor pointing to this message.
    pub fn cursor(&self) -> MessageCursor {
        MessageCursor {
            date: self.date,
            id: self.id,
        }
    }
}

/// A row of a list read by conversation: one message, standing for the others of its
/// conversation that the list holds. A list of messages read as rows has rows with no
/// others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationRow {
    /// The row's own message, which the row shows and is known by: the newest of the
    /// conversation that the list holds and its filter lets through.
    pub message: MessageSummary,
    /// The other messages of the conversation in that list, newest first, whether the
    /// filter lets them through or not.
    pub others: Vec<MessageSummary>,
}

impl ConversationRow {
    /// Returns the messages the row stands for: its own, then the others.
    pub fn messages(&self) -> impl Iterator<Item = &MessageSummary> + Clone {
        std::iter::once(&self.message).chain(&self.others)
    }

    /// Returns the messages the row stands for, as [`messages`](Self::messages) does.
    pub fn into_messages(self) -> Vec<MessageSummary> {
        std::iter::once(self.message).chain(self.others).collect()
    }

    /// Whether `id` is one of the messages the row stands for.
    pub fn holds(&self, id: MessageId) -> bool {
        self.messages().any(|m| m.id == id)
    }

    /// Returns how many messages the row stands for when it is more than one, to show
    /// on the row.
    pub fn count(&self) -> Option<usize> {
        (!self.others.is_empty()).then(|| self.others.len() + 1)
    }

    /// Returns the flags the row shows: its own message's, read only once every message
    /// it stands for is, flagged when one of them is.
    pub fn flags(&self) -> Flags {
        let seen = self.messages().all(|m| m.flags.contains(Flags::SEEN));
        let flagged = self.messages().any(|m| m.flags.contains(Flags::FLAGGED));
        let flag = |on: bool, flag| if on { flag } else { Flags::empty() };
        (self.message.flags).apply(flag(flagged, Flags::FLAGGED), flag(!seen, Flags::SEEN))
    }

    /// Whether one of the messages the row stands for has attachments.
    pub fn has_attachments(&self) -> bool {
        self.messages().any(|m| m.has_attachments)
    }
}

impl From<MessageSummary> for ConversationRow {
    /// The row of a message in a list of messages: it stands for itself.
    fn from(message: MessageSummary) -> Self {
        Self {
            message,
            others: Vec::new(),
        }
    }
}

/// A message as its conversation lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationMessage {
    pub summary: MessageSummary,
    /// Its `Message-ID` without the brackets. Rows of a conversation with the same one
    /// are copies of one message (in Sent and in a folder it was filed to, say), each a
    /// row of its own.
    pub message_id: Option<String>,
}

/// Keyset pagination cursor for message lists and search results.
///
/// Results are ordered newest-first, breaking ties by ID, with undated messages last.
/// Keyset cursors stay stable when rows above them change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageCursor {
    pub date: Option<i64>,
    pub id: MessageId,
}

/// Full message view including headers and the downloaded body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    #[serde(flatten)]
    pub summary: MessageSummary,
    /// Reply-To addresses, such as a mailing list.
    pub reply_to: Vec<Address>,
    /// `Message-ID` header value without angle brackets.
    pub message_id: Option<String>,
    /// `References` header Message-IDs in thread order, oldest first.
    pub references: Vec<String>,
    /// Raw message size in bytes (`RFC822.SIZE`).
    pub size: Option<u32>,
    /// Downloaded body and attachments, or `None` if not yet fetched.
    pub body: Option<MessageBody>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageBody {
    /// Plain-text body, converted from HTML if the message has no text part.
    pub text: Option<String>,
    /// Sanitized HTML body, if present. Scripts, forms, and event handlers are
    /// stripped; image URLs (`cid:` and remote) remain for the renderer to resolve or
    /// block.
    pub html: Option<String>,
    /// Attachments and inline parts (such as `cid:` images) in MIME order.
    pub attachments: Vec<Attachment>,
}

impl MessageBody {
    pub fn inline_parts(&self) -> impl Iterator<Item = &Attachment> {
        self.attachments.iter().filter(|a| a.inline)
    }

    pub fn files(&self) -> impl Iterator<Item = &Attachment> {
        self.attachments.iter().filter(|a| !a.inline)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub id: AttachmentId,
    pub message_id: MessageId,
    pub filename: Option<String>,
    /// Lowercase `type/subtype` MIME type.
    pub mime_type: String,
    /// Decoded size in bytes, estimated from encoded size until downloaded.
    pub size: Option<u32>,
    /// `Content-ID` without angle brackets, referenced by `cid:` URLs in HTML.
    pub content_id: Option<String>,
    /// Whether the part displays inline as an image rather than as a file attachment
    /// (`catmail_proto::mime::is_inline`).
    pub inline: bool,
    /// Whether the attachment bytes are stored locally. Large messages skip attachment
    /// downloads until opened.
    pub downloaded: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_ops() {
        let mut f = Flags::SEEN | Flags::FLAGGED;
        assert!(f.contains(Flags::SEEN));
        assert!(!f.contains(Flags::DRAFT));
        f.remove(Flags::SEEN);
        assert_eq!(f, Flags::FLAGGED);
        f.insert(Flags::DELETED);
        assert_eq!(Flags::from_bits(f.bits()), f);
        assert_eq!(f.difference(Flags::FLAGGED), Flags::DELETED);
        assert_eq!(f.intersection(Flags::FLAGGED | Flags::SEEN), Flags::FLAGGED);
        assert!(Flags::empty().is_empty() && !f.is_empty());
        assert_eq!(
            f.apply(Flags::SEEN, Flags::FLAGGED),
            Flags::SEEN | Flags::DELETED
        );
    }
}
