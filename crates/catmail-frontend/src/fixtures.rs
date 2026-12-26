//! Test fixtures for accounts, folders, identities, messages, and outbox entries.

use catmail_core::{
    Account, AccountAuth, AccountId, AccountMode, AccountOverview, AccountStatus, Flags, Folder,
    FolderId, FolderKind, FolderRole, GatheredUnread, Identity, IdentityId, MessageId,
    MessageSummary, OutboxEntry, OutboxId, OutboxStatus, Security, ServerConfig,
};

use crate::mailbox::AccountEntry;

/// Builds a folder for `account`, deriving its role from the leaf name after `/`.
pub fn folder(id: i64, account: i64, name: &str) -> Folder {
    let role = match name.rsplit('/').next().unwrap_or(name) {
        "INBOX" => Some(FolderRole::Inbox),
        "Sent" => Some(FolderRole::Sent),
        "Archive" => Some(FolderRole::Archive),
        "All Mail" => Some(FolderRole::All),
        "Drafts" => Some(FolderRole::Drafts),
        "Trash" => Some(FolderRole::Trash),
        "Spam" => Some(FolderRole::Junk),
        _ => None,
    };
    Folder {
        id: FolderId(id),
        account_id: AccountId(account),
        name: name.into(),
        delimiter: Some('/'),
        role,
        kind: FolderKind::Location,
        listed: true,
        selectable: true,
        inferiors: true,
        unread_count: 0,
        total_count: 0,
        last_synced_at: None,
    }
}

pub fn unread(folder: Folder, unread: u32) -> Folder {
    Folder {
        unread_count: unread,
        ..folder
    }
}

/// Builds a Gmail folder where every mailbox except All Mail, Trash, and Spam is a label.
pub fn gmail_folder(id: i64, account: i64, name: &str) -> Folder {
    on_gmail(folder(id, account, name))
}

/// Converts `folder` to Gmail semantics: All Mail, Trash, and Spam are locations; all
/// others are labels.
pub fn on_gmail(folder: Folder) -> Folder {
    let location = matches!(
        folder.role,
        Some(FolderRole::All | FolderRole::Trash | FolderRole::Junk)
    );
    Folder {
        kind: if location {
            FolderKind::Location
        } else {
            FolderKind::Label
        },
        ..folder
    }
}

pub fn overview(id: i64, folders: Vec<Folder>) -> AccountOverview {
    let server = ServerConfig {
        host: "imap.example.com".into(),
        port: 993,
        security: Security::Tls,
    };
    AccountOverview {
        account: Account {
            id: AccountId(id),
            email: format!("user{id}@example.com"),
            username: format!("user{id}"),
            imap: server,
            auth: AccountAuth::Password,
            mode: Some(AccountMode::Standard),
            gmail_server: false,
            server_saves_sent: false,
            created_at: 0,
        },
        folders,
        identities: Vec::new(),
        drafts: 0,
        server_drafts: 0,
        gathered_unread: GatheredUnread::default(),
        outbox: Vec::new(),
    }
}

/// Builds an identity for `email` on `account` using `smtp.example.com`. Identity 1 is
/// the default account identity; others use separate credentials.
pub fn identity(id: i64, account: i64, email: &str) -> Identity {
    Identity {
        id: IdentityId(id),
        account_id: AccountId(account),
        email: email.into(),
        display_name: None,
        username: email.into(),
        smtp: ServerConfig {
            host: "smtp.example.com".into(),
            port: 465,
            security: Security::Tls,
        },
        is_default: id == 1,
        own_login: id != 1,
        saves_sent: None,
        created_at: 0,
    }
}

pub fn account(id: i64, folders: Vec<Folder>) -> AccountEntry {
    AccountEntry::new(overview(id, folders), AccountStatus::default())
}

/// Builds a Gmail account entry for `id` with `folders` (see [`gmail_folder`]).
pub fn gmail(id: i64, folders: Vec<Folder>) -> AccountEntry {
    let mut entry = account(id, folders);
    entry.account.mode = Some(AccountMode::Gmail);
    entry.account.gmail_server = true;
    entry
}

/// Builds a standard account overview with `INBOX` (`id * 10 + 1`), `Sent` (`+ 2`),
/// `Archive` (`+ 3`), and `Trash` (`+ 4`).
pub fn standard_overview(id: i64) -> AccountOverview {
    let folder = |n: i64, name: &str| folder(id * 10 + n, id, name);
    let folders = vec![
        folder(1, "INBOX"),
        folder(2, "Sent"),
        folder(3, "Archive"),
        folder(4, "Trash"),
    ];
    overview(id, folders)
}

pub fn standard(id: i64) -> AccountEntry {
    AccountEntry::new(standard_overview(id), AccountStatus::default())
}

pub fn message(id: i64, account: i64, folder: i64) -> MessageSummary {
    MessageSummary {
        id: MessageId(id),
        account_id: AccountId(account),
        folder_id: FolderId(folder),
        thread_id: catmail_core::ThreadId(id),
        subject: Some(format!("Message {id}")),
        from: Vec::new(),
        to: Vec::new(),
        cc: Vec::new(),
        date: None,
        snippet: None,
        flags: Flags::empty(),
        has_attachments: false,
        labels: Vec::new(),
        others: Vec::new(),
    }
}

/// Returns midday UTC on `day` (e.g. `2020-03-02`) in seconds, which falls on the same
/// calendar day in nearly every time zone.
pub fn midday(day: &str) -> i64 {
    let at = format!("{day}T12:00:00Z").parse::<jiff::Timestamp>();
    at.expect("a day").as_second()
}

pub fn outbox_entry(id: i64, account: i64, status: OutboxStatus) -> OutboxEntry {
    OutboxEntry {
        id: OutboxId(id),
        account_id: AccountId(account),
        identity: catmail_core::IdentityId(1),
        draft_id: None,
        subject: String::new(),
        recipients: Vec::new(),
        message_id: String::new(),
        status,
        attempts: 0,
        next_attempt_at: None,
        scheduled_at: None,
        last_error: None,
        created_at: 0,
    }
}
