use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{AccountId, FolderId};

/// Well-known folder role detected from IMAP `SPECIAL-USE` attributes or folder names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FolderRole {
    Inbox,
    Sent,
    Drafts,
    Trash,
    Junk,
    Archive,
    All,
    Flagged,
    /// Gmail Important label (`\Important`, RFC 8457).
    Important,
}

impl FolderRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inbox => "inbox",
            Self::Sent => "sent",
            Self::Drafts => "drafts",
            Self::Trash => "trash",
            Self::Junk => "junk",
            Self::Archive => "archive",
            Self::All => "all",
            Self::Flagged => "flagged",
            Self::Important => "important",
        }
    }

    /// Returns `true` if unread messages in this folder count toward unread badges
    /// (excludes Sent, Junk, and Trash).
    pub fn counts_unread(self) -> bool {
        !matches!(self, Self::Sent | Self::Junk | Self::Trash)
    }
}

impl FromStr for FolderRole {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s {
            "inbox" => Self::Inbox,
            "sent" => Self::Sent,
            "drafts" => Self::Drafts,
            "trash" => Self::Trash,
            "junk" => Self::Junk,
            "archive" => Self::Archive,
            "all" => Self::All,
            "flagged" => Self::Flagged,
            "important" => Self::Important,
            other => return Err(format!("unknown folder role `{other}`")),
        })
    }
}

/// Role of a mailbox within an account (see `docs/architecture/labels.md`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FolderKind {
    /// Physical message storage where each message lives under a unique UID. All standard
    /// IMAP mailboxes use this; Gmail uses it only for All Mail, Trash, and Spam.
    #[default]
    Location,
    /// Gmail label applied to messages in a location mailbox. Not synced directly; its
    /// message list comes from `message_labels`.
    Label,
}

impl FolderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Location => "location",
            Self::Label => "label",
        }
    }
}

impl FromStr for FolderKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s {
            "location" => Self::Location,
            "label" => Self::Label,
            other => return Err(format!("unknown folder kind `{other}`")),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    pub id: FolderId,
    pub account_id: AccountId,
    /// Full mailbox path for display, such as `INBOX` or `Archive/2026`, separated by
    /// `delimiter`.
    pub name: String,
    pub delimiter: Option<char>,
    pub role: Option<FolderRole>,
    pub kind: FolderKind,
    /// False for hidden Gmail labels omitted from IMAP `LIST` but still stored on
    /// messages.
    pub listed: bool,
    /// False for hierarchy-only containers (`\Noselect`) that cannot hold messages.
    pub selectable: bool,
    /// False when the server forbids child mailboxes (`\Noinferiors`).
    pub inferiors: bool,
    pub unread_count: u32,
    pub total_count: u32,
    /// Last completed sync time as a Unix timestamp in seconds.
    pub last_synced_at: Option<i64>,
}

impl Folder {
    /// Returns `true` if this folder is an assignable Gmail label (excludes Starred,
    /// which maps to `\Flagged`).
    pub fn is_label(&self) -> bool {
        self.kind == FolderKind::Label && self.role != Some(FolderRole::Flagged)
    }

    /// Returns `true` if this is a visible user-created Gmail label. Excludes system
    /// labels (`INBOX`, `Sent`, `Drafts`, `Important`) and labels hidden from IMAP.
    pub fn is_user_label(&self) -> bool {
        self.kind == FolderKind::Label && self.role.is_none() && self.listed
    }

    /// Returns the final path segment (for example, `2026` in `Archive/2026`).
    pub fn leaf_name(&self) -> &str {
        self.delimiter
            .and_then(|d| self.name.rsplit_once(d))
            .map_or(&self.name, |(_, leaf)| leaf)
    }

    /// Returns `true` if `other` is a descendant of this folder at any depth.
    pub fn is_above(&self, other: &Folder) -> bool {
        self.delimiter.is_some_and(|d| {
            other
                .name
                .strip_prefix(self.name.as_str())
                .is_some_and(|rest| rest.starts_with(d))
        })
    }
}

/// Returns `true` if the user can rename or delete `folder` (excludes system-role
/// folders, their ancestors such as `[Gmail]`, and hidden labels).
pub fn can_change_folder(folders: &[Folder], folder: FolderId) -> bool {
    let Some(folder) = folders.iter().find(|f| f.id == folder) else {
        return false;
    };
    folder.listed && !holds(folders, folder, |f| f.role.is_some())
}

/// Returns `true` if the user can create a subfolder inside `parent`. Requires a listed
/// folder with a delimiter that allows inferiors, excluding special folders (except
/// `Archive`) and their ancestors.
pub fn can_create_in(folders: &[Folder], parent: FolderId) -> bool {
    let special = |f: &Folder| f.role.is_some_and(|role| role != FolderRole::Archive);
    let Some(parent) = folders.iter().find(|f| f.id == parent) else {
        return false;
    };
    parent.listed
        && parent.inferiors
        && parent.delimiter.is_some()
        && !holds(folders, parent, special)
}

/// Returns `true` if `folder` or any of its descendants matches `special`.
fn holds(folders: &[Folder], folder: &Folder, special: impl Fn(&Folder) -> bool) -> bool {
    special(folder) || folders.iter().any(|f| special(f) && folder.is_above(f))
}

/// Returns the canonical folder for `role` (used for Delete, Archive, and Sent). When
/// multiple folders share a role, picks the selectable one with the lowest ID, matching
/// `Folders::by_role`.
pub fn special_folder(folders: &[Folder], role: FolderRole) -> Option<&Folder> {
    folders
        .iter()
        .filter(|f| f.selectable && f.role == Some(role))
        .min_by_key(|f| f.id)
}

/// Effect of deleting a message unless permanent deletion is forced ([`DeleteMode`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteOutcome {
    /// Moves the message to Trash so it can be recovered.
    ToTrash(FolderId),
    /// Deletes the message permanently because it is already in Trash.
    Permanent,
    /// Deletes the message permanently because the account has no Trash folder.
    NoTrash,
}

impl DeleteOutcome {
    /// Determines the deletion outcome for a message in `from`. Any Trash-role folder
    /// counts as Trash, not just [`special_folder`].
    pub fn of(folders: &[Folder], from: FolderId) -> Self {
        if role_of(folders, from) == Some(FolderRole::Trash) {
            return Self::Permanent;
        }
        match special_folder(folders, FolderRole::Trash) {
            Some(trash) => Self::ToTrash(trash.id),
            None => Self::NoTrash,
        }
    }

    pub fn is_permanent(self) -> bool {
        !matches!(self, Self::ToTrash(_))
    }
}

/// Policy for deleting messages across one or more accounts; the engine evaluates each
/// message individually.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteMode {
    /// Moves to Trash, or deletes permanently if already in Trash. Fails if the account
    /// has no Trash folder.
    ToTrash,
    /// Moves to Trash only; refuses the entire batch if any message is already in Trash
    /// or lacks a Trash folder (used by AI agents).
    OnlyToTrash,
    /// Applies each message's [`DeleteOutcome`], including permanent deletion when no
    /// Trash folder exists, after user confirmation.
    ByOutcome,
    /// Permanently deletes all messages.
    Permanent,
}

/// Plan for moving or archiving a message (see `docs/architecture/labels.md`). On
/// standard accounts every mailbox is a location; on Gmail only Trash and Spam moves
/// change location, while other moves update labels.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MovePlan {
    /// Destination location folder, if location changes.
    pub to: Option<FolderId>,
    /// Labels to remove after moving: the source label view, plus labels Gmail strips
    /// automatically in Trash and Spam (applied locally ahead of sync).
    pub remove: Vec<FolderId>,
    /// Label to add after moving.
    pub add: Option<FolderId>,
}

/// Reason a message cannot be moved to a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unmovable {
    /// Target folder does not belong to the account.
    NotFound,
    /// Target folder is a non-selectable hierarchy node (`\Noselect`).
    HoldsNoMessages,
    /// Target is Starred, which maps to `\Flagged`; star the message instead.
    Starred,
}

impl MovePlan {
    /// Computes a move plan from location `from` (optionally viewed via label
    /// `shown_in`) to `to`. Moving out of a Gmail label removes that label; returns an
    /// empty plan if already at the destination.
    pub fn of(
        folders: &[Folder],
        from: FolderId,
        shown_in: Option<FolderId>,
        to: FolderId,
    ) -> Result<Self, Unmovable> {
        let target = folders
            .iter()
            .find(|f| f.id == to)
            .ok_or(Unmovable::NotFound)?;
        if !target.selectable {
            return Err(Unmovable::HoldsNoMessages);
        }
        // Keep Starred (`\Flagged`): moving out of Starred does not unstar the message.
        let shown = shown_in
            .and_then(|id| folders.iter().find(|f| f.id == id))
            .filter(|f| f.is_label())
            .map(|f| f.id);
        Ok(match target.kind {
            // Moving into the message's current location only removes the source label
            // (moving from INBOX to All Mail archives it).
            FolderKind::Location if to == from => Self {
                remove: shown.into_iter().collect(),
                ..Self::default()
            },
            FolderKind::Location => Self {
                to: Some(to),
                remove: taken_off_in(folders, target),
                ..Self::default()
            },
            FolderKind::Label if !target.is_label() => return Err(Unmovable::Starred),
            FolderKind::Label if shown_in == Some(to) => Self::default(),
            FolderKind::Label => {
                // Labels only display messages in All Mail, so messages in Trash or Spam
                // move to All Mail first.
                let all = all_mail(folders);
                Self {
                    to: all.filter(|&all| all != from),
                    remove: shown.filter(|_| all == Some(from)).into_iter().collect(),
                    add: Some(to),
                }
            }
        })
    }

    /// Plans how to archive a message from location `from`. Moves to Archive on standard
    /// accounts (unless already in Archive), or removes `\Inbox` from All Mail on Gmail;
    /// returns `None` if nothing applies.
    pub fn archive(folders: &[Folder], from: FolderId) -> Option<Self> {
        if let Some(inbox) = inbox_label(folders) {
            return (all_mail(folders)? == from).then(|| Self {
                remove: vec![inbox],
                ..Self::default()
            });
        }
        if role_of(folders, from) == Some(FolderRole::Archive) {
            return None;
        }
        Some(Self {
            to: Some(special_folder(folders, FolderRole::Archive)?.id),
            ..Self::default()
        })
    }

    /// Returns a move plan if adding `label` moves the message. Adding `\Inbox` in Gmail
    /// Trash or Spam restores the message to All Mail with the INBOX label.
    pub fn labelling(folders: &[Folder], from: FolderId, label: FolderId) -> Option<Self> {
        if inbox_label(folders)? != label {
            return None;
        }
        Self::of(folders, from, None, label)
            .ok()
            .filter(|plan| plan.to.is_some())
    }

    /// Returns `true` if the account supports archiving (has an Archive folder or Gmail
    /// INBOX label).
    pub fn can_archive(folders: &[Folder]) -> bool {
        inbox_label(folders).is_some() || special_folder(folders, FolderRole::Archive).is_some()
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Returns `true` if this plan modifies a message at location `from` with `labels`.
    pub fn changes(&self, from: FolderId, labels: &[FolderId]) -> bool {
        self.to.is_some_and(|to| to != from)
            || self.remove.iter().any(|l| labels.contains(l))
            || self.add.is_some_and(|l| !labels.contains(&l))
    }
}

/// Returns labels Gmail automatically strips when moving into `location`: `\Inbox` in
/// Trash, plus `\Important` in Spam.
fn taken_off_in(folders: &[Folder], location: &Folder) -> Vec<FolderId> {
    let roles: &[FolderRole] = match location.role {
        Some(FolderRole::Trash) => &[FolderRole::Inbox],
        Some(FolderRole::Junk) => &[FolderRole::Inbox, FolderRole::Important],
        _ => &[],
    };
    roles
        .iter()
        .filter_map(|&role| special_folder(folders, role))
        .filter(|f| f.is_label())
        .map(|f| f.id)
        .collect()
}

pub(crate) fn inbox_label(folders: &[Folder]) -> Option<FolderId> {
    special_folder(folders, FolderRole::Inbox)
        .filter(|f| f.kind == FolderKind::Label)
        .map(|f| f.id)
}

/// Returns Gmail's All Mail location folder, which holds all messages not in Trash or
/// Spam.
pub(crate) fn all_mail(folders: &[Folder]) -> Option<FolderId> {
    special_folder(folders, FolderRole::All)
        .filter(|f| f.kind == FolderKind::Location)
        .map(|f| f.id)
}

fn role_of(folders: &[Folder], id: FolderId) -> Option<FolderRole> {
    folders.iter().find(|f| f.id == id).and_then(|f| f.role)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(id: i64, role: Option<FolderRole>, selectable: bool) -> Folder {
        Folder {
            id: FolderId(id),
            account_id: AccountId(1),
            name: format!("f{id}"),
            delimiter: Some('/'),
            role,
            kind: FolderKind::Location,
            listed: true,
            selectable,
            inferiors: true,
            unread_count: 0,
            total_count: 0,
            last_synced_at: None,
        }
    }

    fn named(id: i64, name: &str, role: Option<FolderRole>) -> Folder {
        Folder {
            name: name.into(),
            ..folder(id, role, true)
        }
    }

    #[test]
    fn folders_with_a_role_or_holding_one_stay_as_they_are() {
        let folders = [
            named(1, "INBOX", Some(FolderRole::Inbox)),
            named(2, "INBOX/Receipts", None),
            named(3, "[Gmail]", None),
            named(4, "[Gmail]/Trash", Some(FolderRole::Trash)),
            named(5, "[Gmail]2", None),
            Folder {
                listed: false,
                ..named(6, "Hidden", None)
            },
        ];
        let changeable: Vec<i64> = folders
            .iter()
            .filter(|f| can_change_folder(&folders, f.id))
            .map(|f| f.id.0)
            .collect();
        assert_eq!(changeable, [2, 5]);
        let open: Vec<i64> = folders
            .iter()
            .filter(|f| can_create_in(&folders, f.id))
            .map(|f| f.id.0)
            .collect();
        assert_eq!(open, [2, 5]);
        assert!(!can_change_folder(&folders, FolderId(9)));
        assert_eq!(folders[1].leaf_name(), "Receipts");
        assert!(folders[0].is_above(&folders[1]));
        assert!(!folders[2].is_above(&folders[4]));
    }

    #[test]
    fn folders_go_in_archive_but_not_where_the_server_allows_none() {
        let folders = [
            named(1, "Archive", Some(FolderRole::Archive)),
            named(2, "Sent", Some(FolderRole::Sent)),
            Folder {
                inferiors: false,
                ..named(3, "Leaf", None)
            },
            Folder {
                delimiter: None,
                ..named(4, "Flat", None)
            },
        ];
        let open: Vec<i64> = folders
            .iter()
            .filter(|f| can_create_in(&folders, f.id))
            .map(|f| f.id.0)
            .collect();
        assert_eq!(open, [1]);
    }

    #[test]
    fn the_special_folder_is_the_selectable_one_with_the_lowest_id() {
        let folders = [
            folder(1, Some(FolderRole::Inbox), true),
            folder(5, Some(FolderRole::Trash), true),
            folder(3, Some(FolderRole::Trash), true),
            folder(2, Some(FolderRole::Trash), false),
        ];
        assert_eq!(
            special_folder(&folders, FolderRole::Trash).map(|f| f.id),
            Some(FolderId(3))
        );
        assert!(special_folder(&folders, FolderRole::Archive).is_none());
    }

    #[test]
    fn deleting_from_any_trash_folder_is_for_good() {
        let folders = [
            folder(1, Some(FolderRole::Inbox), true),
            folder(3, Some(FolderRole::Trash), true),
            folder(5, Some(FolderRole::Trash), true),
        ];
        assert_eq!(
            DeleteOutcome::of(&folders, FolderId(1)),
            DeleteOutcome::ToTrash(FolderId(3))
        );
        assert_eq!(
            DeleteOutcome::of(&folders, FolderId(3)),
            DeleteOutcome::Permanent
        );
        // Also a Trash folder, even though not the canonical Trash picked by `special_folder`.
        assert_eq!(
            DeleteOutcome::of(&folders, FolderId(5)),
            DeleteOutcome::Permanent
        );
        assert_eq!(
            DeleteOutcome::of(&folders[..1], FolderId(1)),
            DeleteOutcome::NoTrash
        );
        assert!(!DeleteOutcome::ToTrash(FolderId(3)).is_permanent());
        assert!(DeleteOutcome::NoTrash.is_permanent());
    }

    fn moves_to(to: i64) -> MovePlan {
        MovePlan {
            to: Some(FolderId(to)),
            ..MovePlan::default()
        }
    }

    #[test]
    fn archiving_skips_what_is_archived_already() {
        let folders = [
            folder(1, Some(FolderRole::Inbox), true),
            folder(4, Some(FolderRole::Archive), true),
            folder(6, Some(FolderRole::Archive), true),
        ];
        let archive = |from| MovePlan::archive(&folders, FolderId(from));
        assert_eq!(archive(1), Some(moves_to(4)));
        assert_eq!(archive(4), None);
        assert_eq!(archive(6), None);
        assert_eq!(MovePlan::archive(&folders[..1], FolderId(1)), None);
    }

    /// INBOX (1), Work (2), Starred (3), and Important (4) are labels; All Mail (5),
    /// Trash (6), and Spam (7) are locations.
    fn gmail() -> Vec<Folder> {
        let label = |id, role| Folder {
            kind: FolderKind::Label,
            ..folder(id, role, true)
        };
        vec![
            label(1, Some(FolderRole::Inbox)),
            label(2, None),
            label(3, Some(FolderRole::Flagged)),
            label(4, Some(FolderRole::Important)),
            folder(5, Some(FolderRole::All), true),
            folder(6, Some(FolderRole::Trash), true),
            folder(7, Some(FolderRole::Junk), true),
        ]
    }

    #[test]
    fn moves_on_gmail_change_labels_unless_into_or_out_of_trash_or_spam() {
        let folders = gmail();
        let plan = |from, shown_in: Option<i64>, to| {
            MovePlan::of(
                &folders,
                FolderId(from),
                shown_in.map(FolderId),
                FolderId(to),
            )
        };
        let labels = |add: Option<i64>, remove: Option<i64>| MovePlan {
            to: None,
            add: add.map(FolderId),
            remove: remove.map(FolderId).into_iter().collect(),
        };
        let moves = |to: i64, remove: &[i64]| MovePlan {
            to: Some(FolderId(to)),
            remove: remove.iter().copied().map(FolderId).collect(),
            add: None,
        };
        // Moving from INBOX removes INBOX; moving from All Mail or search only adds Work.
        assert_eq!(plan(5, Some(1), 2), Ok(labels(Some(2), Some(1))));
        assert_eq!(plan(5, Some(5), 2), Ok(labels(Some(2), None)));
        assert_eq!(plan(5, None, 2), Ok(labels(Some(2), None)));
        // Moving from Starred keeps the star; Starred itself cannot be a move target.
        assert_eq!(plan(5, Some(3), 2), Ok(labels(Some(2), None)));
        assert_eq!(plan(5, Some(1), 3), Err(Unmovable::Starred));
        // Moving to All Mail from INBOX archives it; moving to the current view is a no-op.
        assert_eq!(plan(5, Some(1), 5), Ok(labels(None, Some(1))));
        assert!(plan(5, Some(2), 2).unwrap().is_empty());
        assert!(plan(5, None, 5).unwrap().is_empty());
        // Trash and Spam strip INBOX (and Important); moving out moves to All Mail first.
        assert_eq!(plan(5, Some(2), 6), Ok(moves(6, &[1])));
        assert_eq!(plan(6, Some(6), 7), Ok(moves(7, &[1, 4])));
        assert_eq!(plan(6, Some(6), 5), Ok(moves(5, &[])));
        assert_eq!(
            plan(6, Some(6), 1),
            Ok(MovePlan {
                to: Some(FolderId(5)),
                add: Some(FolderId(1)),
                remove: Vec::new()
            })
        );
        assert_eq!(plan(5, None, 9), Err(Unmovable::NotFound));
    }

    #[test]
    fn archiving_on_gmail_takes_inbox_off() {
        let folders = gmail();
        let inbox = MovePlan {
            remove: vec![FolderId(1)],
            ..MovePlan::default()
        };
        assert_eq!(MovePlan::archive(&folders, FolderId(5)), Some(inbox));
        assert_eq!(MovePlan::archive(&folders, FolderId(6)), None);
        assert_eq!(MovePlan::archive(&folders, FolderId(7)), None);
        assert!(MovePlan::can_archive(&folders));
    }

    #[test]
    fn inbox_added_in_trash_or_spam_moves_the_message_there() {
        let folders = gmail();
        let labelling =
            |from, label| MovePlan::labelling(&folders, FolderId(from), FolderId(label));
        let restore = MovePlan {
            to: Some(FolderId(5)),
            add: Some(FolderId(1)),
            remove: Vec::new(),
        };
        assert_eq!(labelling(6, 1), Some(restore.clone()));
        assert_eq!(labelling(7, 1), Some(restore));
        // Inside All Mail or another label, adding INBOX only adds the label.
        assert_eq!(labelling(5, 1), None);
        assert_eq!(labelling(6, 2), None);
        assert_eq!(labelling(7, 4), None);
        // Standard accounts have no labels.
        let standard = [folder(1, Some(FolderRole::Inbox), true)];
        assert_eq!(
            MovePlan::labelling(&standard, FolderId(1), FolderId(1)),
            None
        );
    }

    #[test]
    fn a_plan_changes_a_message_only_if_it_differs() {
        let folders = gmail();
        let ids = |ids: &[i64]| ids.iter().copied().map(FolderId).collect::<Vec<_>>();
        let all_mail = FolderId(5);
        // Archiving removes INBOX when present and leaves other messages unchanged.
        let archive = MovePlan::archive(&folders, all_mail).unwrap();
        assert!(archive.changes(all_mail, &ids(&[1, 2])));
        assert!(!archive.changes(all_mail, &ids(&[2])));
        // Adding an existing label or moving to the current location is a no-op.
        let work = MovePlan::of(&folders, all_mail, None, FolderId(2)).unwrap();
        assert!(!work.changes(all_mail, &ids(&[2])));
        assert!(work.changes(all_mail, &ids(&[1])));
        assert!(!moves_to(5).changes(all_mail, &[]));
        assert!(moves_to(6).changes(all_mail, &[]));
    }

    #[test]
    fn moves_on_a_standard_account_change_the_folder() {
        let folders = [
            folder(1, Some(FolderRole::Inbox), true),
            folder(2, None, true),
            folder(3, None, false),
        ];
        let plan =
            |from, to| MovePlan::of(&folders, FolderId(from), Some(FolderId(1)), FolderId(to));
        assert_eq!(plan(1, 2), Ok(moves_to(2)));
        assert!(plan(1, 1).unwrap().is_empty());
        assert_eq!(plan(1, 3), Err(Unmovable::HoldsNoMessages));
        assert!(!MovePlan::can_archive(&folders));
    }
}
