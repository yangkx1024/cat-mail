//! Sidebar model: folder groups, collapse state, account loading, and draft-count tracking.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use catmail_core::{AccountId, AccountOverview, AccountStatus, FolderId, FolderRole, MessageId};

use super::{AccountEntry, Destination, Place};
use crate::coalesce::Coalesce;
use crate::i18n::Text;
use crate::mailbox::folders::{self, AccountFolders, FolderIcon, FolderNode};

/// Tracks which accounts and folder subtrees are expanded or collapsed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Folds {
    /// Explicit user collapse/expand overrides per account; see
    /// [`account_open`](Self::account_open) for defaults.
    accounts: HashMap<AccountId, bool>,
    /// Folder item keys collapsed by the user (all folders start expanded).
    folders: HashSet<String>,
    /// Expands all accounts by default instead of only a single account.
    pub unfold_all: bool,
}

impl Folds {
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

    pub fn toggle_folder(&mut self, key: &str) {
        if !self.folders.remove(key) {
            self.folders.insert(key.to_owned());
        }
    }
}

/// Sidebar section: either All Inboxes alone, or an account heading with its places
/// and optional Gmail labels.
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
    /// Owning account for context menus (`None` for All Inboxes).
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
        let key = match place {
            Place::Inboxes => "inboxes".to_owned(),
            Place::Folder(id) => format!("folder-{id}"),
            Place::Drafts(account) => format!("drafts-{account}"),
            Place::Outbox(account) => format!("outbox-{account}"),
        };
        Self {
            place: Some(place),
            count,
            ..Self::new(key, label, icon)
        }
    }

    /// Builds an item for a non-folder [`Place`] using its label and icon.
    fn of(place: Place, accounts: &[AccountEntry], count: usize) -> Self {
        let label = place.label(accounts).unwrap_or_default();
        Self::place(place, label, place.icon(accounts), count)
    }
}

/// Builds sidebar groups in top-to-bottom order.
pub fn sidebar_groups(accounts: &[AccountEntry], folds: &Folds) -> Vec<Group> {
    let mut groups = Vec::new();
    if Place::Inboxes.is_in(accounts) {
        let unread = folders::unread(Place::Inboxes.folders(accounts)) as usize;
        groups.push(Group {
            key: "inboxes".to_owned(),
            heading: None,
            items: Rc::new([Item::of(Place::Inboxes, accounts, unread)]),
            labels: Rc::default(),
        });
    }
    for (ix, entry) in accounts.iter().enumerate() {
        let account = entry.account.id;
        let open = folds.account_open(accounts, account);
        let (items, labels) = places(accounts, entry, folds);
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

/// Builds an account's place items and Gmail label items.
/// Order: Inbox, Drafts, Outbox (if non-empty), remaining role folders, then other folders.
fn places(
    accounts: &[AccountEntry],
    entry: &AccountEntry,
    folds: &Folds,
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
    items.push(Item {
        account: Some(account),
        ..Item::of(Place::Drafts(account), accounts, entry.drafts)
    });
    if !entry.outbox.is_empty() {
        items.push(Item {
            account: Some(account),
            attention: entry.outbox_needs_user(),
            ..Item::of(Place::Outbox(account), accounts, entry.outbox.len())
        });
    }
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
    if !node.children.is_empty() {
        item.open = Some(!folds.folders.contains(&item.key));
        item.children = (node.children.iter())
            .map(|child| folder_item(account, folders, child, &path, folds))
            .collect();
    }
    item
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

#[derive(Debug, Clone, Copy, Default)]
struct Waiting {
    to: Option<Destination>,
    compose: bool,
}

/// Sequences draft count updates against sidebar overview loads so stale counts arriving
/// late never overwrite newer draft counts.
#[derive(Debug, Default, Clone)]
struct DraftCounts {
    /// Generation counter per account, incremented on `DraftsChanged` and missed events.
    changes: HashMap<AccountId, u64>,
}

impl DraftCounts {
    /// Records a draft change for `account` and returns its sequence number.
    fn changed(&mut self, account: AccountId) -> u64 {
        let change = self.changes.entry(account).or_default();
        *change += 1;
        *change
    }

    /// Invalidates all in-flight per-account draft counts when events are missed.
    /// Must be called before starting the recovery overview read so the new read is not
    /// marked stale.
    fn missed(&mut self) {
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selection {
    Keep,
    /// Keep the selected place, but refresh the message list because its underlying
    /// folder set changed (for example, an account added to All Inboxes).
    KeepAndRefresh,
    /// Navigate to a requested destination, or fall back to the default starting place
    /// when no selection exists or the previous selection disappeared.
    Go(Option<Place>),
}

impl SidebarModel {
    /// Marks in-flight draft counts stale after missed events. Call before starting a reload.
    pub fn missed_events(&mut self) {
        self.draft_counts.missed();
    }

    /// Starts an overview read if idle, or queues a follow-up read if one is already running.
    pub fn start_read(&mut self) -> Option<Read> {
        self.reading
            .start()
            .then(|| Read(self.draft_counts.clone()))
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
        let going = waiting.to.and_then(|to| to.find(&accounts));
        let still_there = place.is_some_and(|place| place.is_in(&accounts));
        let folders = |accounts: &[AccountEntry]| -> Vec<FolderId> {
            let folders = place.map(|p| p.folders(accounts)).unwrap_or_default();
            folders.iter().map(|f| f.id).collect()
        };
        let selection = match going {
            Some((place, _)) => Selection::Go(Some(place)),
            None if !still_there => Selection::Go(Place::start(&accounts)),
            None if folders(shown.unwrap_or_default()) != folders(&accounts) => {
                Selection::KeepAndRefresh
            }
            None => Selection::Keep,
        };
        Some(Loaded {
            selection,
            reveal: going.and_then(|(_, message)| message),
            compose: waiting.compose,
            accounts,
        })
    }

    /// Resolves `to` immediately against `shown`, or queues it until the initial overview loads.
    pub fn go_to(
        &mut self,
        to: Destination,
        shown: &[AccountEntry],
    ) -> Option<(Place, Option<MessageId>)> {
        if let Some(waiting) = &mut self.waiting {
            waiting.to = Some(to);
            return None;
        }
        to.find(shown)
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
    use catmail_core::OutboxStatus;

    use super::*;
    use crate::fixtures::{
        account, folder, gmail, gmail_folder, outbox_entry, standard_overview, unread,
    };

    /// Renders visible sidebar items depth-first with indentation, counts, attention markers,
    /// and expand/collapse indicators (`-`/`+`).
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
            shape(&sidebar_groups(&[entry.clone()], &Folds::default())),
            [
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
        folds.toggle_folder("folder-13");
        let groups = sidebar_groups(&[entry], &folds);
        assert_eq!(
            shape(&groups)[3..],
            [
                "  [folder.role.sent]",
                "  [folder.role.trash]",
                "  Projects 2 +"
            ]
        );
        // Children remain attached on the model so the view can toggle visibility.
        assert_eq!(groups[0].items[4].children[0].label, "2026");
        let drafts = &groups[0].items[1];
        assert_eq!(drafts.place, Some(Place::Drafts(AccountId(1))));
        assert_eq!(drafts.icon, FolderIcon::Role(FolderRole::Drafts));
        assert_eq!((drafts.account, drafts.folder), (Some(AccountId(1)), None));
    }

    #[test]
    fn all_inboxes_leads_several_accounts_folded() {
        let first = account(1, vec![unread(folder(11, 1, "INBOX"), 2)]);
        let second = gmail(
            2,
            vec![
                unread(gmail_folder(21, 2, "INBOX"), 5),
                gmail_folder(22, 2, "Work"),
                gmail_folder(23, 2, "Work/Clients"),
            ],
        );
        let accounts = [first, second];
        let mut folds = Folds::default();
        assert_eq!(
            shape(&sidebar_groups(&accounts, &folds)),
            [
                "  [folder.all_inboxes] 7",
                "user1@example.com +",
                "user2@example.com +"
            ]
        );
        // Items and labels remain populated on collapsed groups for view binding.
        let folded = sidebar_groups(&accounts, &folds);
        assert_eq!((folded[2].items.len(), folded[2].labels.len()), (2, 1));
        folds.set_account_open(AccountId(2), true);
        assert_eq!(
            shape(&sidebar_groups(&accounts, &folds))[3..],
            [
                "  [folder.role.inbox] 5",
                "  [folder.role.drafts]",
                "  Labels",
                "    Work -",
                "      Clients",
            ]
        );
        assert!(folds.account_open(&accounts, AccountId(2)));
        folds.unfold_all = true;
        assert!(folds.account_open(&accounts, AccountId(1)));
        // A single account defaults to expanded until collapsed by the user.
        let one = Folds::default();
        assert!(one.account_open(&accounts[..1], AccountId(1)));
    }

    #[test]
    fn a_level_the_server_didnt_list_is_keyed_by_its_path() {
        let entry = account(1, vec![folder(11, 1, "INBOX"), folder(12, 1, "Lists/rust")]);
        let groups = sidebar_groups(&[entry], &Folds::default());
        let lists = &groups[0].items[2];
        assert_eq!(lists.key, "level-1/Lists");
        assert_eq!((lists.place, lists.folder), (None, None));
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
        let loaded = model.loaded(read, overviews, |_| AccountStatus::default(), shown, place);
        assert!(!model.finish_read());
        loaded
    }

    #[test]
    fn the_first_read_goes_where_the_mailbox_starts_or_was_asked_to() {
        // Multiple accounts default to All Inboxes.
        let mut model = SidebarModel::default();
        let loaded = load(
            &mut model,
            vec![standard_overview(1), standard_overview(2)],
            None,
            None,
        );
        let loaded = loaded.unwrap();
        assert_eq!(loaded.selection, Selection::Go(Some(Place::Inboxes)));
        assert!(!loaded.compose && loaded.reveal.is_none());

        // Navigation and compose requests received before the first load replay on load.
        let mut model = SidebarModel::default();
        let to = Destination::Inbox {
            account: AccountId(2),
            message: Some(MessageId(7)),
        };
        assert_eq!(model.go_to(to, &[]), None);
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
            model.go_to(to, &loaded.accounts),
            Some((inbox(2), Some(MessageId(7))))
        );
        assert!(model.compose());

        // Missing requested destinations fall back to the default starting place.
        let mut model = SidebarModel::default();
        model.go_to(Destination::Place(Place::Folder(FolderId(99))), &[]);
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
                Some(sent)
            ),
            None
        );

        // Adding another folder preserves the current selection without refreshing the list.
        let mut more = standard_overview(1);
        more.folders.push(folder(15, 1, "Projects"));
        let loaded = load(&mut model, vec![more], Some(&shown), Some(sent)).unwrap();
        assert_eq!(loaded.selection, Selection::Keep);

        // Removing the selected folder resets selection to the default start place.
        let mut fewer = standard_overview(1);
        fewer.folders.truncate(1);
        let loaded = load(&mut model, vec![fewer], Some(&shown), Some(sent)).unwrap();
        assert_eq!(loaded.selection, Selection::Go(Some(inbox(1))));

        // Queued startup requests are cleared after the initial read.
        model.go_to(Destination::Place(Place::Folder(FolderId(11))), &shown);
        let loaded = load(&mut model, vec![standard_overview(1)], Some(&[]), None).unwrap();
        assert_eq!(loaded.selection, Selection::Go(Some(inbox(1))));
        assert!(!loaded.compose);
    }

    #[test]
    fn all_inboxes_reads_the_list_again_for_an_inbox_more() {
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
        let loaded = load(&mut model, three, Some(&shown), Some(Place::Inboxes)).unwrap();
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
        );
        assert_eq!(loaded, None, "the count shown stays");
        assert!(!model.finish_read());
        assert!(model.is_latest_count(AccountId(1), change));

        // A read started after the change picks up the new count.
        let loaded = load(&mut model, vec![overview], Some(&shown), None).unwrap();
        assert_eq!(loaded.accounts[0].drafts, 3);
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
    fn missing_events_outdates_the_counts_on_their_way() {
        let account = AccountId(1);
        let mut counts = DraftCounts::default();
        let change = counts.changed(account);
        // Missed events invalidate earlier per-account counts, while the subsequent
        // overview read remains current.
        counts.missed();
        let read = counts.clone();
        assert!(counts.read_is_latest(&read, account));
        assert!(!counts.is_latest(account, change));
        // Subsequent draft changes still supersede the overview read as usual.
        let change = counts.changed(account);
        assert!(counts.is_latest(account, change));
        assert!(!counts.read_is_latest(&read, account));
    }
}
