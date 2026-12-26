//! JSON output schema for `--json`. Defined independently of `catmail_core` types so
//! internal refactors cannot silently alter script-facing fields. Every document includes
//! `schema_version` (kept at 1 until the first release; bumped on breaking changes, not
//! additions). Timestamps are UTC RFC 3339; flags and states are lowercase.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::Result;
use catmail_core::{
    Account, AccountMode, Address, Attachment, BackupManifest, BackupScope, DraftAttachment,
    DraftSummary, ErrorKind, Event, Flags, Folder, FolderRole, FolderSyncReport, GcReport,
    Identity, Message, MessageSummary, OpKind, OutboxEntry, PendingOp, ReplayReport, ReportedError,
    Restored, Rule, ServerConfig, SyncReport, display,
};
use serde::Serialize;

use crate::output::outln;

const SCHEMA_VERSION: u32 = 1;

#[derive(Serialize)]
struct Document<'a, T> {
    schema_version: u32,
    #[serde(flatten)]
    body: &'a T,
}

/// Prints `body` as a pretty-printed JSON object.
pub(crate) fn print(body: &impl Serialize) -> Result<()> {
    outln!("{}", to_string(body, true)?)
}

pub(crate) fn print_keyed(key: &'static str, value: &impl Serialize) -> Result<()> {
    print(&keyed(key, value))
}

pub(crate) fn print_list<'a, J: From<&'a T> + Serialize, T: 'a>(
    key: &'static str,
    items: impl IntoIterator<Item = &'a T>,
) -> Result<()> {
    print_keyed(key, &list::<J, T>(items))
}

fn keyed<T>(key: &'static str, value: T) -> BTreeMap<&'static str, T> {
    BTreeMap::from([(key, value)])
}

/// Prints `body` as a compact single-line JSON object for streaming output.
pub(crate) fn print_line(body: &impl Serialize) -> Result<()> {
    outln!("{}", to_string(body, false)?)
}

fn to_string(body: &impl Serialize, pretty: bool) -> Result<String> {
    let document = Document {
        schema_version: SCHEMA_VERSION,
        body,
    };
    Ok(if pretty {
        serde_json::to_string_pretty(&document)?
    } else {
        serde_json::to_string(&document)?
    })
}

fn flags(flags: Flags) -> Vec<&'static str> {
    flags.names()
}

#[derive(Serialize)]
pub(crate) struct JsonAccount {
    id: i64,
    email: String,
    /// From the default identity.
    display_name: Option<String>,
    username: String,
    /// Auth method: `password`, `microsoft`, or `google` (OAuth).
    auth: &'static str,
    imap: JsonServer,
    /// From the default identity.
    smtp: Option<JsonServer>,
    /// `standard` or `gmail` (indicates label behavior); `null` until first sync.
    mode: Option<&'static str>,
    /// True when connected to Gmail regardless of `mode`; false until first connection.
    gmail_server: bool,
    /// True on Gmail when All Mail is hidden from IMAP, causing labels to sync as folders.
    all_mail_hidden: bool,
    created_at: Option<String>,
}

impl JsonAccount {
    /// Builds the JSON representation using the account's `identities`.
    pub(crate) fn new(a: &Account, identities: &[Identity]) -> Self {
        let default = identities.iter().find(|i| i.is_default);
        Self {
            id: a.id.0,
            email: a.email.clone(),
            display_name: default.and_then(|i| i.display_name.clone()),
            username: a.username.clone(),
            auth: a.auth.as_str(),
            imap: (&a.imap).into(),
            smtp: default.map(|i| (&i.smtp).into()),
            mode: a.mode.map(AccountMode::as_str),
            gmail_server: a.gmail_server,
            all_mail_hidden: a.all_mail_hidden(),
            created_at: display::rfc3339(a.created_at),
        }
    }
}

/// An additional sending identity belonging to an account.
#[derive(Serialize)]
pub(crate) struct JsonIdentity {
    id: i64,
    account: i64,
    email: String,
    display_name: Option<String>,
    username: String,
    smtp: JsonServer,
    is_default: bool,
    /// True if this identity uses its own SMTP password (`identity password`) rather than
    /// the account's credentials.
    own_login: bool,
    /// True if the SMTP server automatically saves sent messages to Sent (no IMAP APPEND
    /// needed).
    server_saves_sent: bool,
    /// True if `server_saves_sent` is inferred rather than explicitly configured.
    server_saves_sent_auto: bool,
    created_at: Option<String>,
}

impl JsonIdentity {
    pub(crate) fn new(i: &Identity, account: &Account) -> Self {
        Self {
            id: i.id.0,
            account: i.account_id.0,
            email: i.email.clone(),
            display_name: i.display_name.clone(),
            username: i.username.clone(),
            smtp: (&i.smtp).into(),
            is_default: i.is_default,
            own_login: i.own_login,
            server_saves_sent: i.server_saves_sent(account),
            server_saves_sent_auto: i.saves_sent.is_none(),
            created_at: display::rfc3339(i.created_at),
        }
    }
}

#[derive(Serialize)]
struct JsonServer {
    host: String,
    port: u16,
    security: &'static str,
}

impl From<&ServerConfig> for JsonServer {
    fn from(s: &ServerConfig) -> Self {
        Self {
            host: s.host.clone(),
            port: s.port,
            security: s.security.as_str(),
        }
    }
}

#[derive(Serialize)]
pub(crate) struct JsonError {
    kind: &'static str,
    message: String,
}

impl JsonError {
    pub(crate) fn new(kind: ErrorKind, message: String) -> Self {
        Self {
            kind: kind.as_str(),
            message,
        }
    }
}

impl From<&ReportedError> for JsonError {
    fn from(e: &ReportedError) -> Self {
        Self::new(e.kind, e.message.clone())
    }
}

/// Per-account sync result for `catmail sync`.
#[derive(Serialize)]
pub(crate) struct JsonAccountSync {
    account: i64,
    email: String,
    /// As observed during sync (see [`JsonAccount`]).
    all_mail_hidden: bool,
    folders: Vec<JsonFolderSync>,
    /// Local drafts rejected by the server before folder sync.
    drafts_refused: u32,
    error: Option<JsonError>,
}

impl JsonAccountSync {
    pub(crate) fn new(
        account: &Account,
        result: Result<&SyncReport, &catmail_core::Error>,
    ) -> Self {
        let (folders, drafts_refused, error) = match result {
            Ok(report) => (list(&report.folders), report.drafts_failed, None),
            Err(e) => (Vec::new(), 0, Some(JsonError::new(e.kind(), e.to_string()))),
        };
        Self {
            account: account.id.0,
            email: account.email.clone(),
            all_mail_hidden: account.all_mail_hidden(),
            folders,
            drafts_refused,
            error,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct JsonFolderSync {
    folder: i64,
    name: String,
    added: u32,
    updated: u32,
    removed: u32,
    changes_applied: u32,
    changes_refused: u32,
    /// Arriving messages sorted by rules or blocked-sender rules.
    sorted: u32,
    uidvalidity_changed: bool,
    error: Option<JsonError>,
}

impl From<&FolderSyncReport> for JsonFolderSync {
    fn from(f: &FolderSyncReport) -> Self {
        Self {
            folder: f.folder.0,
            name: f.name.clone(),
            added: f.added,
            updated: f.updated,
            removed: f.removed,
            changes_applied: f.ops_applied,
            changes_refused: f.ops_failed,
            sorted: f.sorted,
            uidvalidity_changed: f.uidvalidity_changed,
            error: f.error.as_ref().map(Into::into),
        }
    }
}

#[derive(Serialize)]
pub(crate) struct JsonFolder {
    id: i64,
    account: i64,
    name: String,
    delimiter: Option<char>,
    role: Option<&'static str>,
    /// `location` (mailbox holding messages) or `label` (Gmail).
    kind: &'static str,
    /// False for a Gmail label hidden from IMAP that messages still carry.
    listed: bool,
    selectable: bool,
    unread: u32,
    total: u32,
    last_synced_at: Option<String>,
}

impl From<&Folder> for JsonFolder {
    fn from(f: &Folder) -> Self {
        Self {
            id: f.id.0,
            account: f.account_id.0,
            name: f.name.clone(),
            delimiter: f.delimiter,
            role: f.role.map(FolderRole::as_str),
            kind: f.kind.as_str(),
            listed: f.listed,
            selectable: f.selectable,
            unread: f.unread_count,
            total: f.total_count,
            last_synced_at: f.last_synced_at.and_then(display::rfc3339),
        }
    }
}

#[derive(Serialize)]
struct JsonAddress {
    name: Option<String>,
    email: String,
}

fn addresses(list: &[Address]) -> Vec<JsonAddress> {
    list.iter()
        .map(|a| JsonAddress {
            name: a.name.clone(),
            email: a.email.clone(),
        })
        .collect()
}

#[derive(Serialize)]
pub(crate) struct JsonSummary {
    id: i64,
    account: i64,
    folder: i64,
    subject: Option<String>,
    from: Vec<JsonAddress>,
    date: Option<String>,
    snippet: Option<String>,
    flags: Vec<&'static str>,
    has_attachments: bool,
    /// Gmail label folder IDs attached to this message, including system labels.
    labels: Vec<i64>,
}

impl From<&MessageSummary> for JsonSummary {
    fn from(m: &MessageSummary) -> Self {
        Self {
            id: m.id.0,
            account: m.account_id.0,
            folder: m.folder_id.0,
            subject: m.subject.clone(),
            from: addresses(&m.from),
            date: m.date.and_then(display::rfc3339),
            snippet: m.snippet.clone(),
            flags: flags(m.flags),
            has_attachments: m.has_attachments,
            labels: m.labels.iter().map(|id| id.0).collect(),
        }
    }
}

#[derive(Serialize)]
pub(crate) struct JsonMessage {
    #[serde(flatten)]
    summary: JsonSummary,
    to: Vec<JsonAddress>,
    cc: Vec<JsonAddress>,
    reply_to: Vec<JsonAddress>,
    message_id: Option<String>,
    references: Vec<String>,
    size: Option<u32>,
    /// `None` until the message body is downloaded.
    body: Option<JsonBody>,
}

#[derive(Serialize)]
struct JsonBody {
    text: Option<String>,
    html: Option<String>,
    attachments: Vec<JsonAttachment>,
}

#[derive(Serialize)]
struct JsonAttachment {
    id: i64,
    filename: Option<String>,
    mime_type: String,
    size: Option<u32>,
    content_id: Option<String>,
    inline: bool,
    downloaded: bool,
}

impl From<&Attachment> for JsonAttachment {
    fn from(a: &Attachment) -> Self {
        Self {
            id: a.id.0,
            filename: a.filename.clone(),
            mime_type: a.mime_type.clone(),
            size: a.size,
            content_id: a.content_id.clone(),
            inline: a.inline,
            downloaded: a.downloaded,
        }
    }
}

impl From<&Message> for JsonMessage {
    fn from(m: &Message) -> Self {
        Self {
            summary: (&m.summary).into(),
            to: addresses(&m.summary.to),
            cc: addresses(&m.summary.cc),
            reply_to: addresses(&m.reply_to),
            message_id: m.message_id.clone(),
            references: m.references.clone(),
            size: m.size,
            body: m.body.as_ref().map(|b| JsonBody {
                text: b.text.clone(),
                html: b.html.clone(),
                attachments: b.attachments.iter().map(Into::into).collect(),
            }),
        }
    }
}

/// Output for `catmail read`: the message and, with `--save`, paths of saved attachments.
#[derive(Serialize)]
pub(crate) struct JsonRead {
    pub(crate) message: JsonMessage,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) saved: Option<Vec<PathBuf>>,
}

#[derive(Serialize)]
pub(crate) struct JsonDraft {
    id: i64,
    account: i64,
    /// Identity ID used to send this draft.
    identity: i64,
    subject: String,
    to: Vec<JsonAddress>,
    cc: Vec<JsonAddress>,
    bcc: Vec<JsonAddress>,
    /// Draft body text placed above any quoted message.
    text: String,
    /// Quoted reply or forwarded message, as plain text.
    quote: Option<String>,
    attachments: Vec<JsonDraftAttachment>,
    reply_to: Option<i64>,
    in_reply_to: Option<String>,
    references: Vec<String>,
    outbox: Option<i64>,
    on_server: bool,
    upload_error: Option<String>,
    updated_at: Option<String>,
}

impl From<&DraftSummary> for JsonDraft {
    fn from(d: &DraftSummary) -> Self {
        Self {
            id: d.id.0,
            account: d.account_id.0,
            identity: d.identity.0,
            subject: d.subject.clone(),
            to: addresses(&d.to),
            cc: addresses(&d.cc),
            bcc: addresses(&d.bcc),
            text: d.text.clone(),
            quote: d.quote.clone(),
            attachments: d.attachments.iter().map(Into::into).collect(),
            reply_to: d.reply_to.map(|id| id.0),
            in_reply_to: d.in_reply_to.clone(),
            references: d.references.clone(),
            outbox: d.outbox.map(|id| id.0),
            on_server: d.on_server,
            upload_error: d.upload_error.clone(),
            updated_at: display::rfc3339(d.updated_at),
        }
    }
}

#[derive(Serialize)]
pub(crate) struct JsonDraftAttachment {
    id: i64,
    filename: String,
    mime_type: String,
    size: u64,
}

impl From<&DraftAttachment> for JsonDraftAttachment {
    fn from(a: &DraftAttachment) -> Self {
        Self {
            id: a.id.0,
            filename: a.filename.clone(),
            mime_type: a.mime_type.clone(),
            size: a.size,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct JsonOutboxEntry {
    id: i64,
    account: i64,
    identity: i64,
    draft: Option<i64>,
    subject: String,
    recipients: Vec<String>,
    message_id: String,
    status: &'static str,
    attempts: u32,
    next_attempt_at: Option<String>,
    scheduled_at: Option<String>,
    last_error: Option<String>,
    created_at: Option<String>,
}

impl From<&OutboxEntry> for JsonOutboxEntry {
    fn from(e: &OutboxEntry) -> Self {
        Self {
            id: e.id.0,
            account: e.account_id.0,
            identity: e.identity.0,
            draft: e.draft_id.map(|id| id.0),
            subject: e.subject.clone(),
            recipients: e.recipients.clone(),
            message_id: e.message_id.clone(),
            status: e.status.as_str(),
            attempts: e.attempts,
            next_attempt_at: e.next_attempt_at.and_then(display::rfc3339),
            scheduled_at: e.scheduled_at.and_then(display::rfc3339),
            last_error: e.last_error.clone(),
            created_at: display::rfc3339(e.created_at),
        }
    }
}

/// A local message change queued for or rejected by the server.
#[derive(Serialize)]
pub(crate) struct JsonPendingOp {
    id: i64,
    account: i64,
    folder: i64,
    message: Option<i64>,
    subject: Option<String>,
    change: JsonChange,
    status: &'static str,
    attempts: u32,
    last_error: Option<String>,
    created_at: Option<String>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum JsonChange {
    Flags {
        add: Vec<&'static str>,
        remove: Vec<&'static str>,
    },
    Move {
        to: i64,
    },
    Delete,
    Label {
        label: i64,
        add: bool,
    },
}

impl From<&PendingOp> for JsonPendingOp {
    fn from(op: &PendingOp) -> Self {
        Self {
            id: op.id.0,
            account: op.account_id.0,
            folder: op.folder_id.0,
            message: op.message_id.map(|id| id.0),
            subject: op.subject.clone(),
            change: match op.kind {
                OpKind::Flags { add, remove } => JsonChange::Flags {
                    add: flags(add),
                    remove: flags(remove),
                },
                OpKind::Move { to } => JsonChange::Move { to: to.0 },
                OpKind::Delete => JsonChange::Delete,
                OpKind::Label { label, add } => JsonChange::Label {
                    label: label.0,
                    add,
                },
            },
            status: op.status.as_str(),
            attempts: op.attempts,
            last_error: op.last_error.clone(),
            created_at: display::rfc3339(op.created_at),
        }
    }
}

/// Per-account summary of flushing pending changes to the server.
#[derive(Serialize)]
pub(crate) struct JsonReplay {
    account: i64,
    applied: u32,
    refused: u32,
    pending: u32,
    drafts_uploaded: u32,
    drafts_refused: u32,
    error: Option<JsonError>,
}

impl JsonReplay {
    pub(crate) fn new(account: i64, r: &ReplayReport) -> Self {
        Self {
            account,
            applied: r.applied,
            refused: r.failed,
            pending: r.pending,
            drafts_uploaded: r.drafts_uploaded,
            drafts_refused: r.drafts_failed,
            error: r.error.as_ref().map(JsonError::from),
        }
    }
}

/// Result of applying a rule to INBOX: matched message count and per-account server replay
/// status (matching `ops flush`).
#[derive(Serialize)]
pub(crate) struct JsonApplied {
    pub messages: u32,
    pub accounts: Vec<JsonReplay>,
}

/// A rule paired with the result of applying it to INBOX.
#[derive(Serialize)]
pub(crate) struct JsonRuleApplied {
    pub rule: JsonRule,
    pub applied: JsonApplied,
}

/// A rule or an agent-proposed rule draft.
#[derive(Serialize)]
pub(crate) struct JsonRule {
    id: i64,
    account: i64,
    /// `active` or `draft`.
    state: &'static str,
    name: String,
    enabled: bool,
    criteria: JsonCriteria,
    actions: JsonActions,
    /// True if the target folder was deleted; the rule is a no-op until updated.
    folder_lost: bool,
    /// Name of the MCP token that proposed this draft.
    proposed_by: Option<String>,
    /// Active rule ID that this draft would replace.
    replaces: Option<i64>,
    revision: u32,
    hits: u64,
    last_hit_at: Option<String>,
}

#[derive(Serialize)]
struct JsonCriteria {
    from: String,
    to: String,
    subject: String,
    has_words: String,
    not_words: String,
    has_attachment: bool,
    larger_than: Option<u64>,
    smaller_than: Option<u64>,
}

#[derive(Serialize)]
struct JsonActions {
    archive: bool,
    mark_read: bool,
    flag: bool,
    folder: Option<i64>,
    junk: bool,
    trash: bool,
}

impl From<&Rule> for JsonRule {
    fn from(r: &Rule) -> Self {
        let (c, a) = (&r.spec.criteria, &r.spec.actions);
        Self {
            id: r.id.0,
            account: r.account_id.0,
            state: r.state.as_str(),
            name: r.spec.name.clone(),
            enabled: r.enabled,
            criteria: JsonCriteria {
                from: c.from.clone(),
                to: c.to.clone(),
                subject: c.subject.clone(),
                has_words: c.has_words.clone(),
                not_words: c.not_words.clone(),
                has_attachment: c.has_attachment,
                larger_than: c.larger_than,
                smaller_than: c.smaller_than,
            },
            actions: JsonActions {
                archive: a.archive,
                mark_read: a.mark_read,
                flag: a.flag,
                folder: a.folder.map(|f| f.0),
                junk: a.junk,
                trash: a.trash,
            },
            folder_lost: r.folder_lost,
            proposed_by: r.proposed_by.clone(),
            replaces: r.replaces.map(|id| id.0),
            revision: r.revision,
            hits: r.hits,
            last_hit_at: r.last_hit_at.and_then(display::rfc3339),
        }
    }
}

/// A blocked address or `@domain` whose mail is routed to Junk.
#[derive(Serialize)]
pub(crate) struct JsonBlocked {
    address: String,
    blocked_at: Option<String>,
}

impl From<&catmail_core::BlockedSender> for JsonBlocked {
    fn from(b: &catmail_core::BlockedSender) -> Self {
        Self {
            address: b.address.clone(),
            blocked_at: display::rfc3339(b.blocked_at),
        }
    }
}

#[derive(Serialize)]
pub(crate) struct JsonGc {
    removed: u64,
    bytes: u64,
}

impl From<&GcReport> for JsonGc {
    fn from(r: &GcReport) -> Self {
        Self {
            removed: r.removed,
            bytes: r.bytes,
        }
    }
}

/// Summary from a backup archive's manifest.
#[derive(Serialize)]
struct JsonManifest {
    format: u32,
    created_at: Option<String>,
    catmail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    commit: Option<String>,
    schema: u32,
    /// `settings` or `full`.
    scope: &'static str,
    passwords: bool,
    accounts: Vec<JsonBackupAccount>,
    identities: u64,
    rules: u64,
    blocked_senders: u64,
    drafts: u64,
    outbox: u64,
    files: u64,
    /// Number of stored messages in the archive (always 0 unless `scope` is `full`).
    messages: u64,
}

#[derive(Serialize)]
struct JsonBackupAccount {
    email: String,
    /// `password` or the OAuth provider name.
    auth: String,
}

impl From<&BackupManifest> for JsonManifest {
    fn from(m: &BackupManifest) -> Self {
        Self {
            format: m.format,
            created_at: display::rfc3339(m.created_at),
            catmail: m.catmail.clone(),
            commit: m.commit.clone(),
            schema: m.schema,
            scope: match m.scope {
                BackupScope::Settings => "settings",
                BackupScope::Full => "full",
            },
            passwords: m.passwords,
            accounts: m
                .accounts
                .iter()
                .map(|a| JsonBackupAccount {
                    email: a.email.clone(),
                    auth: a.auth.clone(),
                })
                .collect(),
            identities: m.counts.identities,
            rules: m.counts.rules,
            blocked_senders: m.counts.blocked_senders,
            drafts: m.counts.drafts,
            outbox: m.counts.outbox,
            files: m.counts.blobs,
            messages: m.counts.messages,
        }
    }
}

/// Output for `catmail backup`: written path and manifest summary.
#[derive(Serialize)]
pub(crate) struct JsonBackup {
    file: PathBuf,
    backup: JsonManifest,
}

impl JsonBackup {
    pub(crate) fn new(file: &std::path::Path, manifest: &BackupManifest) -> Self {
        Self {
            file: file.to_owned(),
            backup: manifest.into(),
        }
    }
}

/// Output for `catmail restore` (or `--check` dry run).
#[derive(Serialize)]
pub(crate) struct JsonRestored {
    backup: JsonManifest,
    /// Queued outbox messages held back as `unknown` to prevent duplicate sends.
    withheld: u64,
    /// Referenced blobs missing from the backup archive.
    missing_files: u64,
    /// Passwords imported into (or, with `--check`, present for) this machine's keyring.
    passwords: u64,
    /// True if settings files in the config directory were restored.
    settings_restored: bool,
}

impl JsonRestored {
    pub(crate) fn new(restored: &Restored, settings_restored: bool) -> Self {
        Self {
            backup: (&restored.manifest).into(),
            withheld: restored.withheld,
            missing_files: restored.missing_blobs,
            passwords: restored.passwords,
            settings_restored,
        }
    }
}

/// Output for `catmail mcp token`: metadata and, on creation only, the bearer secret.
#[derive(Serialize)]
pub(crate) struct JsonToken {
    name: String,
    tier: catmail_mcp::Tier,
    /// Allowed account emails, or `null` for all accounts.
    accounts: Option<Vec<String>>,
    created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    secret: Option<String>,
}

impl JsonToken {
    pub(crate) fn new(token: &catmail_mcp::Token, secret: Option<String>) -> Self {
        Self {
            name: token.name.clone(),
            tier: token.access.tier,
            accounts: token.access.accounts.clone(),
            created_at: display::rfc3339(token.created_at),
            secret,
        }
    }
}

/// Single-line event record emitted by `catmail watch --json`.
#[derive(Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub(crate) enum JsonEvent {
    AccountAdded { account: i64 },
    AccountRemoved { account: i64 },
    AccountStatusChanged { account: i64 },
    AccountChanged { account: i64 },
    FoldersChanged { account: i64 },
    MessagesChanged { account: i64, folder: i64 },
    NewMail { account: i64, messages: Vec<i64> },
    DraftsChanged { account: i64 },
    OutboxChanged { account: i64 },
    PendingOpsChanged { account: i64 },
    ChangesRefused { account: i64 },
    MessageSent { account: i64, outbox: i64 },
    RulesChanged { account: i64 },
    BlockedChanged,
}

impl From<&Event> for JsonEvent {
    fn from(event: &Event) -> Self {
        match *event {
            Event::AccountAdded { account } => Self::AccountAdded { account: account.0 },
            Event::AccountRemoved { account } => Self::AccountRemoved { account: account.0 },
            Event::AccountStatusChanged { account } => {
                Self::AccountStatusChanged { account: account.0 }
            }
            Event::AccountChanged { account } => Self::AccountChanged { account: account.0 },
            Event::FoldersChanged { account } => Self::FoldersChanged { account: account.0 },
            Event::MessagesChanged { account, folder } => Self::MessagesChanged {
                account: account.0,
                folder: folder.0,
            },
            Event::NewMail {
                account,
                ref messages,
            } => Self::NewMail {
                account: account.0,
                messages: messages.iter().map(|m| m.0).collect(),
            },
            Event::DraftsChanged { account } => Self::DraftsChanged { account: account.0 },
            Event::OutboxChanged { account } => Self::OutboxChanged { account: account.0 },
            Event::PendingOpsChanged { account } => Self::PendingOpsChanged { account: account.0 },
            Event::ChangesRefused { account } => Self::ChangesRefused { account: account.0 },
            Event::MessageSent { account, outbox } => Self::MessageSent {
                account: account.0,
                outbox: outbox.0,
            },
            Event::RulesChanged { account } => Self::RulesChanged { account: account.0 },
            Event::BlockedChanged => Self::BlockedChanged,
        }
    }
}

fn list<'a, J: From<&'a T>, T: 'a>(items: impl IntoIterator<Item = &'a T>) -> Vec<J> {
    items.into_iter().map(J::from).collect()
}

#[cfg(test)]
mod tests {
    use catmail_core::{
        AccountId, AttachmentId, Draft, DraftAttachmentId, DraftBody, DraftContent, DraftId,
        FolderId, IdentityId, MessageBody, MessageId, OpStatus, OutboxId, OutboxStatus,
        PendingOpId,
    };
    use serde_json::json;

    use super::*;

    fn document(body: &impl Serialize) -> serde_json::Value {
        serde_json::from_str(&to_string(body, true).unwrap()).unwrap()
    }

    // Script-facing `--json` snapshots. Failures indicate schema changes; removing or
    // renaming a field after the first release requires bumping `SCHEMA_VERSION`.
    #[test]
    fn folder_snapshot() {
        let folder = Folder {
            id: FolderId(5),
            account_id: AccountId(1),
            name: "Work".into(),
            delimiter: Some('/'),
            role: None,
            kind: catmail_core::FolderKind::Label,
            listed: true,
            selectable: true,
            inferiors: true,
            unread_count: 2,
            total_count: 7,
            last_synced_at: None,
        };
        assert_eq!(
            document(&keyed("folders", list::<JsonFolder, _>([&folder]))),
            json!({
                "schema_version": 1,
                "folders": [{
                    "id": 5,
                    "account": 1,
                    "name": "Work",
                    "delimiter": "/",
                    "role": null,
                    "kind": "label",
                    "listed": true,
                    "selectable": true,
                    "unread": 2,
                    "total": 7,
                    "last_synced_at": null,
                }],
            })
        );
    }

    #[test]
    fn message_snapshot() {
        let summary = MessageSummary {
            id: MessageId(42),
            account_id: AccountId(1),
            folder_id: FolderId(3),
            thread_id: catmail_core::ThreadId(7),
            subject: Some("周报".into()),
            from: vec![Address {
                name: Some("张三".into()),
                email: "zhang@example.com".into(),
            }],
            to: vec![Address {
                name: None,
                email: "me@example.com".into(),
            }],
            cc: Vec::new(),
            date: Some(1_790_000_000),
            snippet: Some("本周".into()),
            flags: Flags::SEEN | Flags::FLAGGED,
            has_attachments: true,
            labels: vec![FolderId(5)],
            others: Vec::new(),
        };
        let message = Message {
            summary: summary.clone(),
            reply_to: Vec::new(),
            message_id: Some("<a@example.com>".into()),
            references: Vec::new(),
            size: Some(2048),
            body: Some(MessageBody {
                text: Some("本周完成".into()),
                html: None,
                attachments: vec![Attachment {
                    id: AttachmentId(7),
                    message_id: MessageId(42),
                    filename: Some("报表.xlsx".into()),
                    mime_type: "application/vnd.ms-excel".into(),
                    size: Some(1024),
                    content_id: None,
                    inline: false,
                    downloaded: true,
                }],
            }),
        };

        assert_eq!(
            document(&keyed("messages", list::<JsonSummary, _>([&summary]))),
            json!({
                "schema_version": 1,
                "messages": [{
                    "id": 42,
                    "account": 1,
                    "folder": 3,
                    "subject": "周报",
                    "from": [{"name": "张三", "email": "zhang@example.com"}],
                    "date": "2026-09-21T14:13:20Z",
                    "snippet": "本周",
                    "flags": ["seen", "flagged"],
                    "has_attachments": true,
                    "labels": [5],
                }],
            })
        );
        assert_eq!(
            document(&JsonRead {
                message: (&message).into(),
                saved: Some(vec![PathBuf::from("报表.xlsx")]),
            }),
            json!({
                "schema_version": 1,
                "message": {
                    "id": 42,
                    "account": 1,
                    "folder": 3,
                    "subject": "周报",
                    "from": [{"name": "张三", "email": "zhang@example.com"}],
                    "date": "2026-09-21T14:13:20Z",
                    "snippet": "本周",
                    "flags": ["seen", "flagged"],
                    "has_attachments": true,
                    "labels": [5],
                    "to": [{"name": null, "email": "me@example.com"}],
                    "cc": [],
                    "reply_to": [],
                    "message_id": "<a@example.com>",
                    "references": [],
                    "size": 2048,
                    "body": {
                        "text": "本周完成",
                        "html": null,
                        "attachments": [{
                            "id": 7,
                            "filename": "报表.xlsx",
                            "mime_type": "application/vnd.ms-excel",
                            "size": 1024,
                            "content_id": null,
                            "inline": false,
                            "downloaded": true,
                        }],
                    },
                },
                "saved": ["报表.xlsx"],
            })
        );
    }

    #[test]
    fn sending_snapshot() {
        let draft = Draft {
            id: DraftId(5),
            account_id: AccountId(1),
            identity: IdentityId(3),
            content: DraftContent {
                subject: "hi".into(),
                to: vec![Address {
                    name: None,
                    email: "b@example.com".into(),
                }],
                cc: Vec::new(),
                bcc: Vec::new(),
                body: DraftBody::plain("hello"),
                quote: None,
            },
            attachments: vec![DraftAttachment {
                id: DraftAttachmentId(9),
                filename: "a.txt".into(),
                mime_type: "text/plain".into(),
                size: 3,
                content_id: None,
            }],
            reply_to: None,
            in_reply_to: None,
            references: Vec::new(),
            outbox: Some(OutboxId(2)),
            on_server: false,
            upload_error: None,
            updated_at: 0,
        };
        let entry = OutboxEntry {
            id: OutboxId(2),
            account_id: AccountId(1),
            identity: IdentityId(3),
            draft_id: Some(DraftId(5)),
            subject: "hi".into(),
            recipients: vec!["b@example.com".into()],
            message_id: "<m@example.com>".into(),
            status: OutboxStatus::Unknown,
            attempts: 1,
            next_attempt_at: None,
            scheduled_at: None,
            last_error: Some("connection lost".into()),
            created_at: 0,
        };
        let op = PendingOp {
            id: PendingOpId(4),
            account_id: AccountId(1),
            folder_id: FolderId(3),
            message_id: Some(MessageId(42)),
            subject: None,
            kind: OpKind::Flags {
                add: Flags::SEEN,
                remove: Flags::FLAGGED,
            },
            status: OpStatus::Pending,
            attempts: 0,
            last_error: None,
            created_at: 0,
        };

        assert_eq!(
            serde_json::to_value(JsonDraft::from(&DraftSummary::from(&draft))).unwrap(),
            json!({
                "id": 5,
                "account": 1,
                "identity": 3,
                "subject": "hi",
                "to": [{"name": null, "email": "b@example.com"}],
                "cc": [],
                "bcc": [],
                "text": "hello",
                "quote": null,
                "attachments": [
                    {"id": 9, "filename": "a.txt", "mime_type": "text/plain", "size": 3},
                ],
                "reply_to": null,
                "in_reply_to": null,
                "references": [],
                "outbox": 2,
                "on_server": false,
                "upload_error": null,
                "updated_at": "1970-01-01T00:00:00Z",
            })
        );
        assert_eq!(
            serde_json::to_value(JsonOutboxEntry::from(&entry)).unwrap(),
            json!({
                "id": 2,
                "account": 1,
                "identity": 3,
                "draft": 5,
                "subject": "hi",
                "recipients": ["b@example.com"],
                "message_id": "<m@example.com>",
                "status": "unknown",
                "attempts": 1,
                "next_attempt_at": null,
                "scheduled_at": null,
                "last_error": "connection lost",
                "created_at": "1970-01-01T00:00:00Z",
            })
        );
        assert_eq!(
            serde_json::to_value(JsonPendingOp::from(&op)).unwrap()["change"],
            json!({"kind": "flags", "add": ["seen"], "remove": ["flagged"]})
        );
        let sent = Event::MessageSent {
            account: AccountId(1),
            outbox: OutboxId(2),
        };
        assert_eq!(
            document(&JsonEvent::from(&sent)),
            json!({"schema_version": 1, "event": "message_sent", "account": 1, "outbox": 2})
        );
        let new_mail = Event::NewMail {
            account: AccountId(1),
            messages: vec![MessageId(3), MessageId(4)],
        };
        assert_eq!(
            document(&JsonEvent::from(&new_mail)),
            json!({"schema_version": 1, "event": "new_mail", "account": 1, "messages": [3, 4]})
        );
    }

    #[test]
    fn token_snapshot() {
        let mut token = catmail_mcp::Token {
            name: "laptop".into(),
            created_at: 0,
            access: catmail_mcp::Access::default(),
        };
        assert_eq!(
            serde_json::to_value(JsonToken::new(&token, None)).unwrap(),
            json!({
                "name": "laptop", "tier": "read", "accounts": null,
                "created_at": "1970-01-01T00:00:00Z",
            })
        );
        token.access = catmail_mcp::Access {
            tier: catmail_mcp::Tier::Organize,
            accounts: Some(vec!["a@example.com".into()]),
        };
        let organize = serde_json::to_value(JsonToken::new(&token, None)).unwrap();
        assert_eq!(organize["tier"], "organize");
        assert_eq!(organize["accounts"], json!(["a@example.com"]));
        assert_eq!(
            serde_json::to_value(JsonToken::new(&token, Some("catmail_x".into()))).unwrap()["secret"],
            json!("catmail_x")
        );
    }
}
