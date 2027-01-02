//! Domain types shared by every catmail layer.
//!
//! This crate contains pure data with no IO, async code, or storage details. Storage and
//! protocol crates convert their internal types into these domain types, and frontends
//! only use these types (re-exported through `catmail-core`).

#![forbid(unsafe_code)]

mod account;
mod backup;
mod draft;
mod error;
mod event;
mod folder;
mod ids;
mod message;
mod ops;
mod outbox;
mod part;
mod rule;
mod search;
mod subject;
mod sync;

pub use account::{
    Account, AccountAuth, AccountMode, AccountOverview, AccountStatus, Identity, NewAccount,
    NewIdentity, OAuthProvider, PasswordOf, Security, SendProblem, ServerConfig, ServerProblem,
};
pub use backup::{BackupAccount, BackupCounts, BackupManifest, BackupScope, Restored};
pub use draft::{
    Answer, Attribution, Draft, DraftAttachment, DraftBody, DraftChanges, DraftContent,
    DraftSummary, FORWARD_SEPARATOR, ForwardField, Forwarding, NewFile, Quote, QuoteHead,
};
pub use error::{ErrorKind, ReportedError};
pub use event::Event;
pub use folder::{
    DeleteMode, DeleteOutcome, DeletePath, Folder, FolderKind, FolderRole, GatheredUnread,
    MovePlan, UnifiedFolder, UnifiedPart, Unmovable, can_change_folder, can_create_in, is_gmail,
    special_folder,
};
pub use ids::{
    AccountId, AttachmentId, BlobHash, DraftAttachmentId, DraftId, FolderId, IdentityId, MessageId,
    OutboxId, PendingOpId, ThreadId,
};
pub use message::{
    Address, Attachment, ConversationMessage, ConversationRow, FlagState, Flags, GmailLabel,
    Message, MessageBody, MessageCursor, MessageSummary,
};
pub use ops::{ChangeReport, OpKind, OpStatus, PendingOp, ReplayCounts, ReplayReport};
pub use outbox::{FlushReport, OutboxEntry, OutboxStatus};
pub use part::PartPath;
pub use rule::{
    BlockedSender, Destination, MAX_RULE_DRAFTS, Rule, RuleActions, RuleApplied, RuleCriteria,
    RuleId, RuleOutcome, RulePreview, RuleProblem, RuleSpec, RuleState, parse_size, rule_folders,
    size_text,
};
pub use search::{FlagFilter, ListFilter, ListQuery, SearchField, SearchQuery, SearchTerm};
pub use subject::{base_subject, has_forward_prefix, has_reply_prefix};
pub use sync::{FolderSyncReport, GcReport, SyncReport};
