//! The sidebar's folder hierarchy, built from the flat list the engine stores.

use catmail_core::{
    DeleteOutcome, Folder, FolderId, FolderRole, MessageSummary, MovePlan, Rule, RuleActions,
    RuleProblem, RuleSpec, can_change_folder, can_create_in, is_gmail, rule_folders,
    special_folder,
};

use crate::i18n::{self, Text};

/// What a sidebar row draws, which the frontend maps to its icon set: a folder's role, a
/// label, any other folder, and the places that aren't folders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FolderIcon {
    Role(FolderRole),
    Label,
    Folder,
    Inboxes,
    Outbox,
}

/// A role's place among the folders with a role, which come first under an account in
/// this order whatever their names and nesting (the role names them). Drafts
/// has none: the sidebar's Drafts lists the drafts kept here, of which the server's Drafts
/// folder holds copies.
fn role_order(role: FolderRole) -> Option<u8> {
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

/// The icon of a folder, a label or a hierarchy level the server didn't list (`None`).
pub fn icon(folder: Option<&Folder>) -> FolderIcon {
    match folder {
        Some(folder) if folder.is_user_label() => FolderIcon::Label,
        Some(Folder {
            role: Some(role), ..
        }) => FolderIcon::Role(*role),
        _ => FolderIcon::Folder,
    }
}

/// An account's folders as the sidebar shows them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountFolders {
    /// The account's folders as the engine lists them, which its rules about special
    /// folders apply to.
    folders: Vec<Folder>,
    /// Folders with a role, in `role_order`, each with its own subfolders. On
    /// Gmail the system labels (INBOX, Sent, Important) are among them.
    pub roles: Vec<FolderNode>,
    /// The rest of the folders, as nested on the server.
    pub others: Vec<FolderNode>,
    /// Gmail's user labels, as nested on the server. Those hidden from IMAP in Gmail's
    /// settings aren't shown, here or anywhere.
    pub labels: Vec<FolderNode>,
    /// The folders named for their role rather than as on the server: the first of each.
    named_for_role: Vec<FolderId>,
}

impl AccountFolders {
    pub fn new(folders: Vec<Folder>) -> Self {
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
        // The Drafts folder itself is replaced by the drafts kept here; its subfolders
        // (rare) are ordinary folders.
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
            roles: kept,
            others,
            labels,
            named_for_role,
        }
    }

    /// Every node, depth first.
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

    /// The sidebar label of `node`: the role's name for the folder named for its role, else
    /// the folder's own leaf name.
    pub fn node_label(&self, node: &FolderNode) -> Text {
        if let Some(folder) = &node.folder
            && let Some(role) = folder.role
            && self.named_for_role.contains(&folder.id)
        {
            return i18n::folder_role(role);
        }
        (&node.label).into()
    }

    /// Every selectable folder in sidebar order, named for a flat list where the tree's
    /// labels won't do (two may be alike, and subfolders of Drafts sit at the top): the
    /// folder the sidebar names for a role by that name, the rest by their path on the
    /// server (`Clients / Invoices`).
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

    /// The user labels shown, by the name [`paths`](Self::paths) gives them, in sidebar
    /// order. A message shows these of its labels; the system labels are where it is
    /// listed, not what it is about.
    pub fn user_labels(&self) -> Vec<(FolderId, String)> {
        self.nodes()
            .filter_map(FolderNode::selectable)
            .filter(|folder| folder.is_user_label())
            .map(|folder| (folder.id, server_path(folder)))
            .collect()
    }

    /// The folder the engine uses for this role, if the account has one.
    pub fn with_role(&self, role: FolderRole) -> Option<&Folder> {
        special_folder(&self.folders, role)
    }

    pub fn delete_outcome(&self, folder: FolderId) -> DeleteOutcome {
        DeleteOutcome::of(&self.folders, folder)
    }

    /// Whether Archive does anything to the message: on Gmail, nothing to one that isn't
    /// in INBOX.
    pub fn can_archive(&self, message: &MessageSummary) -> bool {
        MovePlan::archive(&self.folders, message.folder_id)
            .is_some_and(|plan| plan.changes(message.folder_id, &message.labels))
    }

    /// Whether moving a message in `folder`, looked at in `shown_in`, to `to` does
    /// anything.
    pub fn can_move(&self, folder: FolderId, shown_in: Option<FolderId>, to: FolderId) -> bool {
        MovePlan::of(&self.folders, folder, shown_in, to).is_ok_and(|plan| !plan.is_empty())
    }

    /// Why the account can't have this rule, if it can't ([`RuleSpec::check`]).
    pub(crate) fn check_rule(&self, spec: &RuleSpec) -> Result<(), RuleProblem> {
        spec.check(&self.folders)
    }

    /// Whether the account can do all the rule says now ([`Rule::doable`]): one that
    /// can't does nothing until it is edited.
    pub(crate) fn can_run(&self, rule: &Rule) -> bool {
        rule.doable(&self.folders).is_ok()
    }

    /// `actions` without those the account has no folder for ([`RuleActions::usable`]).
    pub(crate) fn rule_actions(&self, actions: &RuleActions) -> RuleActions {
        actions.usable(&self.folders)
    }

    /// Whether the folders are Gmail's labels ([`is_gmail`]), as the engine reads them:
    /// a rule adds one rather than move to it.
    pub(crate) fn are_labels(&self) -> bool {
        is_gmail(&self.folders)
    }

    /// The folders a rule may move mail to, or on Gmail the labels it may add
    /// ([`rule_folders`]), by the name [`paths`](Self::paths) gives them, in sidebar
    /// order.
    pub(crate) fn rule_targets(&self) -> Vec<(FolderId, Text)> {
        let allowed: Vec<FolderId> = rule_folders(&self.folders).map(|f| f.id).collect();
        self.paths()
            .into_iter()
            .filter(|(folder, _)| allowed.contains(&folder.id))
            .map(|(folder, name)| (folder.id, name))
            .collect()
    }

    /// Any of the account's folders, a level that holds no messages too.
    pub fn get(&self, id: FolderId) -> Option<&Folder> {
        self.folders.iter().find(|f| f.id == id)
    }

    /// Whether the user may rename or delete the folder ([`can_change_folder`]).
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

    /// The node of the selectable folder.
    pub fn find(&self, id: FolderId) -> Option<&FolderNode> {
        self.nodes()
            .find(|node| node.selectable().is_some_and(|f| f.id == id))
    }
}

/// Moves the selectable folders with a role, at any depth, from `nodes` to `roles`,
/// subfolders first, so a Sent inside INBOX (`INBOX.Sent`) is found too. Parents left
/// with nothing to show go, whether the server listed them (`\Noselect`, as Gmail's
/// `[Gmail]`) or not.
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

/// One level of a mailbox name. `folder` is `None` for a parent the server never listed
/// (servers may omit them), which is shown but holds no messages, like `\Noselect`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderNode {
    pub label: String,
    pub folder: Option<Folder>,
    pub children: Vec<FolderNode>,
}

impl FolderNode {
    /// The folder whose messages this node shows, if it can hold any.
    pub fn selectable(&self) -> Option<&Folder> {
        self.folder.as_ref().filter(|f| f.selectable)
    }

    pub fn role(&self) -> Option<FolderRole> {
        self.folder.as_ref().and_then(|f| f.role)
    }

    /// The unread count worth showing ([`FolderRole::counts_unread`]).
    pub fn unread(&self) -> u32 {
        unread(self.selectable())
    }
}

/// The unread count of `folders` worth showing ([`FolderRole::counts_unread`]).
pub fn unread<'a>(folders: impl IntoIterator<Item = &'a Folder>) -> u32 {
    folders
        .into_iter()
        .filter(|f| f.role.is_none_or(FolderRole::counts_unread))
        .map(|f| f.unread_count)
        .sum()
}

/// Nests the folders by their hierarchy delimiter, keeping the engine's order (INBOX
/// first) among siblings.
fn folder_tree(folders: &[Folder]) -> Vec<FolderNode> {
    let mut roots = Vec::new();
    for folder in folders {
        let segments: Vec<&str> = match folder.delimiter {
            Some(delimiter) => folder.name.split(delimiter).collect(),
            None => vec![&folder.name],
        };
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
        // A parent created as a placeholder for an earlier child takes the real folder.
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

/// The folder's path on the server, its levels apart: `Clients / Invoices`.
fn server_path(folder: &Folder) -> String {
    match folder.delimiter {
        Some(delimiter) => folder.name.split(delimiter).collect::<Vec<_>>().join(" / "),
        None => folder.name.clone(),
    }
}

#[cfg(test)]
mod tests {
    use catmail_core::{FolderId, FolderKind};

    use super::*;
    use crate::fixtures;

    /// Of account 1; only INBOX has a role.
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

    /// The nodes as the sidebar names them ([`AccountFolders::node_label`]).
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
        let account = AccountFolders::new(vec![
            with_role(1, "INBOX", FolderRole::Inbox),
            with_role(2, "INBOX.Trash", FolderRole::Trash),
            folder(3, "INBOX.Projects", Some('.')),
            with_role(4, "INBOX.已发送", FolderRole::Sent),
            with_role(5, "INBOX.Drafts", FolderRole::Drafts),
            folder(6, "INBOX.Drafts.Templates", Some('.')),
            folder(7, "Lists.rust", Some('.')),
            with_role(8, "Lists.Junk", FolderRole::Junk),
        ]);
        assert_eq!(
            shape(&account.roles),
            [
                ("INBOX".into(), Some(1), 1),
                ("已发送".into(), Some(4), 0),
                ("Junk".into(), Some(8), 0),
                ("Trash".into(), Some(2), 0),
            ]
        );
        // Named for their role, whatever the server calls them.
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
        // Drafts gives way to the local drafts; its subfolder stays.
        assert_eq!(
            shape(&account.others),
            [("Lists".into(), None, 1), ("Templates".into(), Some(6), 0)]
        );
        assert_eq!(account.with_role(FolderRole::Sent).unwrap().id, FolderId(4));
        assert!(account.with_role(FolderRole::Archive).is_none());
        // Everything but Drafts, and the "Lists" placeholder.
        assert_eq!(account.nodes().count(), 8);
    }

    /// A Gmail mailbox: All Mail, Trash and Spam are locations, the rest labels.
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
        let account = AccountFolders::new(vec![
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
        ]);
        // The system labels and the locations go by their role, as on any account.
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
        // The user's labels, as nested; not those hidden from IMAP.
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
        // Labels are where a message can be moved to, after the folders with a role.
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
        let account = AccountFolders::new(vec![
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
        ]);
        let paths: Vec<_> = account
            .paths()
            .into_iter()
            .map(|(folder, path)| (folder.id.0, path))
            .collect();
        // Placeholders and `\Noselect` folders aren't destinations, but name the way; so
        // does Drafts, whose subfolder the sidebar shows at the top. A second folder with
        // a role isn't the one the sidebar names for it.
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
