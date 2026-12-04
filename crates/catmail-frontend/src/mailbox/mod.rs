//! What the mailbox window shows, apart from how: the places the sidebar selects, what
//! the message list lists, each account as the sidebar shows it, and what the tray and
//! the notifications ask of it ([`Asks`]). Its panes' models are inside it: the sidebar's
//! folders ([`folders`]) and what it reads ([`sidebar`]), the list's rows ([`list`]), the
//! commands on messages ([`commands`]), what the reading pane says ([`reader`]), the rules
//! that sort arriving mail as their dialog and Settings show them ([`rules`]), and which
//! engine events read what again ([`refresh`]).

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
use folders::{AccountFolders, FolderIcon};

pub use asks::{Ask, Asks};

/// Opening a folder synced longer ago than this syncs it. Background sync keeps only
/// INBOX current between full syncs; the server can't tell us about the others.
pub const SYNC_ON_OPEN_AFTER: Duration = Duration::from_secs(60);

/// After reading the sidebar or the list again for the engine's events, how long the
/// next events wait to be read together. A sync sends one per batch of messages.
pub const REFRESH_INTERVAL: Duration = Duration::from_millis(200);

/// Where the sidebar's selection is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// Every account's INBOX, as one list.
    Inboxes,
    Folder(FolderId),
    /// The drafts kept here (the server's Drafts folder holds copies of them).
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

    /// The account the place belongs to, among these; none for All Inboxes.
    pub fn account_in(self, accounts: &[AccountEntry]) -> Option<&AccountEntry> {
        accounts.iter().find(|a| match self {
            Place::Inboxes => false,
            Place::Folder(id) => a.folders.find(id).is_some(),
            Place::Drafts(account) | Place::Outbox(account) => a.account.id == account,
        })
    }

    /// Whether these accounts have it. All Inboxes only with more than one: of one
    /// account, it is that account's INBOX.
    pub fn is_in(self, accounts: &[AccountEntry]) -> bool {
        match self {
            Place::Inboxes => accounts.len() > 1,
            _ => self.account_in(accounts).is_some(),
        }
    }

    /// Where the mailbox starts: All Inboxes if there are, else the first INBOX (or the
    /// first folder that holds messages).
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

    /// The folders whose messages it lists: one, or for All Inboxes each account's INBOX;
    /// none for the drafts and the outbox.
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

/// Where to take the mailbox: a place, or an account's INBOX and a message to open there
/// (what a notification was about), which the mailbox finds among its folders. Not All
/// Inboxes, even if shown: the message may be too far down to be loaded there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    Place(Place),
    Inbox {
        account: AccountId,
        message: Option<MessageId>,
    },
}

impl Destination {
    /// The place it is among these accounts, if still there, and the message to open
    /// there.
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
    /// Every account's INBOX.
    Inboxes,
    Folder(FolderId),
    Search(String),
    Drafts(AccountId),
    Outbox(AccountId),
}

impl Source {
    /// Whether it lists messages, which can be checked; not drafts or the outbox.
    pub fn lists_messages(&self) -> bool {
        matches!(
            self,
            Source::Inboxes | Source::Folder(_) | Source::Search(_)
        )
    }

    /// The folder a message of `entry`'s listed here is looked at in: on Gmail, the label
    /// it leaves when moved to another, and one its row needn't name. In All Inboxes its
    /// account's INBOX; none for search results, which come from anywhere.
    pub fn shown_in(&self, entry: &AccountEntry) -> Option<FolderId> {
        match self {
            Source::Inboxes => entry.folders.with_role(FolderRole::Inbox).map(|f| f.id),
            Source::Folder(id) => entry.folders.get(*id).map(|f| f.id),
            Source::Search(_) | Source::Drafts(_) | Source::Outbox(_) => None,
        }
    }

    /// [`shown_in`](Self::shown_in) for each account that has such a folder: worked out
    /// once for the rows, which look theirs up.
    pub fn shown_in_each(&self, accounts: &[AccountEntry]) -> HashMap<AccountId, FolderId> {
        let shown_in = |entry: &AccountEntry| Some((entry.account.id, self.shown_in(entry)?));
        accounts.iter().filter_map(shown_in).collect()
    }
}

/// The list's title: the place's name, or what is searched for.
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

/// What the list's title adds: how many are unread, or why the outbox waits.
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
    /// The addresses it sends as, the default first.
    pub identities: Vec<Identity>,
    pub folders: AccountFolders,
    pub drafts: usize,
    /// Still to be sent (sent ones leave the outbox).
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

    /// Whether its folders are Gmail's labels.
    pub fn has_labels(&self) -> bool {
        self.account.mode == Some(AccountMode::Gmail)
    }

    pub fn folder_noun(&self) -> &'static str {
        if self.has_labels() { "label" } else { "folder" }
    }

    /// What the context menu of `folder` (`None`: of the account's heading) offers. New
    /// always makes one in what was right-clicked, the top for the heading, and is left
    /// out where the user may not make one ([`can_create_in`](catmail_core::can_create_in));
    /// Rename and Delete only for a folder the user may change.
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

    /// The title of the dialog that names a new folder, in `parent` or at the top.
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

    /// The folder (a level that holds no messages too), if the user may change it.
    pub fn changeable_folder(&self, id: FolderId) -> Option<&Folder> {
        self.folders.get(id).filter(|_| self.folders.can_change(id))
    }

    /// What deleting the folder asks and says, if the user may delete it. It can't be
    /// undone; a Gmail label only comes off its messages.
    pub fn folder_deletion(&self, id: FolderId) -> Option<FolderDeletion> {
        let folder = self.changeable_folder(id)?;
        // On Gmail, every folder the user may change is a label.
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
    /// A new folder in this one, or at the top of the account's.
    New(Option<FolderId>),
    Rename(FolderId),
    Delete(FolderId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderDeletion {
    /// The question, and what goes with the folder.
    pub confirm: Confirm,
    /// The error summary if deleting fails ("Couldn't delete the folder").
    pub failure: Text,
}

/// One line on what is wrong with the connection, if anything: the first account the
/// engine can't get through to (each of its addresses that can't send). A sync going on
/// is told by the Sync button alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionNote {
    text: Text,
    /// The account it names, when what it asks is to sign in to it again.
    sign_in_again: Option<AccountId>,
}

impl ConnectionNote {
    pub fn text(&self) -> &Text {
        &self.text
    }

    /// The account to sign in to again, for the action that does it.
    pub fn sign_in_again(&self) -> Option<AccountId> {
        self.sign_in_again
    }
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
            return Some(ConnectionNote {
                text,
                sign_in_again: problem.needs_sign_in().then_some(entry.account.id),
            });
        }
        // Sending found the sign-in over first (IMAP's connection still open, say).
        if status.send.iter().any(|p| p.problem.needs_sign_in()) {
            return Some(ConnectionNote {
                text: crate::login::sign_in_again_title(email),
                sign_in_again: Some(entry.account.id),
            });
        }
        // Every address whose server is out of reach.
        (!status.send.is_empty()).then(|| {
            let addresses = Text::list(status.send.iter().map(|p| p.email.as_str()));
            ConnectionNote {
                text: Text::key("connection.cant_send_from").arg("addresses", addresses),
                sign_in_again: None,
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use catmail_core::FolderRole;

    use super::*;
    use crate::fixtures::{account, folder, gmail, gmail_folder, standard};

    #[test]
    fn a_sign_in_over_is_offered_again_whichever_found_it() {
        use catmail_core::{ErrorKind, IdentityId, ReportedError, SendProblem, ServerProblem};
        let problem = |kind| ServerProblem {
            error: ReportedError {
                kind,
                message: "no".into(),
                transient: false,
            },
            since: 0,
            failures: 1,
        };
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
        assert_eq!(note.sign_in_again(), None);

        entry.status.send = vec![send(ErrorKind::Reauthorize)];
        let note = connection_note(std::slice::from_ref(&entry)).unwrap();
        assert_eq!(note.text(), &crate::login::sign_in_again_title(&email));
        assert_eq!(note.sign_in_again(), Some(AccountId(1)));

        entry.status.send.clear();
        entry.status.sync = Some(problem(ErrorKind::Reauthorize));
        let note = connection_note(std::slice::from_ref(&entry)).unwrap();
        assert_eq!(note.sign_in_again(), Some(AccountId(1)));
        entry.status.sync = Some(problem(ErrorKind::Auth));
        let note = connection_note(std::slice::from_ref(&entry)).unwrap();
        assert_eq!(note.sign_in_again(), None, "a password to fix");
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
