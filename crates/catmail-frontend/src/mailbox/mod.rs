//! Mailbox window state and pane models.
//!
//! Defines the navigation targets ([`Place`], [`Destination`], [`Source`]), account
//! entries, connection notes, and user-requested actions ([`Asks`]):
//! - [`folders`]: sidebar folder tree built from flat engine folders
//! - [`sidebar`]: account loading, selection preservation, and draft counts
//! - [`list`]: message rows, paging, day grouping, and selection tracking
//! - [`commands`]: message actions, applicability, and confirmation prompts
//! - [`reader`]: message header formatting and attachment metadata
//! - [`rules`]: rule editor forms, review diffs, and block-list formatting
//! - [`refresh`]: mapping engine events to UI refreshes and throttling

mod asks;
pub mod commands;
pub mod folders;
pub mod list;
pub mod reader;
pub mod refresh;
pub mod rules;
pub mod sidebar;

use std::collections::HashMap;
use std::time::Duration;

use catmail_core::{
    Account, AccountId, AccountMode, AccountOverview, AccountStatus, ErrorKind, Folder, FolderId,
    FolderRole, Identity, MessageId, OutboxEntry,
};

use crate::confirm::Confirm;
use crate::i18n::{self, Text};
use crate::login::PasswordOf;
use folders::{AccountFolders, FolderIcon};

pub use asks::{Ask, Asks};

/// Triggers a sync when opening a folder whose last sync is older than this.
/// Background sync only keeps INBOX current between full syncs because the server
/// does not push updates for other folders.
pub const SYNC_ON_OPEN_AFTER: Duration = Duration::from_secs(60);

/// Debounce window for coalescing engine events before refreshing the sidebar or list.
/// A sync emits one event per batch of messages.
pub const REFRESH_INTERVAL: Duration = Duration::from_millis(200);

/// A destination selectable in the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// Unified view combining every account's INBOX.
    Inboxes,
    Folder(FolderId),
    /// Local drafts for an account (the server's Drafts folder holds synced copies).
    Drafts(AccountId),
    Outbox(AccountId),
}

impl Place {
    pub fn source(self) -> Source {
        match self {
            Place::Inboxes => Source::Inboxes,
            Place::Folder(id) => Source::Folder(id),
            Place::Drafts(account) => Source::Drafts(account),
            Place::Outbox(account) => Source::Outbox(account),
        }
    }

    /// Returns the account that owns this place, or `None` for All Inboxes.
    pub fn account_in(self, accounts: &[AccountEntry]) -> Option<&AccountEntry> {
        accounts.iter().find(|a| match self {
            Place::Inboxes => false,
            Place::Folder(id) => a.folders.find(id).is_some(),
            Place::Drafts(account) | Place::Outbox(account) => a.account.id == account,
        })
    }

    /// Returns whether this place exists among `accounts`.
    /// All Inboxes only applies when there are multiple accounts; for a single account,
    /// it is replaced by that account's INBOX.
    pub fn is_in(self, accounts: &[AccountEntry]) -> bool {
        match self {
            Place::Inboxes => accounts.len() > 1,
            _ => self.account_in(accounts).is_some(),
        }
    }

    /// Returns the default starting place: All Inboxes if available, otherwise the first
    /// INBOX or selectable folder.
    pub fn start(accounts: &[AccountEntry]) -> Option<Place> {
        Place::Inboxes
            .is_in(accounts)
            .then_some(Place::Inboxes)
            .or_else(|| {
                accounts.iter().find_map(|a| {
                    a.folders
                        .with_role(FolderRole::Inbox)
                        .or_else(|| a.folders.nodes().find_map(|n| n.selectable()))
                        .map(|f| Place::Folder(f.id))
                })
            })
    }

    /// Returns the folders whose messages this place lists (empty for Drafts and Outbox).
    pub fn folders(self, accounts: &[AccountEntry]) -> Vec<&Folder> {
        match self {
            Place::Inboxes => accounts
                .iter()
                .filter_map(|a| a.folders.with_role(FolderRole::Inbox))
                .collect(),
            Place::Folder(id) => accounts
                .iter()
                .find_map(|a| a.folders.find(id)?.selectable())
                .into_iter()
                .collect(),
            Place::Drafts(_) | Place::Outbox(_) => Vec::new(),
        }
    }

    pub fn label(self, accounts: &[AccountEntry]) -> Option<Text> {
        Some(match self {
            Place::Inboxes => Text::key("folder.all_inboxes"),
            Place::Folder(id) => {
                let folders = &self.account_in(accounts)?.folders;
                folders.node_label(folders.find(id)?)
            }
            Place::Drafts(_) => i18n::folder_role(FolderRole::Drafts),
            Place::Outbox(_) => Text::key("folder.outbox"),
        })
    }

    pub fn icon(self, accounts: &[AccountEntry]) -> FolderIcon {
        match self {
            Place::Inboxes => FolderIcon::Inboxes,
            Place::Folder(id) => {
                let node = self.account_in(accounts).and_then(|a| a.folders.find(id));
                folders::icon(node.and_then(|n| n.folder.as_ref()))
            }
            Place::Drafts(_) => FolderIcon::Role(FolderRole::Drafts),
            Place::Outbox(_) => FolderIcon::Outbox,
        }
    }
}

/// Target location for navigating the mailbox: a [`Place`], or an account's INBOX with
/// a specific message to open. Notifications target the account's INBOX rather than All
/// Inboxes because the message may be too far down to be loaded in All Inboxes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    Place(Place),
    Inbox {
        account: AccountId,
        message: Option<MessageId>,
    },
}

impl Destination {
    /// Resolves this destination to a [`Place`] in `accounts` and an optional message ID to open.
    pub fn find(self, accounts: &[AccountEntry]) -> Option<(Place, Option<MessageId>)> {
        match self {
            Destination::Place(place) => place.is_in(accounts).then_some((place, None)),
            Destination::Inbox { account, message } => {
                let inbox = AccountEntry::find(accounts, account)?
                    .folders
                    .with_role(FolderRole::Inbox)?;
                Some((Place::Folder(inbox.id), message))
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// Every account's INBOX combined.
    Inboxes,
    Folder(FolderId),
    Search(String),
    Drafts(AccountId),
    Outbox(AccountId),
}

impl Source {
    /// Returns whether this source lists messages (rather than drafts or outbox entries).
    pub fn lists_messages(&self) -> bool {
        matches!(
            self,
            Source::Inboxes | Source::Folder(_) | Source::Search(_)
        )
    }

    /// Returns the folder context in which `entry`'s messages are viewed from this source.
    /// On Gmail, moving a message to another label removes this label, and message rows
    /// omit it from their label pills. Returns `None` for searches, drafts, and outbox.
    pub fn shown_in(&self, entry: &AccountEntry) -> Option<FolderId> {
        match self {
            Source::Inboxes => entry.folders.with_role(FolderRole::Inbox).map(|f| f.id),
            Source::Folder(id) => entry.folders.get(*id).map(|f| f.id),
            Source::Search(_) | Source::Drafts(_) | Source::Outbox(_) => None,
        }
    }

    /// Computes [`shown_in`](Self::shown_in) once for each account so message rows can look
    /// up their viewed folder.
    pub fn shown_in_each(&self, accounts: &[AccountEntry]) -> HashMap<AccountId, FolderId> {
        let shown_in = |entry: &AccountEntry| Some((entry.account.id, self.shown_in(entry)?));
        accounts.iter().filter_map(shown_in).collect()
    }
}

/// Returns the heading for the message list (the place name or search query).
pub fn list_title(
    source: Option<&Source>,
    place: Option<Place>,
    accounts: &[AccountEntry],
) -> Text {
    match source {
        Some(Source::Search(text)) => Text::key("list.results_for").arg("query", text),
        _ => place
            .and_then(|place| place.label(accounts))
            .unwrap_or_default(),
    }
}

/// Returns the subtitle for the message list (unread count or outbox waiting status).
pub fn list_note(
    source: Option<&Source>,
    place: Option<Place>,
    accounts: &[AccountEntry],
) -> Option<Text> {
    match source? {
        Source::Inboxes | Source::Folder(_) => {
            let unread = crate::mailbox::folders::unread(place?.folders(accounts));
            (unread > 0).then(|| Text::key("list.unread_count").arg("count", unread))
        }
        Source::Outbox(account) => AccountEntry::find(accounts, *account)
            .filter(|a| !a.status.send.is_empty() || a.status.sync.is_some())
            .map(|_| Text::key("list.outbox_waiting_connection")),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AccountEntry {
    pub account: Account,
    /// Sender identities for this account, with the default identity first.
    pub identities: Vec<Identity>,
    pub folders: AccountFolders,
    pub drafts: usize,
    /// Messages waiting to be sent (sent entries are removed from the outbox).
    pub outbox: Vec<OutboxEntry>,
    pub status: AccountStatus,
}

impl AccountEntry {
    pub fn new(overview: AccountOverview, status: AccountStatus) -> Self {
        Self {
            account: overview.account,
            identities: overview.identities,
            folders: AccountFolders::new(overview.folders),
            drafts: overview.drafts,
            outbox: overview.outbox,
            status,
        }
    }

    pub fn find(accounts: &[AccountEntry], id: AccountId) -> Option<&AccountEntry> {
        accounts.iter().find(|e| e.account.id == id)
    }

    pub fn outbox_needs_user(&self) -> bool {
        self.outbox.iter().any(|e| e.status.needs_user())
    }

    /// Returns whether this account uses Gmail labels instead of standard IMAP folders.
    pub fn has_labels(&self) -> bool {
        self.account.mode == Some(AccountMode::Gmail)
    }

    pub fn folder_noun(&self) -> &'static str {
        if self.has_labels() { "label" } else { "folder" }
    }

    /// Returns the context menu actions for `folder` (or the account heading when `folder`
    /// is `None`). New creates a child under the target (or at the top level) when
    /// [`can_create_in`](catmail_core::can_create_in) allows it; Rename and Delete appear
    /// only for mutable folders.
    pub fn folder_menu_entries(&self, folder: Option<FolderId>) -> Vec<FolderMenuEntry> {
        let Some(id) = folder else {
            return vec![FolderMenuEntry::New(None)];
        };
        let mut entries = Vec::new();
        if self.folders.can_create_in(id) {
            entries.push(FolderMenuEntry::New(Some(id)));
        }
        if self.folders.can_change(id) {
            entries.extend([FolderMenuEntry::Rename(id), FolderMenuEntry::Delete(id)]);
        }
        entries
    }

    pub fn folder_menu_label(&self, entry: FolderMenuEntry) -> Text {
        Text::key(match entry {
            FolderMenuEntry::New(_) if self.has_labels() => "folder.menu.new_label",
            FolderMenuEntry::New(_) => "folder.menu.new_folder",
            FolderMenuEntry::Rename(_) => "common.rename",
            FolderMenuEntry::Delete(_) => "common.delete",
        })
    }

    /// Returns the dialog title for creating a new folder or label under `parent` (or at
    /// the top level).
    pub fn new_folder_title(&self, parent: Option<FolderId>) -> Text {
        let (in_parent, at_top) = if self.has_labels() {
            ("folder.new_label_in_title", "folder.new_label_title")
        } else {
            ("folder.new_folder_in_title", "folder.new_folder_title")
        };
        match parent.and_then(|id| self.folders.get(id)) {
            Some(parent) => Text::key(in_parent).arg("parent", parent.leaf_name()),
            None => Text::key(at_top),
        }
    }

    /// Returns the folder (including non-selectable hierarchy nodes) if the user can
    /// rename or delete it.
    pub fn changeable_folder(&self, id: FolderId) -> Option<&Folder> {
        self.folders.get(id).filter(|_| self.folders.can_change(id))
    }

    /// Builds the confirmation prompt and error summary for deleting `id`, if the user can
    /// delete it. Folder deletion cannot be undone; deleting a Gmail label only removes the
    /// label from its messages.
    pub fn folder_deletion(&self, id: FolderId) -> Option<FolderDeletion> {
        let folder = self.changeable_folder(id)?;
        // On Gmail, every mutable folder is a user label.
        let label = self.has_labels();
        let consequence = Text::key(match (label, self.folders.has_subfolders(id)) {
            (true, false) => "folder.delete.label_desc",
            (true, true) => "folder.delete.nested_label_desc",
            (false, false) => "folder.delete.folder_desc",
            (false, true) => "folder.delete.nested_folder_desc",
        });
        Some(FolderDeletion {
            confirm: Confirm {
                title: Text::key("folder.delete_title").arg("name", folder.leaf_name()),
                description: consequence,
                action: Text::key("common.delete"),
            },
            failure: Text::key(if label {
                "error.delete_label"
            } else {
                "error.delete_folder"
            }),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderMenuEntry {
    /// Create a new subfolder under the given parent, or at the top level if `None`.
    New(Option<FolderId>),
    Rename(FolderId),
    Delete(FolderId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderDeletion {
    /// Confirmation prompt describing the deletion impact.
    pub confirm: Confirm,
    /// Error summary shown if deletion fails (for example, "Couldn't delete the folder").
    pub failure: Text,
}

/// Single-line connection error summary for the first account that cannot sync or send.
/// Active sync progress is shown by the Sync button rather than this note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionNote {
    text: Text,
    remedy: Option<Remedy>,
}

/// User action that resolves a [`ConnectionNote`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Remedy {
    /// Re-authorize the account in the browser because its OAuth session expired.
    SignInAgain(AccountId),
    /// Prompt for a new password because the stored password is missing or rejected.
    Password(PasswordOf),
}

impl Remedy {
    /// Returns the button label for this remedy.
    pub fn label(self) -> Text {
        Text::key(match self {
            Self::SignInAgain(_) => "sidebar.sign_in_again",
            Self::Password(_) => "sidebar.enter_password",
        })
    }
}

impl ConnectionNote {
    pub fn text(&self) -> &Text {
        &self.text
    }

    /// Returns the user action that resolves this problem, if one is available.
    pub fn remedy(&self) -> Option<Remedy> {
        self.remedy
    }
}

/// Returns a password remedy for an account-level auth failure, or `None` for OAuth accounts.
fn account_password(entry: &AccountEntry) -> Option<Remedy> {
    PasswordOf::of_account(&entry.account).map(Remedy::Password)
}

pub fn connection_note(accounts: &[AccountEntry]) -> Option<ConnectionNote> {
    accounts.iter().find_map(|entry| {
        let email = &entry.account.email;
        let status = &entry.status;
        if let Some(problem) = &status.sync {
            let text = match problem.error.kind {
                ErrorKind::Auth => Text::key("connection.cant_sign_in").arg("email", email),
                ErrorKind::Reauthorize => crate::login::sign_in_again_title(email),
                ErrorKind::Network => Text::key("connection.cant_reach").arg("email", email),
                ErrorKind::OverLimit => Text::key("connection.over_limit").arg("email", email),
                _ => Text::key("connection.cant_sync").arg("email", email),
            };
            let remedy = match problem.error.kind {
                ErrorKind::Reauthorize => Some(Remedy::SignInAgain(entry.account.id)),
                // A rejected OAuth access token cannot be fixed by entering a password.
                ErrorKind::Auth => account_password(entry),
                _ => None,
            };
            return Some(ConnectionNote { text, remedy });
        }
        // SMTP may detect an expired OAuth session while the IMAP connection is still open.
        if status.send.iter().any(|p| p.problem.needs_sign_in()) {
            return Some(ConnectionNote {
                text: crate::login::sign_in_again_title(email),
                remedy: Some(Remedy::SignInAgain(entry.account.id)),
            });
        }
        // List all sender addresses whose SMTP server failed.
        (!status.send.is_empty()).then(|| {
            let addresses = Text::list(status.send.iter().map(|p| p.email.as_str()));
            // Offer a password prompt for the first failed identity with a password (falling
            // back to the account password), skipping OAuth failures.
            let mut rejected = status.send.iter().filter(|p| p.problem.login_rejected());
            let remedy = rejected.find_map(|p| {
                let identity = entry.identities.iter().find(|i| i.id == p.identity)?;
                PasswordOf::sending(&entry.account, identity).map(Remedy::Password)
            });
            ConnectionNote {
                text: Text::key("connection.cant_send_from").arg("addresses", addresses),
                remedy,
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use catmail_core::FolderRole;

    use super::*;
    use crate::fixtures::{account, folder, gmail, gmail_folder, identity, standard};

    fn problem(kind: ErrorKind) -> catmail_core::ServerProblem {
        catmail_core::ServerProblem {
            error: catmail_core::ReportedError {
                kind,
                message: "no".into(),
                transient: false,
            },
            since: 0,
            failures: 1,
        }
    }

    #[test]
    fn a_sign_in_over_is_offered_again_whichever_found_it() {
        use catmail_core::{IdentityId, SendProblem};
        let mut entry = standard(1);
        let email = entry.account.email.clone();
        let send = |kind| SendProblem {
            identity: IdentityId(1),
            email: email.clone(),
            problem: problem(kind),
        };

        entry.status.send = vec![send(ErrorKind::Network)];
        let note = connection_note(std::slice::from_ref(&entry)).unwrap();
        assert_eq!(
            note.text(),
            &Text::key("connection.cant_send_from").arg("addresses", Text::list([&email]))
        );
        assert_eq!(note.remedy(), None);

        let again = Some(Remedy::SignInAgain(AccountId(1)));
        entry.status.send = vec![send(ErrorKind::Reauthorize)];
        let note = connection_note(std::slice::from_ref(&entry)).unwrap();
        assert_eq!(note.text(), &crate::login::sign_in_again_title(&email));
        assert_eq!(note.remedy(), again);

        entry.status.send.clear();
        entry.status.sync = Some(problem(ErrorKind::Reauthorize));
        let note = connection_note(std::slice::from_ref(&entry)).unwrap();
        assert_eq!(note.remedy(), again);
    }

    #[test]
    fn a_rejected_password_is_asked_for_again_of_whose_login_it_is() {
        use catmail_core::{AccountAuth, IdentityId, OAuthProvider, SendProblem};
        let send = |id, kind| SendProblem {
            identity: IdentityId(id),
            email: format!("address{id}@example.com"),
            problem: problem(kind),
        };
        let mut entry = standard(1);
        // Identity 1 shares the account login; identity 2 has its own SMTP credentials.
        entry.identities = vec![
            identity(1, 1, "address1@example.com"),
            identity(2, 1, "address2@example.com"),
        ];
        let remedy = |entry: &AccountEntry| {
            let note = connection_note(std::slice::from_ref(entry)).unwrap();
            note.remedy()
        };
        let of_account = Remedy::Password(PasswordOf::Account(AccountId(1)));
        let account = Some(of_account);

        entry.status.sync = Some(problem(ErrorKind::Auth));
        assert_eq!(remedy(&entry), account);
        assert_eq!(of_account.label(), Text::key("sidebar.enter_password"));
        entry.status.sync = Some(problem(ErrorKind::Network));
        assert_eq!(remedy(&entry), None);

        // SMTP auth failure on identity 2 prompts for identity 2's password.
        entry.status.sync = None;
        entry.status.send = vec![send(1, ErrorKind::Network), send(2, ErrorKind::Auth)];
        let own = PasswordOf::Identity(AccountId(1), IdentityId(2));
        let email = |of: PasswordOf| of.email(&entry.account, &entry.identities);
        assert_eq!(email(own), Some("address2@example.com"));
        assert_eq!(
            email(PasswordOf::Account(AccountId(1))),
            Some("user1@example.com")
        );
        let of_account_login = PasswordOf::Identity(AccountId(1), IdentityId(1));
        assert_eq!(email(of_account_login), None, "it has none of its own");
        let own = Remedy::Password(own);
        assert_eq!(remedy(&entry), Some(own));
        entry.status.send = vec![send(1, ErrorKind::Auth)];
        assert_eq!(remedy(&entry), account, "it sends with the account's login");

        // Rejected OAuth credentials do not offer a password prompt.
        entry.account.auth = AccountAuth::OAuth(OAuthProvider::Google);
        assert_eq!(remedy(&entry), None);
        entry.status.sync = Some(problem(ErrorKind::Auth));
        assert_eq!(remedy(&entry), None);
        // Custom SMTP identities on an OAuth account still use their own passwords.
        entry.status.sync = None;
        entry.status.send = vec![send(2, ErrorKind::Auth)];
        assert_eq!(remedy(&entry), Some(own));
        // An account-level SMTP failure before a custom identity must not hide the
        // identity's password prompt.
        entry.status.send = vec![send(1, ErrorKind::Auth), send(2, ErrorKind::Auth)];
        assert_eq!(remedy(&entry), Some(own));
    }

    #[test]
    fn a_place_is_named_and_drawn_as_the_sidebar_shows_it() {
        let accounts = [
            standard(1),
            gmail(
                2,
                vec![gmail_folder(21, 2, "INBOX"), gmail_folder(22, 2, "Work")],
            ),
            account(3, vec![folder(31, 3, "Projects/2026")]),
        ];
        let (inbox, sent) = (FolderId(11), FolderId(12));
        #[rustfmt::skip]
        let cases = [
            (Place::Inboxes, Text::key("folder.all_inboxes"), FolderIcon::Inboxes),
            (Place::Folder(inbox), i18n::folder_role(FolderRole::Inbox), FolderIcon::Role(FolderRole::Inbox)),
            (Place::Folder(sent), i18n::folder_role(FolderRole::Sent), FolderIcon::Role(FolderRole::Sent)),
            (Place::Folder(FolderId(22)), "Work".into(), FolderIcon::Label),
            (Place::Folder(FolderId(31)), "2026".into(), FolderIcon::Folder),
            (Place::Drafts(AccountId(1)), i18n::folder_role(FolderRole::Drafts), FolderIcon::Role(FolderRole::Drafts)),
            (Place::Outbox(AccountId(1)), Text::key("folder.outbox"), FolderIcon::Outbox),
        ];
        for (place, label, icon) in cases {
            assert_eq!(place.label(&accounts), Some(label), "{place:?}");
            assert_eq!(place.icon(&accounts), icon, "{place:?}");
        }
        assert_eq!(Place::Folder(FolderId(99)).label(&accounts), None);
        assert_eq!(
            Place::Folder(FolderId(99)).icon(&accounts),
            FolderIcon::Folder
        );
    }
}
