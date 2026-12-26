//! Sidebar model: folder groups, collapse state, account loading, and draft-count tracking.

use std::collections::HashMap;
use std::rc::Rc;

use catmail_core::{
    AccountId, AccountOverview, AccountStatus, FolderId, FolderRole, MessageId, UnifiedFolder,
};

use super::{AccountEntry, Destination, Place};
use crate::coalesce::Coalesce;
use crate::i18n::Text;
use crate::mailbox::folders::{self, AccountFolders, FolderIcon, FolderNode};
use crate::settings::sidebar::SidebarSettings;

/// Tracks which accounts and folder subtrees are expanded or collapsed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Folds {
    /// Explicit user collapse/expand overrides per account; see
    /// [`account_open`](Self::account_open) for defaults.
    accounts: HashMap<AccountId, bool>,
    /// The same per item key; see [`nest`] for defaults.
    folders: HashMap<String, bool>,
    /// Expands all accounts and unified rows by default instead of only a single account.
    unfold_all: bool,
}

impl Folds {
    /// Expands every account and unified row the user hasn't collapsed, instead of only a
    /// single account's.
    pub fn unfold_all(&mut self) {
        self.unfold_all = true;
    }

    /// Returns whether `account`'s places are expanded in the sidebar.
    /// Defaults to expanded when there is only one account or [`unfold_all`](Self::unfold_all)
    /// is set.
    pub fn account_open(&self, accounts: &[AccountEntry], account: AccountId) -> bool {
        let unfolded = || accounts.len() == 1 || self.unfold_all;
        self.accounts
            .get(&account)
            .copied()
            .unwrap_or_else(unfolded)
    }

    /// Sets `account`'s expanded state after the user toggles its heading or selects a place.
    pub fn set_account_open(&mut self, account: AccountId, open: bool) {
        self.accounts.insert(account, open);
    }

    /// Sets the expanded state of the item with `key`.
    pub fn set_folder_open(&mut self, key: &str, open: bool) {
        self.folders.insert(key.to_owned(), open);
    }

    /// Expands what `place` is in: its account, or the rows above a unified folder.
    pub fn reveal(&mut self, place: &Place, accounts: &[AccountEntry]) {
        if let Some(entry) = place.account_in(accounts) {
            self.set_account_open(entry.account.id, true);
        }
        if let Place::Unified(unified) = place {
            let levels = std::iter::successors(Some(unified.clone()), UnifiedFolder::parent);
            for row in levels.filter_map(|level| row_above(&level)) {
                self.set_folder_open(&row, true);
            }
        }
    }
}

/// Keys of the rows that gather the unified folders without a role, and the unified labels.
const FOLDERS: &str = "unified-folders";
const LABELS: &str = "unified-labels";

fn unified_key(unified: &UnifiedFolder) -> String {
    format!("unified-{}", unified.key())
}

/// Returns the key of the row that `unified` is listed under, or `None` for a role folder.
fn row_above(unified: &UnifiedFolder) -> Option<String> {
    match (unified.parent(), unified) {
        (Some(parent), _) => Some(unified_key(&parent)),
        (None, UnifiedFolder::Role(_)) => None,
        (None, UnifiedFolder::Path { .. }) => Some(FOLDERS.to_owned()),
        (None, UnifiedFolder::Label(_)) => Some(LABELS.to_owned()),
    }
}

/// Sidebar section: either the unified folders of several accounts, or an account heading
/// with its places and optional Gmail labels.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub key: String,
    pub heading: Option<Heading>,
    /// Navigation items for this group (empty while collapsed).
    pub items: Rc<[Item]>,
    /// Gmail user labels for this account (empty while collapsed).
    pub labels: Rc<[Item]>,
}

/// Account header row that toggles collapsing its places.
#[derive(Debug, Clone, PartialEq)]
pub struct Heading {
    pub account: AccountId,
    pub email: String,
    /// True for the first account, which carries the section title above it.
    pub first: bool,
    /// Account-level warning shown even while collapsed (for example, hidden All Mail).
    pub note: Option<Text>,
    pub open: bool,
}

/// Sidebar row representing a [`Place`] or a non-selectable folder hierarchy level.
/// Child slices are reference-counted so groups clone cheaply.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub key: String,
    pub label: Text,
    pub icon: FolderIcon,
    /// Destination selected on click, or `None` for non-selectable hierarchy nodes.
    pub place: Option<Place>,
    /// Owning account for context menus (`None` for unified places).
    pub account: Option<AccountId>,
    /// Target folder for context menus.
    pub folder: Option<FolderId>,
    /// Unread, draft, or outbox count (0 hides the badge).
    pub count: usize,
    /// True when the outbox contains entries requiring user attention.
    pub attention: bool,
    /// Expansion state of child folders, or `None` when there are no subfolders.
    pub open: Option<bool>,
    /// Subfolders kept on the item so views can collapse or expand without rebuilding.
    pub children: Rc<[Item]>,
}

impl Item {
    fn new(key: String, label: impl Into<Text>, icon: FolderIcon) -> Self {
        Self {
            key,
            label: label.into(),
            icon,
            place: None,
            account: None,
            folder: None,
            count: 0,
            attention: false,
            open: None,
            children: Rc::default(),
        }
    }

    fn place(place: Place, label: impl Into<Text>, icon: FolderIcon, count: usize) -> Self {
        let key = match &place {
            Place::Unified(unified) => unified_key(unified),
            Place::Folder(id) => format!("folder-{id}"),
            Place::Drafts(Some(account)) => format!("drafts-{account}"),
            Place::Drafts(None) => "unified-drafts".to_owned(),
            Place::Outbox(Some(account)) => format!("outbox-{account}"),
            Place::Outbox(None) => "unified-outbox".to_owned(),
            Place::Pinned => "pinned".to_owned(),
            Place::Smart(id) => format!("smart-{id}"),
        };
        Self {
            place: Some(place),
            count,
            ..Self::new(key, label, icon)
        }
    }

    /// Builds an item for a non-folder [`Place`] using its label and icon.
    fn of(
        place: Place,
        accounts: &[AccountEntry],
        sidebar: &SidebarSettings,
        count: usize,
    ) -> Self {
        let label = place.label(accounts, sidebar).unwrap_or_default();
        let icon = place.icon(accounts);
        Self::place(place, label, icon, count)
    }
}

/// Builds sidebar groups in top-to-bottom order.
pub fn sidebar_groups(
    accounts: &[AccountEntry],
    folds: &Folds,
    sidebar: &SidebarSettings,
) -> Vec<Group> {
    let mut groups = Vec::new();
    if UnifiedFolder::listed_for(accounts.len()) {
        groups.push(Group {
            key: "unified".to_owned(),
            heading: None,
            items: unified_items(accounts, folds, sidebar).into(),
            labels: Rc::default(),
        });
    }
    // Smart folders are fixed local views listed between the unified group and Pin.
    if !sidebar.smart_folders.is_empty() && !accounts.is_empty() {
        let items: Vec<Item> = sidebar
            .smart_folders
            .iter()
            .map(|folder| Item::of(Place::Smart(folder.id), accounts, sidebar, 0))
            .collect();
        groups.push(Group {
            key: "smart-folders".to_owned(),
            heading: None,
            items: items.into(),
            labels: Rc::default(),
        });
    }
    // A separate Pin folder for locally pinned messages.
    if !accounts.is_empty() {
        let pinned = Item::of(Place::Pinned, accounts, sidebar, 0);
        groups.push(Group {
            key: "pinned".to_owned(),
            heading: None,
            items: Rc::new([pinned]),
            labels: Rc::default(),
        });
    }
    for (ix, entry) in accounts.iter().enumerate() {
        let account = entry.account.id;
        let open = folds.account_open(accounts, account);
        let (items, labels) = places(entry, folds, sidebar);
        groups.push(Group {
            key: format!("account-{account}"),
            heading: Some(Heading {
                account,
                email: entry.account.email.clone(),
                first: ix == 0,
                note: entry
                    .account
                    .all_mail_hidden()
                    .then(|| Text::key("sidebar.all_mail_hidden")),
                open,
            }),
            items,
            labels,
        });
    }
    groups
}

/// Builds the unified group: the places and role folders in the order an account has them,
/// each with its subfolders, then one row that holds the other folders and one that holds
/// the labels.
///
/// Gmail's All Mail has a row of its own rather than merging into Archive, which lists only what
/// is archived there: All Mail also has what is in INBOX and Sent.
fn unified_items(accounts: &[AccountEntry], folds: &Folds, sidebar: &SidebarSettings) -> Vec<Item> {
    let merged = Merged::of(accounts);
    let row = |item: Item| {
        let children = merged.below(&item.key, folds);
        nest(item, children, folds, folds.unfold_all)
    };
    // Listed even while the accounts' first sync has yet to find an inbox.
    let inbox = Item {
        place: Some(Place::Unified(UnifiedFolder::INBOX)),
        ..merged.item(&UnifiedFolder::INBOX)
    };
    let mut items = vec![inbox];
    items.extend(drafts_and_outbox(None, accounts, sidebar));
    items.extend(merged.roles().map(|unified| row(merged.item(unified))));
    let gathered = [
        (FOLDERS, "sidebar.folders", FolderIcon::Folder),
        (LABELS, "sidebar.labels", FolderIcon::Label),
    ];
    let gathered = gathered.map(|(key, name, icon)| Item::new(key.into(), Text::key(name), icon));
    items.extend(gathered.map(row).into_iter().filter(|i| i.open.is_some()));
    items
}

/// What every account lists, by unified identity.
#[derive(Default)]
struct Merged {
    /// The unread count of each, `None` for a level that no account lists.
    unread: HashMap<UnifiedFolder, Option<u32>>,
    /// What is listed under each row ([`row_above`]), in order of first appearance.
    rows: HashMap<String, Vec<UnifiedFolder>>,
}

impl Merged {
    fn of(accounts: &[AccountEntry]) -> Self {
        let mut merged = Self::default();
        for account in accounts {
            for (unified, unread) in account.folders.unified() {
                merged.add(&unified);
                let total = merged.unread.entry(unified).or_default();
                *total.get_or_insert_default() += unread;
            }
        }
        merged
    }

    /// Adds `unified` and the levels above it unless they are there.
    fn add(&mut self, unified: &UnifiedFolder) {
        if self.unread.contains_key(unified) {
            return;
        }
        self.unread.insert(unified.clone(), None);
        if let Some(row) = row_above(unified) {
            self.rows.entry(row).or_default().push(unified.clone());
        }
        if let Some(parent) = unified.parent() {
            self.add(&parent);
        }
    }

    /// Returns the role folders that have a row of their own, in the order an account has them.
    fn roles(&self) -> impl Iterator<Item = &UnifiedFolder> {
        let mut roles: Vec<_> = (self.unread.keys())
            .filter_map(|unified| match unified {
                // Listed above the others, like Drafts, which has no order.
                UnifiedFolder::Role(FolderRole::Inbox) => None,
                UnifiedFolder::Role(role) => Some((folders::role_order(*role)?, unified)),
                UnifiedFolder::Path { .. } | UnifiedFolder::Label(_) => None,
            })
            .collect();
        roles.sort_by_key(|(order, _)| *order);
        roles.into_iter().map(|(_, unified)| unified)
    }

    /// Builds the items listed under the row with `key`, with what is nested in them.
    fn below(&self, key: &str, folds: &Folds) -> Vec<Item> {
        let listed = self.rows.get(key).into_iter().flatten();
        let item = |unified| {
            let item = self.item(unified);
            let children = self.below(&item.key, folds);
            nest(item, children, folds, true)
        };
        listed.map(item).collect()
    }

    /// Builds an item for `unified` with its total unread count, non-selectable if no account
    /// lists it.
    fn item(&self, unified: &UnifiedFolder) -> Item {
        let unread = self.unread.get(unified).copied().flatten();
        let count = unread.unwrap_or_default() as usize;
        let item = Item::of(
            Place::Unified(unified.clone()),
            &[],
            &SidebarSettings::default(),
            count,
        );
        Item {
            place: item.place.filter(|_| unread.is_some()),
            ..item
        }
    }
}

/// Files `children` under `item`, expanded or not as `at_first` until the user toggles it.
fn nest(item: Item, children: Vec<Item>, folds: &Folds, at_first: bool) -> Item {
    Item {
        open: (!children.is_empty())
            .then(|| folds.folders.get(&item.key).copied().unwrap_or(at_first)),
        children: children.into(),
        ..item
    }
}

/// Builds the items for the drafts and, unless it is empty, the outbox of `accounts`: the one
/// `account`, or every one if `None`.
fn drafts_and_outbox(
    account: Option<AccountId>,
    accounts: &[AccountEntry],
    sidebar: &SidebarSettings,
) -> Vec<Item> {
    let item = |place, count| Item {
        account,
        ..Item::of(place, accounts, sidebar, count)
    };
    let drafts = accounts.iter().map(|a| a.drafts).sum();
    let outbox = accounts.iter().map(|a| a.outbox.len()).sum();
    let mut items = vec![item(Place::Drafts(account), drafts)];
    if outbox > 0 {
        items.push(Item {
            attention: accounts.iter().any(AccountEntry::outbox_needs_user),
            ..item(Place::Outbox(account), outbox)
        });
    }
    items
}

/// Builds an account's place items and Gmail label items.
/// Order: Inbox, Drafts, Outbox (if non-empty), remaining role folders, then other folders.
fn places(
    entry: &AccountEntry,
    folds: &Folds,
    sidebar: &SidebarSettings,
) -> (Rc<[Item]>, Rc<[Item]>) {
    let account = entry.account.id;
    let path = format!("{account}");
    let item = |node| folder_item(account, &entry.folders, node, &path, folds);
    let mut items = Vec::new();
    let mut roles = entry.folders.roles.iter();
    // Place INBOX first whenever present.
    if let Some(inbox) = entry
        .folders
        .roles
        .first()
        .filter(|n| n.role() == Some(FolderRole::Inbox))
    {
        items.push(item(inbox));
        roles.next();
    }
    items.extend(drafts_and_outbox(
        Some(account),
        std::slice::from_ref(entry),
        sidebar,
    ));
    items.extend(roles.chain(&entry.folders.others).map(item));
    let labels = entry.folders.labels.iter().map(item).collect();
    (items.into(), labels)
}

/// Builds a sidebar item for `node` and its descendants.
/// `path` tracks ancestor labels to generate unique keys for unlisted hierarchy levels.
fn folder_item(
    account: AccountId,
    folders: &AccountFolders,
    node: &FolderNode,
    path: &str,
    folds: &Folds,
) -> Item {
    let path = format!("{path}/{}", node.label);
    let label = folders.node_label(node);
    let icon = folders::icon(node.folder.as_ref());
    let mut item = match node.selectable() {
        Some(folder) => Item::place(
            Place::Folder(folder.id),
            label,
            icon,
            node.unread() as usize,
        ),
        None => Item::new(format!("level-{path}"), label, icon),
    };
    item.account = Some(account);
    item.folder = node.folder.as_ref().map(|f| f.id);
    let children = (node.children.iter())
        .map(|child| folder_item(account, folders, child, &path, folds))
        .collect();
    nest(item, children, folds, true)
}

/// Coordinates account overview reloads (`MailClient::overview`), draft count ordering,
/// and navigation requests received before the first overview finishes loading.
#[derive(Debug)]
pub struct SidebarModel {
    reading: Coalesce,
    draft_counts: DraftCounts,
    /// Pending navigation or compose requests received before the initial read; consumed on load.
    waiting: Option<Waiting>,
}

impl Default for SidebarModel {
    fn default() -> Self {
        Self {
            reading: Coalesce::default(),
            draft_counts: DraftCounts::default(),
            waiting: Some(Waiting::default()),
        }
    }
}

#[derive(Debug, Clone, Default)]
struct Waiting {
    to: Option<Destination>,
    compose: bool,
}

/// Sequences draft count updates against sidebar overview loads so stale counts arriving
/// late never overwrite newer draft counts.
#[derive(Debug, Default, Clone)]
struct DraftCounts {
    /// Generation counter per account, incremented on `DraftsChanged` and the start of an
    /// overview read.
    changes: HashMap<AccountId, u64>,
}

impl DraftCounts {
    /// Records a draft change for `account` and returns its sequence number.
    fn changed(&mut self, account: AccountId) -> u64 {
        let change = self.changes.entry(account).or_default();
        *change += 1;
        *change
    }

    /// Invalidates all in-flight per-account draft counts. Must be called before taking the
    /// overview read's snapshot so the new read is not marked stale.
    fn outdate(&mut self) {
        for change in self.changes.values_mut() {
            *change += 1;
        }
    }

    /// Returns whether an in-flight per-account count for `change` is still current.
    fn is_latest(&self, account: AccountId, change: u64) -> bool {
        self.changes.get(&account).copied().unwrap_or_default() == change
    }

    /// Returns whether an overview read started at `then` still has the latest draft
    /// count for `account`.
    fn read_is_latest(&self, then: &Self, account: AccountId) -> bool {
        self.changes.get(&account) == then.changes.get(&account)
    }
}

/// Token representing an in-flight account overview read for [`SidebarModel::loaded`].
#[derive(Debug)]
pub struct Read(DraftCounts);

/// Result of applying an account overview load.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    pub accounts: Vec<AccountEntry>,
    pub selection: Selection,
    /// Message ID to open once loaded (when navigating from a notification).
    pub reveal: Option<MessageId>,
    /// True if a compose window was requested before the initial overview loaded.
    pub compose: bool,
}

/// How sidebar selection should update after loading accounts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    Keep,
    /// Keep the selected place, but refresh the message list because its underlying
    /// folder set changed (for example, an account added to the unified inbox).
    KeepAndRefresh,
    /// Navigate to a requested destination, or fall back to the default starting place
    /// when no selection exists or the previous selection disappeared.
    Go(Option<Place>),
}

impl SidebarModel {
    /// Starts an overview read if idle, or queues a follow-up read if one is already running.
    ///
    /// The read is newer than any draft count in flight, which may predate a change to the
    /// server's drafts (`MessagesChanged` reloads the sidebar without a new count).
    pub fn start_read(&mut self) -> Option<Read> {
        self.reading.start().then(|| {
            self.draft_counts.outdate();
            Read(self.draft_counts.clone())
        })
    }

    /// Completes the active overview read and returns whether another read is queued.
    pub fn finish_read(&mut self) -> bool {
        self.reading.finish()
    }

    /// Applies `overviews` from `read` against currently `shown` accounts and `place`.
    /// `status` supplies the latest connection status at completion time so it is never
    /// older than the triggering event. Returns `None` if nothing displayed changed.
    pub fn loaded(
        &mut self,
        read: Read,
        overviews: Vec<AccountOverview>,
        status: impl Fn(AccountId) -> AccountStatus,
        shown: Option<&[AccountEntry]>,
        place: Option<Place>,
        sidebar: &SidebarSettings,
    ) -> Option<Loaded> {
        let accounts: Vec<_> = overviews
            .into_iter()
            .map(|overview| {
                let id = overview.account.id;
                let mut entry = AccountEntry::new(overview, status(id));
                // Preserve the displayed draft count if a newer change occurred mid-read.
                if !self.draft_counts.read_is_latest(&read.0, id)
                    && let Some(drafts) = shown
                        .and_then(|a| AccountEntry::find(a, id))
                        .map(|e| e.drafts)
                {
                    entry.drafts = drafts;
                }
                entry
            })
            .collect();
        if shown == Some(&accounts[..]) {
            return None;
        }
        let waiting = self.waiting.take().unwrap_or_default();
        let (going, reveal) = (waiting.to.and_then(|to| to.find(&accounts, sidebar))).unzip();
        let still_there = place
            .as_ref()
            .is_some_and(|place| place.is_in(&accounts, sidebar));
        let folders = |accounts: &[AccountEntry]| -> Vec<FolderId> {
            let folders = place
                .as_ref()
                .map(|p| p.folders(accounts))
                .unwrap_or_default();
            folders.iter().map(|f| f.id).collect()
        };
        let selection = match going {
            Some(place) => Selection::Go(Some(place)),
            None if !still_there => Selection::Go(Place::start(&accounts)),
            None if folders(shown.unwrap_or_default()) != folders(&accounts) => {
                Selection::KeepAndRefresh
            }
            None => Selection::Keep,
        };
        Some(Loaded {
            selection,
            reveal: reveal.flatten(),
            compose: waiting.compose,
            accounts,
        })
    }

    /// Resolves `to` immediately against `shown`, or queues it until the initial overview loads.
    pub fn go_to(
        &mut self,
        to: Destination,
        shown: &[AccountEntry],
        sidebar: &SidebarSettings,
    ) -> Option<(Place, Option<MessageId>)> {
        if let Some(waiting) = &mut self.waiting {
            waiting.to = Some(to);
            return None;
        }
        to.find(shown, sidebar)
    }

    /// Returns true if a compose window can open now, or defers it until initial load
    /// completes ([`Loaded::compose`]).
    pub fn compose(&mut self) -> bool {
        match &mut self.waiting {
            Some(waiting) => {
                waiting.compose = true;
                false
            }
            None => true,
        }
    }

    /// Records a `DraftsChanged` event for `account` and returns its sequence number.
    pub fn drafts_changed(&mut self, account: AccountId) -> u64 {
        self.draft_counts.changed(account)
    }

    /// Returns whether the per-account draft count for `change` is still the latest.
    pub fn is_latest_count(&self, account: AccountId, change: u64) -> bool {
        self.draft_counts.is_latest(account, change)
    }
}

#[cfg(test)]
mod tests {
    use catmail_core::{Folder, GatheredUnread, OutboxStatus};

    use super::*;
    use crate::fixtures::{
        account, folder, gmail, gmail_folder, outbox_entry, standard, standard_overview, unread,
    };
    use crate::settings::sidebar::SmartFolder;

    /// Renders visible sidebar items depth-first with indentation, counts, attention markers,
    /// and expand/collapse indicators (`-`/`+`).
    fn layout(accounts: &[AccountEntry], folds: &Folds) -> Vec<Group> {
        sidebar_groups(accounts, folds, &SidebarSettings::default())
    }

    fn shape(groups: &[Group]) -> Vec<String> {
        fn walk(item: &Item, depth: usize, out: &mut Vec<String>) {
            let mut line = format!("{}{}", "  ".repeat(depth), item.label.sketch());
            if item.count > 0 {
                line += &format!(" {}", item.count);
            }
            if item.attention {
                line += " !";
            }
            match item.open {
                Some(true) => line += " -",
                Some(false) => line += " +",
                None => {}
            }
            out.push(line);
            if item.open == Some(true) {
                for child in item.children.iter() {
                    walk(child, depth + 1, out);
                }
            }
        }
        let mut out = Vec::new();
        for group in groups {
            if let Some(heading) = &group.heading {
                let fold = if heading.open { "-" } else { "+" };
                out.push(format!("{} {fold}", heading.email));
                if !heading.open {
                    continue;
                }
            }
            group.items.iter().for_each(|i| walk(i, 1, &mut out));
            if !group.labels.is_empty() {
                out.push("  Labels".into());
                group.labels.iter().for_each(|i| walk(i, 2, &mut out));
            }
        }
        out
    }

    #[test]
    fn an_account_lists_the_inbox_drafts_and_outbox_first_then_its_folders() {
        let mut entry = account(
            1,
            vec![
                unread(folder(11, 1, "INBOX"), 3),
                folder(12, 1, "Trash"),
                unread(folder(13, 1, "Projects"), 2),
                folder(14, 1, "Projects/2026"),
                folder(15, 1, "Sent"),
                folder(16, 1, "Drafts"),
            ],
        );
        entry.drafts = 2;
        entry.outbox = vec![outbox_entry(1, 1, OutboxStatus::Failed)];
        assert_eq!(
            shape(&layout(&[entry.clone()], &Folds::default())),
            [
                "  [folder.pinned]",
                "user1@example.com -",
                "  [folder.role.inbox] 3",
                "  [folder.role.drafts] 2",
                "  [folder.outbox] 1 !",
                "  [folder.role.sent]",
                "  [folder.role.trash]",
                "  Projects 2 -",
                "    2026",
            ]
        );
        // Clearing the outbox hides the Outbox item; collapsing Projects hides its child.
        entry.outbox.clear();
        let mut folds = Folds::default();
        folds.set_folder_open("folder-13", false);
        let groups = layout(&[entry], &folds);
        assert_eq!(
            shape(&groups)[4..],
            [
                "  [folder.role.sent]",
                "  [folder.role.trash]",
                "  Projects 2 +"
            ]
        );
        // Children remain attached on the model so the view can toggle visibility.
        assert_eq!(groups[1].items[4].children[0].label, "2026");
        let drafts = &groups[1].items[1];
        assert_eq!(drafts.place, Some(Place::Drafts(Some(AccountId(1)))));
        assert_eq!(drafts.icon, FolderIcon::Role(FolderRole::Drafts));
        assert_eq!((drafts.account, drafts.folder), (Some(AccountId(1)), None));
    }

    #[test]
    fn unified_folders_lead_several_accounts_folded() {
        let mut first = account(
            1,
            vec![
                unread(folder(11, 1, "INBOX"), 2),
                folder(12, 1, "Trash"),
                folder(13, 1, "Sent"),
                unread(folder(14, 1, "Work"), 3),
            ],
        );
        first.drafts = 1;
        let folders = vec![
            unread(gmail_folder(21, 2, "INBOX"), 5),
            gmail_folder(22, 2, "Work"),
            gmail_folder(23, 2, "Work/Clients"),
            Folder {
                role: Some(FolderRole::Flagged),
                ..gmail_folder(26, 2, "[Gmail]/Starred")
            },
            unread(gmail_folder(24, 2, "[Gmail]/All Mail"), 9),
            unread(gmail_folder(25, 2, "[Gmail]/Spam"), 4),
        ];
        let mut second = gmail(2, folders.clone());
        let gathered = GatheredUnread {
            archived: 6,
            flagged: 1,
        };
        second.folders = AccountFolders::new(folders, gathered);
        second.drafts = 2;
        second.outbox = vec![outbox_entry(1, 2, OutboxStatus::Unknown)];
        let accounts = [first, second];
        let mut folds = Folds::default();
        // Every role folder is listed; what Gmail has archived is told from its All Mail.
        assert_eq!(
            shape(&layout(&accounts, &folds)),
            [
                "  [folder.role.inbox] 7",
                "  [folder.role.drafts] 3",
                "  [folder.outbox] 1 !",
                "  [folder.role.sent]",
                "  [folder.role.archive] 6",
                "  [folder.role.all] 9",
                "  [folder.role.flagged] 1",
                "  [folder.role.junk]",
                "  [folder.role.trash]",
                "  [sidebar.folders] +",
                "  [sidebar.labels] +",
                "  [folder.pinned]",
                "user1@example.com +",
                "user2@example.com +"
            ]
        );
        // Items and labels remain populated on collapsed groups for view binding.
        let folded = layout(&accounts, &folds);
        assert_eq!((folded[3].items.len(), folded[3].labels.len()), (6, 1));
        let labels = &folded[0].items[10];
        assert_eq!((labels.place.clone(), labels.folder), (None, None));
        assert_eq!(
            labels.children[0].children[0].place,
            Some(Place::Unified(UnifiedFolder::Label(vec![
                "Work".into(),
                "Clients".into()
            ])))
        );
        folds.set_folder_open("unified-folders", true);
        folds.set_folder_open("unified-labels", true);
        // A label is apart from the folder of the same name.
        assert_eq!(
            shape(&layout(&accounts, &folds))[9..14],
            [
                "  [sidebar.folders] -",
                "    Work 3",
                "  [sidebar.labels] -",
                "    Work -",
                "      Clients",
            ]
        );
        folds.set_folder_open("unified-folders", false);
        folds.set_folder_open("unified-labels", false);
        folds.set_account_open(AccountId(2), true);
        assert_eq!(
            shape(&layout(&accounts, &folds))[14..],
            [
                "  [folder.role.inbox] 5",
                "  [folder.role.drafts] 2",
                "  [folder.outbox] 1 !",
                "  [folder.role.all] 9",
                "  [folder.role.flagged]",
                "  [folder.role.junk]",
                "  Labels",
                "    Work -",
                "      Clients",
            ]
        );
        assert!(folds.account_open(&accounts, AccountId(2)));
        folds.unfold_all();
        assert!(folds.account_open(&accounts, AccountId(1)));
        // What the user collapsed stays so, as with accounts.
        let folders_open = |folds: &Folds| layout(&accounts, folds)[0].items[9].open;
        assert_eq!(folders_open(&folds), Some(false));
        let unfolded = Folds {
            unfold_all: true,
            ..Folds::default()
        };
        assert_eq!(folders_open(&unfolded), Some(true));
        // A single account defaults to expanded until collapsed by the user, and has no
        // unified folders.
        let one = Folds::default();
        assert!(one.account_open(&accounts[..1], AccountId(1)));
        assert_eq!(layout(&accounts[..1], &one).len(), 2);
    }

    #[test]
    fn unified_folders_merge_by_role_and_path_below_it() {
        let dotted = |id, name: &str, role| Folder {
            delimiter: Some('.'),
            role,
            ..folder(id, 2, name)
        };
        let accounts = [
            account(
                1,
                vec![
                    folder(11, 1, "INBOX"),
                    folder(12, 1, "Archive"),
                    unread(folder(13, 1, "Archive/2026"), 1),
                    folder(14, 1, "Drafts"),
                    folder(15, 1, "Drafts/Old"),
                    unread(folder(16, 1, "Projects"), 2),
                    folder(17, 1, "Lists/rust"),
                ],
            ),
            // Every folder is under INBOX, as on Courier and Cyrus.
            account(
                2,
                vec![
                    dotted(21, "INBOX", Some(FolderRole::Inbox)),
                    dotted(22, "INBOX.Archives", Some(FolderRole::Archive)),
                    unread(dotted(23, "INBOX.Archives.2026", None), 3),
                    unread(dotted(24, "INBOX.Projects", None), 4),
                    unread(dotted(25, "INBOX.Projects.2026", None), 5),
                ],
            ),
        ];
        let mut folds = Folds {
            unfold_all: true,
            ..Folds::default()
        };
        let groups = layout(&accounts, &folds);
        assert_eq!(
            shape(&groups[..1]),
            [
                "  [folder.role.inbox]",
                "  [folder.role.drafts]",
                "  [folder.role.archive] -",
                "    2026 4",
                "  [folder.role.flagged]",
                "  [sidebar.folders] -",
                "    Old",
                "    Projects 6 -",
                "      2026 5",
                "    Lists -",
                "      rust",
            ]
        );
        let items = &groups[0].items;
        let year = items[2].children[0].place.as_ref().unwrap();
        let ids: Vec<_> = year.folders(&accounts).iter().map(|f| f.id.0).collect();
        assert_eq!(ids, [13, 23]);
        let lists = &items[4].children[2];
        assert_eq!(lists.key, "unified-path-Lists");
        assert_eq!((lists.place.clone(), lists.folder), (None, None));
        // Collapsing a unified folder hides its children while keeping them on the model.
        folds.set_folder_open("unified-path-Projects", false);
        folds.set_folder_open("unified-path-Lists", false);
        assert_eq!(
            shape(&layout(&accounts, &folds)[..1])[6..],
            ["    Old", "    Projects 6 +", "    Lists +"]
        );
    }

    #[test]
    fn going_to_a_place_expands_what_it_is_in() {
        let path = |under, path: &[&str]| UnifiedFolder::Path {
            under,
            path: path.iter().map(|&segment| segment.into()).collect(),
        };
        let archive = Some(FolderRole::Archive);
        #[rustfmt::skip]
        let cases: [(_, &[&str]); 5] = [
            (UnifiedFolder::INBOX, &[]),
            (path(None, &["Projects"]), &["unified-folders"]),
            (path(None, &["Projects", "2026"]), &["unified-folders", "unified-path-Projects"]),
            (path(archive, &["2026"]), &["unified-role-archive"]),
            (UnifiedFolder::Label(vec!["Work".into()]), &["unified-labels"]),
        ];
        let accounts = [standard(1), standard(2)];
        for (unified, rows) in cases {
            let mut folds = Folds::default();
            folds.reveal(&Place::Unified(unified.clone()), &accounts);
            let mut open: Vec<_> = folds
                .folders
                .iter()
                .map(|(k, o)| (k.as_str(), *o))
                .collect();
            open.sort_unstable();
            let rows: Vec<_> = rows.iter().map(|&row| (row, true)).collect();
            assert_eq!(open, rows, "{unified:?}");
            assert!(folds.accounts.is_empty());
        }
        let mut folds = Folds::default();
        folds.reveal(&Place::Folder(FolderId(21)), &accounts);
        assert!(folds.account_open(&accounts, AccountId(2)));
        assert!(!folds.account_open(&accounts, AccountId(1)));
    }

    #[test]
    fn smart_folders_and_pin_come_before_accounts() {
        let entry = account(1, vec![folder(11, 1, "INBOX")]);
        let sidebar = SidebarSettings {
            smart_folders: vec![SmartFolder {
                id: 1,
                name: "Reports".into(),
                query: "report".into(),
                ..SmartFolder::default()
            }],
        };
        let groups = sidebar_groups(&[entry], &Folds::default(), &sidebar);
        let keys: Vec<_> = groups.iter().map(|g| g.key.as_str()).collect();
        assert_eq!(keys, ["smart-folders", "pinned", "account-1"]);
        let smart = &groups[0].items[0];
        assert_eq!(smart.place, Some(Place::Smart(1)));
        assert_eq!(smart.label.sketch(), "Reports");
        assert_eq!(smart.icon, FolderIcon::Smart);
        let pinned = &groups[1].items[0];
        assert_eq!(pinned.place, Some(Place::Pinned));
        assert_eq!(pinned.label.sketch(), "[folder.pinned]");
        assert_eq!(pinned.icon, FolderIcon::Pinned);
    }

    #[test]
    fn a_level_the_server_didnt_list_is_keyed_by_its_path() {
        let entry = account(1, vec![folder(11, 1, "INBOX"), folder(12, 1, "Lists/rust")]);
        let groups = layout(&[entry], &Folds::default());
        let account_group = groups
            .iter()
            .find(|group| group.key == "account-1")
            .expect("account group");
        let lists = &account_group.items[2];
        assert_eq!(lists.key, "level-1/Lists");
        assert_eq!((lists.place.clone(), lists.folder), (None, None));
        assert_eq!(lists.children[0].key, "folder-12");
    }

    /// Returns the INBOX [`Place`] matching `standard_overview(id)`'s folder numbering.
    fn inbox(id: i64) -> Place {
        Place::Folder(FolderId(id * 10 + 1))
    }

    fn load(
        model: &mut SidebarModel,
        overviews: Vec<AccountOverview>,
        shown: Option<&[AccountEntry]>,
        place: Option<Place>,
    ) -> Option<Loaded> {
        let read = model.start_read().expect("no read running");
        let loaded = model.loaded(
            read,
            overviews,
            |_| AccountStatus::default(),
            shown,
            place,
            &SidebarSettings::default(),
        );
        assert!(!model.finish_read());
        loaded
    }

    #[test]
    fn the_first_read_goes_where_the_mailbox_starts_or_was_asked_to() {
        // Multiple accounts default to the unified inbox.
        let mut model = SidebarModel::default();
        let loaded = load(
            &mut model,
            vec![standard_overview(1), standard_overview(2)],
            None,
            None,
        );
        let loaded = loaded.unwrap();
        assert_eq!(
            loaded.selection,
            Selection::Go(Some(Place::Unified(UnifiedFolder::INBOX)))
        );
        assert!(!loaded.compose && loaded.reveal.is_none());

        // Navigation and compose requests received before the first load replay on load.
        let mut model = SidebarModel::default();
        let to = Destination::Inbox {
            account: AccountId(2),
            message: Some(MessageId(7)),
        };
        assert_eq!(
            model.go_to(to.clone(), &[], &SidebarSettings::default()),
            None
        );
        assert!(!model.compose());
        let loaded = load(
            &mut model,
            vec![standard_overview(1), standard_overview(2)],
            None,
            None,
        );
        let loaded = loaded.unwrap();
        assert_eq!(loaded.selection, Selection::Go(Some(inbox(2))));
        assert_eq!(loaded.reveal, Some(MessageId(7)));
        assert!(loaded.compose);
        // After the initial load, requests resolve immediately.
        assert_eq!(
            model.go_to(to.clone(), &loaded.accounts, &SidebarSettings::default()),
            Some((inbox(2), Some(MessageId(7))))
        );
        assert!(model.compose());

        // Missing requested destinations fall back to the default starting place.
        let mut model = SidebarModel::default();
        model.go_to(
            Destination::Place(Place::Folder(FolderId(99))),
            &[],
            &SidebarSettings::default(),
        );
        let loaded = load(&mut model, vec![standard_overview(1)], None, None).unwrap();
        assert_eq!(loaded.selection, Selection::Go(Some(inbox(1))));
    }

    #[test]
    fn a_read_again_keeps_the_place_or_starts_over_if_it_is_gone() {
        let mut model = SidebarModel::default();
        let first = load(&mut model, vec![standard_overview(1)], None, None).unwrap();
        let shown = first.accounts;
        let sent = Place::Folder(FolderId(12));
        // Unchanged overview data returns `None`.
        assert_eq!(
            load(
                &mut model,
                vec![standard_overview(1)],
                Some(&shown),
                Some(sent.clone())
            ),
            None
        );

        // Adding another folder preserves the current selection without refreshing the list.
        let mut more = standard_overview(1);
        more.folders.push(folder(15, 1, "Projects"));
        let loaded = load(&mut model, vec![more], Some(&shown), Some(sent.clone())).unwrap();
        assert_eq!(loaded.selection, Selection::Keep);

        // Removing the selected folder resets selection to the default start place.
        let mut fewer = standard_overview(1);
        fewer.folders.truncate(1);
        let loaded = load(&mut model, vec![fewer], Some(&shown), Some(sent)).unwrap();
        assert_eq!(loaded.selection, Selection::Go(Some(inbox(1))));

        // Queued startup requests are cleared after the initial read.
        model.go_to(
            Destination::Place(Place::Folder(FolderId(11))),
            &shown,
            &SidebarSettings::default(),
        );
        let loaded = load(&mut model, vec![standard_overview(1)], Some(&[]), None).unwrap();
        assert_eq!(loaded.selection, Selection::Go(Some(inbox(1))));
        assert!(!loaded.compose);
    }

    #[test]
    fn the_unified_inbox_reads_the_list_again_for_an_inbox_more() {
        let mut model = SidebarModel::default();
        let shown = load(
            &mut model,
            vec![standard_overview(1), standard_overview(2)],
            None,
            None,
        )
        .unwrap()
        .accounts;
        let three = vec![
            standard_overview(1),
            standard_overview(2),
            standard_overview(3),
        ];
        let loaded = load(
            &mut model,
            three,
            Some(&shown),
            Some(Place::Unified(UnifiedFolder::INBOX)),
        )
        .unwrap();
        assert_eq!(loaded.selection, Selection::KeepAndRefresh);
    }

    #[test]
    fn a_draft_count_started_after_the_read_is_kept() {
        let mut model = SidebarModel::default();
        let mut shown = load(&mut model, vec![standard_overview(1)], None, None)
            .unwrap()
            .accounts;
        shown[0].drafts = 4;
        let read = model.start_read().unwrap();
        // A newer draft change arrived mid-read, so the overview's older count is ignored.
        let change = model.drafts_changed(AccountId(1));
        let mut overview = standard_overview(1);
        overview.drafts = 3;
        let loaded = model.loaded(
            read,
            vec![overview.clone()],
            |_| AccountStatus::default(),
            Some(&shown),
            None,
            &SidebarSettings::default(),
        );
        assert_eq!(loaded, None, "the count shown stays");
        assert!(!model.finish_read());
        assert!(model.is_latest_count(AccountId(1), change));

        // A read started after the change picks up the new count.
        let loaded = load(&mut model, vec![overview], Some(&shown), None).unwrap();
        assert_eq!(loaded.accounts[0].drafts, 3);
    }

    #[test]
    fn a_draft_count_started_before_the_read_is_not_shown_after_it() {
        let mut model = SidebarModel::default();
        // An autosave starts a count, then a sync brings another client's draft.
        let change = model.drafts_changed(AccountId(1));
        let mut overview = standard_overview(1);
        overview.server_drafts = 1;
        let loaded = load(&mut model, vec![overview], None, None).unwrap();
        assert_eq!(loaded.accounts[0].drafts, 1);
        assert!(!model.is_latest_count(AccountId(1), change));
    }

    #[test]
    fn a_read_asked_for_meanwhile_follows() {
        let mut model = SidebarModel::default();
        let _read = model.start_read().unwrap();
        assert!(model.start_read().is_none());
        assert!(model.finish_read());
        assert!(model.start_read().is_some());
    }

    #[test]
    fn only_a_count_started_after_the_latest_change_is_shown() {
        let (account, other) = (AccountId(1), AccountId(2));
        let mut counts = DraftCounts::default();
        let read = counts.clone();
        assert!(counts.read_is_latest(&read, account));
        let first = counts.changed(account);
        let second = counts.changed(account);
        assert!(!counts.is_latest(account, first));
        assert!(counts.is_latest(account, second));
        // A read from before the change is stale only for the changed account.
        assert!(!counts.read_is_latest(&read, account));
        let read = counts.clone();
        counts.changed(other);
        assert!(counts.read_is_latest(&read, account));
        assert!(!counts.read_is_latest(&read, other));
    }

    #[test]
    fn a_read_outdates_the_counts_on_their_way() {
        let account = AccountId(1);
        let mut counts = DraftCounts::default();
        let change = counts.changed(account);
        // Starting an overview read invalidates earlier per-account counts, while the read
        // itself is current.
        counts.outdate();
        let read = counts.clone();
        assert!(counts.read_is_latest(&read, account));
        assert!(!counts.is_latest(account, change));
        // Subsequent draft changes still supersede the overview read as usual.
        let change = counts.changed(account);
        assert!(counts.is_latest(account, change));
        assert!(!counts.read_is_latest(&read, account));
    }
}
