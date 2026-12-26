//! Hierarchical folder tree for the sidebar, built from the engine's flat folder list.

use catmail_core::{
    DeleteOutcome, Folder, FolderId, FolderRole, GatheredUnread, MessageSummary, MovePlan, Rule,
    RuleActions, RuleProblem, RuleSpec, UnifiedFolder, UnifiedPart, can_change_folder,
    can_create_in, is_gmail, rule_folders, special_folder,
};

use crate::i18n::{self, Text};

/// Icon type displayed for a sidebar row and mapped to the frontend's icon set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FolderIcon {
    Role(FolderRole),
    Label,
    Folder,
    Inboxes,
    Outbox,
}

/// Returns the display order for role folders at the top of an account section.
/// Drafts returns `None` because its row ([`Place::Drafts`](super::Place::Drafts)) lists
/// local drafts too and isn't built from the server's folder.
pub(crate) fn role_order(role: FolderRole) -> Option<u8> {
    Some(match role {
        FolderRole::Inbox => 0,
        FolderRole::Sent => 1,
        FolderRole::Archive => 2,
        FolderRole::All => 3,
        FolderRole::Important => 4,
        FolderRole::Flagged => 5,
        FolderRole::Junk => 6,
        FolderRole::Trash => 7,
        FolderRole::Drafts => return None,
    })
}

/// Returns the icon for a folder, label, or unlisted placeholder hierarchy node (`None`).
pub fn icon(folder: Option<&Folder>) -> FolderIcon {
    match folder {
        Some(folder) if folder.is_user_label() => FolderIcon::Label,
        Some(Folder {
            role: Some(role), ..
        }) => FolderIcon::Role(*role),
        _ => FolderIcon::Folder,
    }
}

/// Account folders organized for display in the sidebar.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountFolders {
    /// Flat folder list from the engine, used when evaluating special-folder rules.
    folders: Vec<Folder>,
    /// Unread counts of what unified folders list besides whole folders.
    gathered_unread: GatheredUnread,
    /// Special-role folders in `role_order`, with their subfolders.
    /// On Gmail, this includes system labels such as INBOX, Sent, and Important.
    pub roles: Vec<FolderNode>,
    /// Remaining non-role folders, nested by server hierarchy.
    pub others: Vec<FolderNode>,
    /// Gmail user labels, nested by server hierarchy (excludes labels hidden from IMAP).
    pub labels: Vec<FolderNode>,
    /// First folder for each role, displayed by its localized role name rather than its
    /// raw server name.
    named_for_role: Vec<FolderId>,
}

impl AccountFolders {
    pub fn new(folders: Vec<Folder>, gathered_unread: GatheredUnread) -> Self {
        let (labels, rest): (Vec<_>, Vec<_>) = folders
            .iter()
            .filter(|f| f.listed)
            .cloned()
            .partition(Folder::is_user_label);
        let labels = folder_tree(&labels);
        let mut others = folder_tree(&rest);
        let mut roles = Vec::new();
        take_roles(&mut others, &mut roles);
        roles.sort_by_key(|node| node.role().and_then(role_order));
        // Drafts has a row of its own, not built from the server's folder, but any subfolders
        // under it are kept as regular folders.
        let mut kept = Vec::new();
        for node in roles {
            if node.role() == Some(FolderRole::Drafts) {
                others.extend(node.children);
            } else {
                kept.push(node);
            }
        }
        let mut labelled = Vec::new();
        let mut named_for_role = Vec::new();
        for node in &mut kept {
            if let Some(folder) = &node.folder
                && let Some(role) = folder.role
                && !labelled.contains(&role)
            {
                labelled.push(role);
                named_for_role.push(folder.id);
            }
        }
        Self {
            folders,
            gathered_unread,
            roles: kept,
            others,
            labels,
            named_for_role,
        }
    }

    /// Iterates over every node in depth-first sidebar order.
    pub fn nodes(&self) -> impl Iterator<Item = &FolderNode> {
        fn walk<'a>(nodes: &'a [FolderNode], out: &mut Vec<&'a FolderNode>) {
            for node in nodes {
                out.push(node);
                walk(&node.children, out);
            }
        }
        let mut out = Vec::new();
        walk(&self.roles, &mut out);
        walk(&self.others, &mut out);
        walk(&self.labels, &mut out);
        out.into_iter()
    }

    /// Returns the sidebar label for `node`: localized role name for primary role folders,
    /// or the node's leaf name otherwise.
    pub fn node_label(&self, node: &FolderNode) -> Text {
        if let Some(folder) = &node.folder
            && let Some(role) = folder.role
            && self.named_for_role.contains(&folder.id)
        {
            return i18n::folder_role(role);
        }
        (&node.label).into()
    }

    /// Returns every selectable folder in sidebar order with a flat-list display path.
    ///
    /// Primary role folders use their localized role name; all other folders use their
    /// full server path (for example, `Clients / Invoices`) to disambiguate duplicates
    /// and elevated Drafts subfolders.
    pub fn paths(&self) -> Vec<(&Folder, Text)> {
        self.nodes()
            .filter_map(FolderNode::selectable)
            .map(|folder| {
                let path = match folder.role {
                    Some(role) if self.named_for_role.contains(&folder.id) => {
                        i18n::folder_role(role)
                    }
                    _ => server_path(folder).into(),
                };
                (folder, path)
            })
            .collect()
    }

    /// Returns visible user labels with their [`paths`](Self::paths)-style names in
    /// sidebar order. Excludes system labels because those indicate storage locations.
    pub fn user_labels(&self) -> Vec<(FolderId, String)> {
        self.nodes()
            .filter_map(FolderNode::selectable)
            .filter(|folder| folder.is_user_label())
            .map(|folder| (folder.id, server_path(folder)))
            .collect()
    }

    /// Returns the primary folder assigned to `role`, if the account has one.
    pub fn with_role(&self, role: FolderRole) -> Option<&Folder> {
        special_folder(&self.folders, role)
    }

    pub fn delete_outcome(&self, folder: FolderId) -> DeleteOutcome {
        DeleteOutcome::of(&self.folders, folder)
    }

    /// Returns whether archiving `message` changes its location or labels.
    /// On Gmail, messages outside INBOX cannot be archived.
    pub fn can_archive(&self, message: &MessageSummary) -> bool {
        MovePlan::archive(&self.folders, message.folder_id)
            .is_some_and(|plan| plan.changes(message.folder_id, &message.labels))
    }

    /// Returns whether moving a message from `folder` (viewed in `shown_in`) to `to`
    /// performs a non-empty change.
    pub fn can_move(&self, folder: FolderId, shown_in: Option<FolderId>, to: FolderId) -> bool {
        MovePlan::of(&self.folders, folder, shown_in, to).is_ok_and(|plan| !plan.is_empty())
    }

    /// Validates `spec` against this account's folders ([`RuleSpec::check`]).
    pub(crate) fn check_rule(&self, spec: &RuleSpec) -> Result<(), RuleProblem> {
        spec.check(&self.folders)
    }

    /// Returns whether `rule` can run against the account's current folders ([`Rule::doable`]).
    pub(crate) fn can_run(&self, rule: &Rule) -> bool {
        rule.doable(&self.folders).is_ok()
    }

    /// Filters `actions` to those supported by this account's folders ([`RuleActions::usable`]).
    pub(crate) fn rule_actions(&self, actions: &RuleActions) -> RuleActions {
        actions.usable(&self.folders)
    }

    /// Returns whether the engine treats this account's folders as Gmail labels ([`is_gmail`]).
    pub(crate) fn are_labels(&self) -> bool {
        is_gmail(&self.folders)
    }

    /// Returns valid rule target folders or Gmail labels ([`rule_folders`]) named as in
    /// [`paths`](Self::paths) in sidebar order.
    pub(crate) fn rule_targets(&self) -> Vec<(FolderId, Text)> {
        let allowed: Vec<FolderId> = rule_folders(&self.folders).map(|f| f.id).collect();
        self.paths()
            .into_iter()
            .filter(|(folder, _)| allowed.contains(&folder.id))
            .map(|(folder, name)| (folder.id, name))
            .collect()
    }

    /// Returns any folder by ID, including non-selectable hierarchy nodes.
    pub fn get(&self, id: FolderId) -> Option<&Folder> {
        self.folders.iter().find(|f| f.id == id)
    }

    /// Returns whether the user can rename or delete `id` ([`can_change_folder`]).
    pub fn can_change(&self, id: FolderId) -> bool {
        can_change_folder(&self.folders, id)
    }

    pub fn can_create_in(&self, id: FolderId) -> bool {
        can_create_in(&self.folders, id)
    }

    pub fn has_subfolders(&self, id: FolderId) -> bool {
        self.get(id)
            .is_some_and(|folder| self.folders.iter().any(|f| folder.is_above(f)))
    }

    /// Finds the node for a selectable folder by ID.
    pub fn find(&self, id: FolderId) -> Option<&FolderNode> {
        self.nodes()
            .find(|node| node.selectable().is_some_and(|f| f.id == id))
    }

    /// Returns the unread count of what `unified` lists of the account, or `None` if nothing
    /// of it is in `unified`.
    pub fn unified_unread(&self, unified: &UnifiedFolder) -> Option<u32> {
        let parts = unified.parts_in(&self.folders);
        parts
            .map(|part| self.part_unread(part))
            .reduce(|a, b| a + b)
    }

    /// Returns the account's folders with messages in `unified`. None for the flagged messages,
    /// which may be in any folder.
    pub fn unified_folders(&self, unified: &UnifiedFolder) -> impl Iterator<Item = &Folder> {
        unified
            .parts_in(&self.folders)
            .filter_map(UnifiedPart::folder)
    }

    /// Pairs the unified folders the account has something in ([`UnifiedFolder::each`]) with
    /// the sidebar unread count of each part, which includes Sent, Junk, and Trash unread mail.
    pub(crate) fn unified(&self) -> impl Iterator<Item = (UnifiedFolder, u32)> {
        UnifiedFolder::each(&self.folders).map(|(unified, part)| (unified, self.part_count(part)))
    }

    fn part_unread(&self, part: UnifiedPart<'_>) -> u32 {
        match part {
            UnifiedPart::Folder(folder) => unread([folder]),
            UnifiedPart::Archived(_) => self.gathered_unread.archived,
            UnifiedPart::Flagged(_) => self.gathered_unread.flagged,
        }
    }

    fn part_count(&self, part: UnifiedPart<'_>) -> u32 {
        match part {
            UnifiedPart::Folder(folder) => folder.unread_count,
            UnifiedPart::Archived(_) => self.gathered_unread.archived,
            UnifiedPart::Flagged(_) => self.gathered_unread.flagged,
        }
    }
}

/// Extracts selectable role folders at any depth (post-order) from `nodes` into `roles`.
/// Removes non-selectable parents that become empty (such as `[Gmail]`).
fn take_roles(nodes: &mut Vec<FolderNode>, roles: &mut Vec<FolderNode>) {
    let mut ix = 0;
    while ix < nodes.len() {
        take_roles(&mut nodes[ix].children, roles);
        let node = &nodes[ix];
        if node.selectable().is_some() && node.role().is_some() {
            roles.push(nodes.remove(ix));
        } else if node.selectable().is_none() && node.children.is_empty() {
            nodes.remove(ix);
        } else {
            ix += 1;
        }
    }
}

/// One level in the folder hierarchy tree.
///
/// `folder` is `None` for intermediate path segments that the server omitted; those nodes
/// are displayed for structure but cannot hold messages (like `\Noselect`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderNode {
    pub label: String,
    pub folder: Option<Folder>,
    pub children: Vec<FolderNode>,
}

impl FolderNode {
    /// Returns the underlying folder if it can hold messages.
    pub fn selectable(&self) -> Option<&Folder> {
        self.folder.as_ref().filter(|f| f.selectable)
    }

    pub fn role(&self) -> Option<FolderRole> {
        self.folder.as_ref().and_then(|f| f.role)
    }

    /// Returns the unread count to display for this node ([`FolderRole::counts_unread`]).
    pub fn unread(&self) -> u32 {
        unread(self.selectable())
    }
}

/// Sums displayable unread counts across `folders` ([`FolderRole::counts_unread`]).
pub fn unread<'a>(folders: impl IntoIterator<Item = &'a Folder>) -> u32 {
    folders
        .into_iter()
        .filter(|f| f.role.is_none_or(FolderRole::counts_unread))
        .map(|f| f.unread_count)
        .sum()
}

/// Builds a folder tree by splitting names on each folder's hierarchy delimiter while
/// preserving sibling order from the engine.
fn folder_tree(folders: &[Folder]) -> Vec<FolderNode> {
    let mut roots = Vec::new();
    for folder in folders {
        let segments = folder.segments();
        let (leaf, parents) = segments.split_last().expect("split yields one segment");
        let mut level = &mut roots;
        for parent in parents {
            let ix = match level.iter().position(|n: &FolderNode| n.label == *parent) {
                Some(ix) => ix,
                None => {
                    level.push(FolderNode {
                        label: (*parent).to_owned(),
                        folder: None,
                        children: Vec::new(),
                    });
                    level.len() - 1
                }
            };
            level = &mut level[ix].children;
        }
        // Replace an earlier placeholder parent node when the real folder arrives later.
        match level
            .iter_mut()
            .find(|n| n.label == *leaf && n.folder.is_none())
        {
            Some(node) => node.folder = Some(folder.clone()),
            None => level.push(FolderNode {
                label: (*leaf).to_owned(),
                folder: Some(folder.clone()),
                children: Vec::new(),
            }),
        }
    }
    roots
}

/// Formats a folder's server path with ` / ` between hierarchy segments (`Clients / Invoices`).
fn server_path(folder: &Folder) -> String {
    folder.segments().join(" / ")
}

#[cfg(test)]
mod tests {
    use catmail_core::{FolderId, FolderKind};

    use super::*;
    use crate::fixtures;

    /// Account 1 folder where only INBOX has a role.
    fn folder(id: i64, name: &str, delimiter: Option<char>) -> Folder {
        Folder {
            delimiter,
            role: (name == "INBOX").then_some(FolderRole::Inbox),
            ..fixtures::folder(id, 1, name)
        }
    }

    fn with_role(id: i64, name: &str, role: FolderRole) -> Folder {
        Folder {
            delimiter: Some('.'),
            role: Some(role),
            ..fixtures::folder(id, 1, name)
        }
    }

    /// Formats `nodes` with their resolved sidebar labels ([`AccountFolders::node_label`]).
    fn shown(account: &AccountFolders, nodes: &[FolderNode]) -> Vec<(String, Option<i64>)> {
        nodes
            .iter()
            .map(|n| {
                let label = account.node_label(n).sketch();
                (label, n.folder.as_ref().map(|f| f.id.0))
            })
            .collect()
    }

    fn shape(nodes: &[FolderNode]) -> Vec<(String, Option<i64>, usize)> {
        nodes
            .iter()
            .map(|n| {
                (
                    n.label.clone(),
                    n.folder.as_ref().map(|f| f.id.0),
                    n.children.len(),
                )
            })
            .collect()
    }

    #[test]
    fn nests_by_delimiter_in_engine_order() {
        let tree = folder_tree(&[
            folder(1, "INBOX", Some('/')),
            folder(2, "INBOX/项目", Some('/')),
            folder(3, "Archive", Some('/')),
            folder(4, "Archive/2026", Some('/')),
            folder(5, "已发送", Some('/')),
        ]);
        assert_eq!(
            shape(&tree),
            [
                ("INBOX".into(), Some(1), 1),
                ("Archive".into(), Some(3), 1),
                ("已发送".into(), Some(5), 0),
            ]
        );
        assert_eq!(shape(&tree[0].children), [("项目".into(), Some(2), 0)]);
        assert_eq!(shape(&tree[1].children), [("2026".into(), Some(4), 0)]);
    }

    #[test]
    fn unlisted_parents_become_placeholders() {
        let tree = folder_tree(&[
            folder(1, "Work.2026.Q3", Some('.')),
            folder(2, "Work", Some('.')),
        ]);
        assert_eq!(shape(&tree), [("Work".into(), Some(2), 1)]);
        assert_eq!(shape(&tree[0].children), [("2026".into(), None, 1)]);
        assert!(tree[0].children[0].selectable().is_none());
        assert_eq!(
            shape(&tree[0].children[0].children),
            [("Q3".into(), Some(1), 0)]
        );
    }

    #[test]
    fn without_a_delimiter_the_name_is_one_level() {
        let tree = folder_tree(&[folder(1, "a/b", None)]);
        assert_eq!(shape(&tree), [("a/b".into(), Some(1), 0)]);
    }

    #[test]
    fn role_folders_come_first_wherever_they_are() {
        let account = AccountFolders::new(
            vec![
                with_role(1, "INBOX", FolderRole::Inbox),
                with_role(2, "INBOX.Trash", FolderRole::Trash),
                folder(3, "INBOX.Projects", Some('.')),
                with_role(4, "INBOX.已发送", FolderRole::Sent),
                with_role(5, "INBOX.Drafts", FolderRole::Drafts),
                folder(6, "INBOX.Drafts.Templates", Some('.')),
                folder(7, "Lists.rust", Some('.')),
                with_role(8, "Lists.Junk", FolderRole::Junk),
            ],
            GatheredUnread::default(),
        );
        assert_eq!(
            shape(&account.roles),
            [
                ("INBOX".into(), Some(1), 1),
                ("已发送".into(), Some(4), 0),
                ("Junk".into(), Some(8), 0),
                ("Trash".into(), Some(2), 0),
            ]
        );
        // Role folders display their localized role name regardless of the server name.
        assert_eq!(
            shown(&account, &account.roles),
            [
                ("[folder.role.inbox]".into(), Some(1)),
                ("[folder.role.sent]".into(), Some(4)),
                ("[folder.role.junk]".into(), Some(8)),
                ("[folder.role.trash]".into(), Some(2)),
            ]
        );
        assert_eq!(
            shape(&account.roles[0].children),
            [("Projects".into(), Some(3), 0)]
        );
        // Server Drafts is omitted in favor of local drafts, but its subfolder remains.
        assert_eq!(
            shape(&account.others),
            [("Lists".into(), None, 1), ("Templates".into(), Some(6), 0)]
        );
        assert_eq!(account.with_role(FolderRole::Sent).unwrap().id, FolderId(4));
        assert!(account.with_role(FolderRole::Archive).is_none());
        // Excludes the Drafts folder node (replaced by local drafts), leaving 8 nodes.
        assert_eq!(account.nodes().count(), 8);
    }

    /// Builds a Gmail folder (All Mail, Trash, and Spam are locations; others are labels).
    fn gmail(id: i64, name: &str, role: Option<FolderRole>) -> Folder {
        fixtures::on_gmail(Folder {
            role,
            ..folder(id, name, Some('/'))
        })
    }

    #[test]
    fn gmail_labels_are_listed_apart_from_the_folders() {
        let mut gmail_node = gmail(2, "[Gmail]", None);
        (gmail_node.kind, gmail_node.selectable) = (FolderKind::Location, false);
        let mut hidden = gmail(10, "Hidden", None);
        hidden.listed = false;
        let account = AccountFolders::new(
            vec![
                gmail(1, "INBOX", Some(FolderRole::Inbox)),
                gmail_node,
                gmail(3, "[Gmail]/All Mail", Some(FolderRole::All)),
                gmail(4, "[Gmail]/Drafts", Some(FolderRole::Drafts)),
                gmail(5, "[Gmail]/Important", Some(FolderRole::Important)),
                gmail(6, "[Gmail]/Starred", Some(FolderRole::Flagged)),
                gmail(7, "[Gmail]/Trash", Some(FolderRole::Trash)),
                gmail(8, "Work", None),
                gmail(9, "Work/Clients", None),
                hidden,
            ],
            GatheredUnread::default(),
        );
        // System labels and locations are ordered and named by role.
        assert_eq!(
            shown(&account, &account.roles),
            [
                ("[folder.role.inbox]".into(), Some(1)),
                ("[folder.role.all]".into(), Some(3)),
                ("[folder.role.important]".into(), Some(5)),
                ("[folder.role.flagged]".into(), Some(6)),
                ("[folder.role.trash]".into(), Some(7)),
            ]
        );
        assert!(account.others.is_empty(), "{:?}", shape(&account.others));
        // User labels preserve nesting and omit labels hidden from IMAP.
        assert_eq!(shape(&account.labels), [("Work".into(), Some(8), 1)]);
        assert_eq!(
            shape(&account.labels[0].children),
            [("Clients".into(), Some(9), 0)]
        );
        assert!(account.find(FolderId(10)).is_none());
        assert_eq!(
            account.user_labels(),
            [
                (FolderId(8), "Work".into()),
                (FolderId(9), "Work / Clients".into())
            ]
        );
        // Move targets list role folders first, followed by user labels.
        let paths: Vec<_> = account.paths().into_iter().map(|(f, _)| f.id.0).collect();
        assert_eq!(paths, [1, 3, 5, 6, 7, 8, 9]);
    }

    #[test]
    fn noselect_folders_are_not_selectable() {
        let mut parent = folder(1, "Lists", Some('/'));
        parent.selectable = false;
        let tree = folder_tree(&[parent, folder(2, "Lists/rust", Some('/'))]);
        assert!(tree[0].selectable().is_none());
        assert!(tree[0].children[0].selectable().is_some());
    }

    #[test]
    fn paths_tell_folders_of_the_same_name_apart() {
        let mut lists = folder(4, "Lists", Some('.'));
        lists.selectable = false;
        let account = AccountFolders::new(
            vec![
                with_role(1, "INBOX", FolderRole::Inbox),
                folder(2, "Clients.Invoices", Some('.')),
                folder(3, "Personal.Invoices", Some('.')),
                lists,
                folder(5, "Lists.rust", Some('.')),
                with_role(6, "Drafts", FolderRole::Drafts),
                folder(7, "Drafts.Templates", Some('.')),
                folder(8, "Templates", Some('.')),
                with_role(9, "INBOX.Trash", FolderRole::Trash),
                with_role(10, "Old.Trash", FolderRole::Trash),
            ],
            GatheredUnread::default(),
        );
        let paths: Vec<_> = account
            .paths()
            .into_iter()
            .map(|(folder, path)| (folder.id.0, path))
            .collect();
        // `\Noselect` and Drafts nodes are omitted as targets, but remain in child paths.
        // Only the primary folder for a role uses its localized role name.
        assert_eq!(
            paths,
            [
                (1, i18n::folder_role(FolderRole::Inbox)),
                (9, i18n::folder_role(FolderRole::Trash)),
                (10, "Old / Trash".into()),
                (2, "Clients / Invoices".into()),
                (3, "Personal / Invoices".into()),
                (5, "Lists / rust".into()),
                (8, "Templates".into()),
                (7, "Drafts / Templates".into()),
            ]
        );
    }
}
