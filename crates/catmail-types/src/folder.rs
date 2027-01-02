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

/// Identity of a folder across accounts, used by the unified folders atop the sidebar.
///
/// Role folders merge by role regardless of their server names; other folders, and Gmail
/// user labels, merge by their path in the hierarchy whatever each server's delimiter is.
/// A label never merges with a folder of the same name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum UnifiedFolder {
    Role(FolderRole),
    Path {
        /// Role of the nearest role folder above, which `path` is relative to, so
        /// `Archive/2026` merges with `Archives/2026`. `None` at the top level, which
        /// includes subfolders of INBOX (some servers put every folder there) and of
        /// Drafts (whose row lists drafts, not the folder).
        under: Option<FolderRole>,
        /// Path segments, never empty.
        path: Vec<String>,
    },
    /// Gmail user label, by its path like [`Path`](Self::Path).
    Label(Vec<String>),
}

/// What a unified folder lists of one account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnifiedPart<'a> {
    /// All of a folder's messages.
    Folder(&'a Folder),
    /// Gmail's archived messages, which have no mailbox of their own: those in this All Mail
    /// that aren't in INBOX, Sent or Drafts too.
    Archived(&'a Folder),
    /// The account's messages with `\Flagged`, wherever they are except Trash and Junk.
    Flagged(AccountId),
}

impl<'a> UnifiedPart<'a> {
    /// Returns the folder whose messages this lists, or `None` if they are in any folder.
    pub fn folder(self) -> Option<&'a Folder> {
        match self {
            Self::Folder(folder) | Self::Archived(folder) => Some(folder),
            Self::Flagged(_) => None,
        }
    }
}

/// Unread counts of what an account's unified folders list besides whole folders, which carry
/// their own ([`Folder::unread_count`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatheredUnread {
    /// Those of [`UnifiedPart::Archived`].
    pub archived: u32,
    /// Those of [`UnifiedPart::Flagged`].
    pub flagged: u32,
}

impl UnifiedFolder {
    pub const INBOX: Self = Self::Role(FolderRole::Inbox);
    pub const ARCHIVE: Self = Self::Role(FolderRole::Archive);
    /// Lists messages by their flag: few servers have a folder for them.
    pub const FLAGGED: Self = Self::Role(FolderRole::Flagged);

    /// Returns whether this lists messages of any folder, rather than those of folders of its
    /// own.
    pub fn spans_folders(&self) -> bool {
        *self == Self::FLAGGED
    }

    /// Returns whether unified folders are listed with this many accounts: those of a single
    /// one would only repeat its own folders.
    pub fn listed_for(accounts: usize) -> bool {
        accounts > 1
    }

    /// Pairs what can be listed of one account with the unified folder it is in, folders in
    /// the order of `folders`, which must hold all of the account's folders.
    pub fn each(folders: &[Folder]) -> impl Iterator<Item = (Self, UnifiedPart<'_>)> {
        let roles = role_folders(folders);
        whole_folders(folders)
            .map(move |folder| (Self::of(folder, &roles), UnifiedPart::Folder(folder)))
            .chain(Self::gathered(folders))
    }

    /// Returns what this lists of one account (see [`each`](Self::each)).
    pub fn parts_in<'a>(&self, folders: &'a [Folder]) -> impl Iterator<Item = UnifiedPart<'a>> {
        let roles = role_folders(folders);
        let role = match self {
            Self::Role(role) => Some(*role),
            Self::Path { .. } | Self::Label(_) => None,
        };
        // Compares the role first: a role folder is looked up on every engine event, and the
        // other identities are costlier to build.
        whole_folders(folders)
            .filter(move |folder| folder.role == role)
            .map(move |folder| (Self::of(folder, &roles), UnifiedPart::Folder(folder)))
            .chain(Self::gathered(folders))
            .filter(move |(unified, _)| unified == self)
            .map(|(_, part)| part)
    }

    /// Returns the parts that aren't a whole folder, whose unread are counted apart
    /// ([`GatheredUnread`]).
    pub fn gathered(folders: &[Folder]) -> impl Iterator<Item = (Self, UnifiedPart<'_>)> {
        let all_mail = special_folder(folders, FolderRole::All);
        let archived = all_mail.filter(|_| is_gmail(folders));
        let account = folders.first().map(|f| f.account_id);
        (archived.map(|folder| (Self::ARCHIVE, UnifiedPart::Archived(folder))))
            .into_iter()
            .chain(account.map(|account| (Self::FLAGGED, UnifiedPart::Flagged(account))))
    }

    /// Returns the identity of `folder` in an account with these `roles` folders.
    fn of(folder: &Folder, roles: &[&Folder]) -> Self {
        if let Some(role) = folder.role {
            return Self::Role(role);
        }
        let owned = |segments: Vec<&str>| segments.into_iter().map(str::to_owned).collect();
        if folder.is_user_label() {
            return Self::Label(owned(folder.segments()));
        }
        let above = roles
            .iter()
            .filter(|role| role.is_above(folder))
            .max_by_key(|role| role.name.len());
        let below = above
            .and_then(|role| Some(&folder.name[role.name.len() + role.delimiter?.len_utf8()..]));
        Self::Path {
            under: above
                .and_then(|f| f.role)
                .filter(|role| !matches!(role, FolderRole::Inbox | FolderRole::Drafts)),
            path: owned(split_path(below.unwrap_or(&folder.name), folder.delimiter)),
        }
    }

    /// Returns the level this one is nested in, which accounts might not list, or `None` at
    /// the top.
    pub fn parent(&self) -> Option<Self> {
        let above = |path: &[String]| match path {
            [above @ .., _] if !above.is_empty() => Some(above.to_vec()),
            _ => None,
        };
        match self {
            Self::Role(_) => None,
            Self::Path { under, path } => match above(path) {
                Some(path) => Some(Self::Path {
                    under: *under,
                    path,
                }),
                None => under.map(Self::Role),
            },
            Self::Label(path) => above(path).map(Self::Label),
        }
    }

    /// Returns a string that identifies this folder. Segments are joined by a control
    /// character, which folder names cannot contain.
    pub fn key(&self) -> String {
        let join = |path: &[String]| path.join("\u{1f}");
        match self {
            Self::Role(role) => format!("role-{}", role.as_str()),
            Self::Path { under: None, path } => format!("path-{}", join(path)),
            Self::Path {
                under: Some(role),
                path,
            } => format!("under-{}-{}", role.as_str(), join(path)),
            Self::Label(path) => format!("label-{}", join(path)),
        }
    }
}

/// Splits a mailbox path into its hierarchy levels: one if the server has no `delimiter`.
fn split_path(path: &str, delimiter: Option<char>) -> Vec<&str> {
    match delimiter {
        Some(delimiter) => path.split(delimiter).collect(),
        None => vec![path],
    }
}

/// Returns the folders whose messages can be listed.
fn listable(folders: &[Folder]) -> impl Iterator<Item = &Folder> {
    folders.iter().filter(|f| f.listed && f.selectable)
}

/// Returns the folders that unified folders list whole. Leaves out those some servers have for
/// `\Flagged`: their messages are among the account's flagged ones ([`UnifiedPart::Flagged`]).
fn whole_folders(folders: &[Folder]) -> impl Iterator<Item = &Folder> {
    listable(folders)
        .filter(|f| f.role != Some(FolderRole::Flagged) && !f.role.is_some_and(stays_in_account))
}

/// Returns whether folders with `role` are left out of the unified folders: All Mail and
/// Important, which few servers but Gmail have, and which only list again what the other
/// unified folders do.
fn stays_in_account(role: FolderRole) -> bool {
    matches!(role, FolderRole::All | FolderRole::Important)
}

fn role_folders(folders: &[Folder]) -> Vec<&Folder> {
    (listable(folders).filter(|f| f.role.is_some_and(|role| !stays_in_account(role)))).collect()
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

    /// Returns the segments of the path, never empty.
    pub fn segments(&self) -> Vec<&str> {
        split_path(&self.name, self.delimiter)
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
/// multiple selectable folders share a role, picks the one with the lowest ID, a Gmail label
/// hidden from IMAP ([`Folder::listed`]) only if there is no other: messages still have it.
pub fn special_folder(folders: &[Folder], role: FolderRole) -> Option<&Folder> {
    folders
        .iter()
        .filter(|f| f.selectable && f.role == Some(role))
        .min_by_key(|f| (!f.listed, f.id))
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

/// Where the server deletes a message for good, by the location `at` it has there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeletePath {
    /// Where it is: `\Deleted` and an expunge.
    InPlace,
    /// In this Trash, after a move to it: Gmail takes no `\Deleted` in All Mail, and
    /// answers `OK` all the same (see `docs/architecture/labels.md`).
    ThroughTrash(FolderId),
    /// Nowhere: it is in Gmail's All Mail, and the account lists no Trash.
    NoTrash,
}

impl DeletePath {
    pub fn of(folders: &[Folder], at: FolderId) -> Self {
        if !is_gmail(folders) || all_mail(folders) != Some(at) {
            return Self::InPlace;
        }
        let trash = special_folder(folders, FolderRole::Trash)
            .filter(|f| f.kind == FolderKind::Location && f.listed);
        trash.map_or(Self::NoTrash, |f| Self::ThroughTrash(f.id))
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

fn inbox_label(folders: &[Folder]) -> Option<FolderId> {
    special_folder(folders, FolderRole::Inbox)
        .filter(|f| f.kind == FolderKind::Label)
        .map(|f| f.id)
}

/// Returns Gmail's All Mail location folder, which holds all messages not in Trash or
/// Spam.
fn all_mail(folders: &[Folder]) -> Option<FolderId> {
    special_folder(folders, FolderRole::All)
        .filter(|f| f.kind == FolderKind::Location)
        .map(|f| f.id)
}

/// Returns `true` if `folders` represents a Gmail account (both INBOX label and All Mail
/// location exist).
pub fn is_gmail(folders: &[Folder]) -> bool {
    inbox_label(folders).is_some() && all_mail(folders).is_some()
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

        // A Gmail label hidden from IMAP is picked only without a listed one.
        let hidden = Folder {
            listed: false,
            ..folder(1, Some(FolderRole::Sent), true)
        };
        let shown = folder(2, Some(FolderRole::Sent), true);
        let sent = |folders: &[Folder]| special_folder(folders, FolderRole::Sent).map(|f| f.id);
        assert_eq!(sent(&[hidden.clone(), shown]), Some(FolderId(2)));
        assert_eq!(sent(&[hidden]), Some(FolderId(1)));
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
    fn gmail_deletes_for_good_in_trash_and_spam_only() {
        let mut folders = gmail();
        let path = |folders: &[Folder], at| DeletePath::of(folders, FolderId(at));
        assert_eq!(path(&folders, 5), DeletePath::ThroughTrash(FolderId(6)));
        assert_eq!(path(&folders, 6), DeletePath::InPlace);
        assert_eq!(path(&folders, 7), DeletePath::InPlace);
        // Trash hidden from IMAP in Gmail's settings: a move to it would be refused.
        folders[5].listed = false;
        assert_eq!(path(&folders, 5), DeletePath::NoTrash);
        // Another server's folder of everything is one like any other.
        let standard = [
            folder(1, Some(FolderRole::Inbox), true),
            folder(5, Some(FolderRole::All), true),
            folder(6, Some(FolderRole::Trash), true),
        ];
        assert_eq!(path(&standard, 5), DeletePath::InPlace);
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

    #[test]
    fn archived_and_flagged_messages_are_gathered_without_a_folder_for_them() {
        let account = AccountId(1);
        let parts = |unified: UnifiedFolder, folders: &[Folder]| -> Vec<String> {
            let part = |part: UnifiedPart<'_>| match part {
                UnifiedPart::Folder(f) => f.id.to_string(),
                UnifiedPart::Archived(f) => format!("archived in {}", f.id),
                UnifiedPart::Flagged(of) => format!("flagged in {}", of == account),
            };
            unified.parts_in(folders).map(part).collect()
        };
        let gmail = gmail();
        assert_eq!(parts(UnifiedFolder::ARCHIVE, &gmail), ["archived in 5"]);
        assert_eq!(parts(UnifiedFolder::FLAGGED, &gmail), ["flagged in true"]);
        // All Mail lists what the other unified folders do, and only Gmail has it.
        assert!(parts(UnifiedFolder::Role(FolderRole::All), &gmail).is_empty());
        let important = UnifiedFolder::Role(FolderRole::Important);
        assert!(parts(important.clone(), &gmail).is_empty());
        assert!(UnifiedFolder::each(&gmail).all(|(unified, _)| unified != important));
        // A folder for `\Flagged` would list the same messages again.
        let standard = [
            named(1, "INBOX", Some(FolderRole::Inbox)),
            named(2, "Archive", Some(FolderRole::Archive)),
            named(3, "Virtual/All", Some(FolderRole::All)),
            named(4, "Virtual/Flagged", Some(FolderRole::Flagged)),
        ];
        assert_eq!(parts(UnifiedFolder::ARCHIVE, &standard), ["2"]);
        assert_eq!(
            parts(UnifiedFolder::FLAGGED, &standard),
            ["flagged in true"]
        );
        // Before the first sync there is nothing to list.
        assert!(parts(UnifiedFolder::FLAGGED, &[]).is_empty());
        let each: Vec<_> = UnifiedFolder::each(&standard).map(|(u, _)| u).collect();
        assert_eq!(
            each,
            [
                UnifiedFolder::INBOX,
                UnifiedFolder::ARCHIVE,
                UnifiedFolder::FLAGGED
            ]
        );
    }

    #[test]
    fn unified_folders_merge_by_role_or_path_below_the_nearest_role() {
        let dotted = |id, name, role| Folder {
            delimiter: Some('.'),
            ..named(id, name, role)
        };
        let folders = [
            named(1, "INBOX", Some(FolderRole::Inbox)),
            named(2, "Projects/2026", None),
            named(3, "Archive", Some(FolderRole::Archive)),
            named(4, "Archive/2026/May", None),
            named(5, "Archived/2026", None),
            named(6, "Drafts", Some(FolderRole::Drafts)),
            named(7, "Drafts/Old", None),
            Folder {
                delimiter: None,
                ..named(8, "Flat/2026", None)
            },
            Folder {
                listed: false,
                ..named(9, "Hidden", None)
            },
            Folder {
                selectable: false,
                ..named(10, "Projects", None)
            },
            Folder {
                kind: FolderKind::Label,
                ..named(11, "Projects/2026", None)
            },
        ];
        // Every folder is under INBOX, as on Courier and Cyrus.
        let prefixed = [
            dotted(21, "INBOX", Some(FolderRole::Inbox)),
            dotted(22, "INBOX.Projects.2026", None),
            dotted(23, "INBOX.Archives", Some(FolderRole::Archive)),
            dotted(24, "INBOX.Archives.2026.May", None),
        ];
        let keys = |folders: &[Folder]| -> Vec<(i64, String)> {
            UnifiedFolder::each(folders)
                .filter_map(|(unified, part)| match part {
                    UnifiedPart::Folder(f) => Some((f.id.0, unified.key().replace('\u{1f}', "|"))),
                    UnifiedPart::Archived(_) | UnifiedPart::Flagged(_) => None,
                })
                .collect()
        };
        let expected = |keys: &[(i64, &str)]| -> Vec<(i64, String)> {
            keys.iter().map(|&(id, key)| (id, key.into())).collect()
        };
        assert_eq!(
            keys(&folders),
            expected(&[
                (1, "role-inbox"),
                (2, "path-Projects|2026"),
                (3, "role-archive"),
                (4, "under-archive-2026|May"),
                (5, "path-Archived|2026"),
                (6, "role-drafts"),
                (7, "path-Old"),
                (8, "path-Flat/2026"),
                (11, "label-Projects|2026"),
            ])
        );
        assert_eq!(
            keys(&prefixed),
            expected(&[
                (21, "role-inbox"),
                (22, "path-Projects|2026"),
                (23, "role-archive"),
                (24, "under-archive-2026|May"),
            ])
        );
        let may = UnifiedFolder::Path {
            under: Some(FolderRole::Archive),
            path: vec!["2026".into(), "May".into()],
        };
        let year = may.parent().unwrap();
        assert_eq!(year.key(), "under-archive-2026");
        assert_eq!(
            year.parent(),
            Some(UnifiedFolder::Role(FolderRole::Archive))
        );
        assert_eq!(UnifiedFolder::Label(vec!["Work".into()]).parent(), None);
        let inbox: Vec<_> = UnifiedFolder::INBOX.parts_in(&prefixed).collect();
        assert_eq!(inbox, [UnifiedPart::Folder(&prefixed[0])]);
        let parts: Vec<_> = may.parts_in(&folders).collect();
        assert_eq!(parts, [UnifiedPart::Folder(&folders[3])]);
    }
}
