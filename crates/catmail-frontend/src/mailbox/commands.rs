//! Message commands shared across the reader toolbar, list header, and row hover actions.
//!
//! Defines available commands, label computation, applicability, confirmation prompts, and
//! failure messages for message operations.

use std::collections::HashSet;

use catmail_core::{
    AccountId, DeleteMode, DeleteOutcome, Flags, FolderId, MailClient, MessageId, MessageSummary,
    OpKind, OpStatus, PendingOp,
};

use crate::confirm::Confirm;
use crate::format;
use crate::i18n::Text;
use crate::mailbox::{AccountEntry, Source};
use crate::settings::sidebar::SidebarSettings;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageCommand {
    Archive,
    Delete,
    Move,
    ToggleRead,
    ToggleFlag,
}

impl MessageCommand {
    /// Commands that move or delete messages, in toolbar order.
    pub const PLACE: [MessageCommand; 3] = [Self::Archive, Self::Delete, Self::Move];
    pub const MARKS: [MessageCommand; 2] = [Self::ToggleRead, Self::ToggleFlag];

    /// Returns the button label for this command given the messages' common `flags`.
    /// Toggle commands show the action they will perform next.
    pub fn label(self, flags: Flags) -> Text {
        Text::key(match self {
            Self::Archive => "command.archive",
            Self::Delete => "command.delete",
            Self::Move => "command.move_to",
            Self::ToggleRead if flags.contains(Flags::SEEN) => "command.mark_unread",
            Self::ToggleRead => "command.mark_read",
            Self::ToggleFlag if flags.contains(Flags::FLAGGED) => "command.remove_flag",
            Self::ToggleFlag => "command.flag",
        })
    }
}

/// Returns the flags shared by every message in `messages`.
/// Toggles clear a flag when all messages have it, and set it otherwise.
pub fn common_flags<'a>(messages: impl IntoIterator<Item = &'a MessageSummary>) -> Flags {
    messages
        .into_iter()
        .map(|m| m.flags)
        .reduce(Flags::intersection)
        .unwrap_or_default()
}

/// Returns the single account ID shared by all `messages`, or `None` if empty or mixed.
/// Used to populate the "Move to" folder picker.
pub fn one_account<'a>(
    messages: impl IntoIterator<Item = &'a MessageSummary>,
) -> Option<AccountId> {
    let mut messages = messages.into_iter();
    let account = messages.next()?.account_id;
    messages.all(|m| m.account_id == account).then_some(account)
}

/// Applicability of message commands to a selection, used to enable toolbar buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Applies {
    /// Flags present on every selected message; toggles clear these flags.
    flags: Flags,
    /// True if archiving changes at least one selected message.
    archive: bool,
    /// True if all selected messages belong to one known account (enables "Move to").
    move_to: bool,
}

impl Applies {
    pub fn of<'a, I>(messages: I, accounts: &[AccountEntry]) -> Self
    where
        I: IntoIterator<Item = &'a MessageSummary>,
        I::IntoIter: Clone,
    {
        let messages = messages.into_iter();
        let archive = messages.clone().any(|m| can_archive(accounts, m));
        let move_to = one_account(messages.clone())
            .is_some_and(|a| AccountEntry::find(accounts, a).is_some());
        Self {
            flags: common_flags(messages),
            archive,
            move_to,
        }
    }

    /// Returns the flags common to all messages so toggles can pick labels and icons.
    pub fn flags(&self) -> Flags {
        self.flags
    }

    /// Returns whether `command` applies to the selection (buttons disable when false).
    pub fn enables(&self, command: MessageCommand) -> bool {
        match command {
            MessageCommand::Archive => self.archive,
            MessageCommand::Move => self.move_to,
            MessageCommand::Delete | MessageCommand::ToggleRead | MessageCommand::ToggleFlag => {
                true
            }
        }
    }
}

fn can_archive(accounts: &[AccountEntry], message: &MessageSummary) -> bool {
    AccountEntry::find(accounts, message.account_id).is_some_and(|e| e.folders.can_archive(message))
}

/// Engine operation requested by a [`Change`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    Archive,
    /// Move to `to` from the viewed folder ([`Source::shown_in`]).
    Move {
        shown_in: Option<FolderId>,
        to: FolderId,
    },
    Delete(DeleteMode),
    Flags {
        add: Flags,
        remove: Flags,
    },
    Labels {
        add: Vec<FolderId>,
        remove: Vec<FolderId>,
    },
    /// Block the message's senders and move it to Junk.
    Block,
}

/// Pending engine operation on a batch of messages, paired with its failure message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub ids: Vec<MessageId>,
    pub op: Op,
    failure_key: &'static str,
}

impl Change {
    fn new(ids: Vec<MessageId>, op: Op, one: &'static str, many: &'static str) -> Self {
        let failure_key = if ids.len() == 1 { one } else { many };
        Self {
            ids,
            op,
            failure_key,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn failure(&self) -> Text {
        Text::key(self.failure_key)
    }

    /// Returns whether this operation can remove messages from the current list.
    /// True for all operations except flag changes (removing a viewed Gmail label removes
    /// the message from that label's list).
    pub fn may_remove(&self) -> bool {
        !matches!(self.op, Op::Flags { .. })
    }

    /// Returns whether completing this operation clears the selection checkboxes, even if
    /// the message stays visible (for example, adding a label in Gmail All Mail).
    pub fn unchecks(&self) -> bool {
        matches!(
            self.op,
            Op::Archive | Op::Move { .. } | Op::Delete(_) | Op::Block
        )
    }

    pub async fn run(&self, client: &MailClient) -> catmail_core::Result<Vec<AccountId>> {
        let ids = self.ids.clone();
        match &self.op {
            Op::Archive => client.archive_messages(ids).await,
            &Op::Move { shown_in, to } => client.move_messages(ids, shown_in, to).await,
            &Op::Delete(mode) => client.delete_messages(ids, mode).await,
            &Op::Flags { add, remove } => client.set_flags(ids, add, remove).await,
            Op::Labels { add, remove } => {
                let (add, remove) = (add.clone(), remove.clone());
                client.label_messages(ids, add, remove).await
            }
            Op::Block => match ids.first() {
                Some(&id) => client.block_sender(id).await,
                None => Ok(catmail_core::ChangeReport::default()),
            },
        }
        .map(|change| change.accounts)
    }
}

/// Builds a flag toggle change: clears `flag` if all `messages` have it, or sets it on all.
pub fn toggled(messages: &[MessageSummary], flag: Flags) -> Change {
    let (add, remove) = if common_flags(messages).contains(flag) {
        (Flags::empty(), flag)
    } else {
        (flag, Flags::empty())
    };
    let ids = messages.iter().map(|m| m.id).collect();
    let op = Op::Flags { add, remove };
    Change::new(ids, op, "error.change_message", "error.change_messages")
}

/// Builds a change that marks a single message as read when opened.
pub fn mark_read(id: MessageId) -> Change {
    let op = Op::Flags {
        add: Flags::SEEN,
        remove: Flags::empty(),
    };
    Change {
        ids: vec![id],
        op,
        failure_key: "error.mark_read",
    }
}

/// Builds a change that blocks a message's senders and moves it to Junk.
pub fn block_sender(id: MessageId) -> Change {
    Change {
        ids: vec![id],
        op: Op::Block,
        failure_key: "error.block_sender",
    }
}

/// Collects the subset of `messages` that Archive can change (messages outside Archive,
/// or on Gmail, messages in INBOX).
pub fn archivable(messages: &[MessageSummary], accounts: &[AccountEntry]) -> Change {
    let ids = messages
        .iter()
        .filter(|m| can_archive(accounts, m))
        .map(|m| m.id)
        .collect();
    Change::new(
        ids,
        Op::Archive,
        "error.archive_message",
        "error.archive_messages",
    )
}

/// Resolves the shared account for `messages` and the folder they are viewed in: the one
/// `source` lists of that account, if they are all there. A message opened from another's
/// conversation need not be (a reply in Sent, read from the list of INBOX): it is then
/// looked at nowhere, as a search result is, and a move takes no label off it.
fn moving<'a>(
    messages: &[MessageSummary],
    accounts: &'a [AccountEntry],
    source: Option<&Source>,
    sidebar: &SidebarSettings,
) -> Option<(&'a AccountEntry, Option<FolderId>)> {
    let entry = AccountEntry::find(accounts, one_account(messages)?)?;
    let there = |m: &MessageSummary, folder| m.folder_id == folder || m.labels.contains(&folder);
    let shown_in = source
        .and_then(|s| s.shown_in(entry, sidebar))
        .filter(|&folder| messages.iter().all(|m| there(m, folder)));
    Some((entry, shown_in))
}

/// Collects the subset of `messages` (from a single account) that moving to `to` changes.
/// Returns an empty change if `messages` span multiple accounts.
pub fn movable(
    messages: &[MessageSummary],
    accounts: &[AccountEntry],
    source: Option<&Source>,
    to: FolderId,
    sidebar: &SidebarSettings,
) -> Change {
    let (ids, shown_in) = match moving(messages, accounts, source, sidebar) {
        Some((entry, shown_in)) => {
            let moved = messages
                .iter()
                .filter(|m| entry.folders.can_move(m.folder_id, shown_in, to))
                .map(|m| m.id)
                .collect();
            (moved, shown_in)
        }
        None => (Vec::new(), None),
    };
    let op = Op::Move { shown_in, to };
    Change::new(ids, op, "error.move_message", "error.move_messages")
}

/// Returns destination folders for "Move to" in
/// [`AccountFolders::paths`](crate::mailbox::folders::AccountFolders::paths) order.
/// Returns `None` if `messages` span multiple accounts or belong to an unknown account.
pub fn move_targets(
    messages: &[MessageSummary],
    accounts: &[AccountEntry],
    source: Option<&Source>,
    sidebar: &SidebarSettings,
) -> Option<Vec<(FolderId, Text)>> {
    let (entry, shown_in) = moving(messages, accounts, source, sidebar)?;
    let folders = &entry.folders;
    // Deduplicate source folders so "Select all" only checks each unique folder once.
    let from: HashSet<FolderId> = messages.iter().map(|m| m.folder_id).collect();
    let targets = folders
        .paths()
        .into_iter()
        .filter(|(folder, _)| {
            from.iter()
                .any(|&from| folders.can_move(from, shown_in, folder.id))
        })
        .map(|(folder, path)| (folder.id, path))
        .collect();
    Some(targets)
}

/// Builds a change that toggles `label` on `message`.
pub fn label_change(message: &MessageSummary, label: FolderId) -> Change {
    let (add, remove) = if message.labels.contains(&label) {
        (Vec::new(), vec![label])
    } else {
        (vec![label], Vec::new())
    };
    let op = Op::Labels { add, remove };
    Change {
        ids: vec![message.id],
        op,
        failure_key: "error.change_labels",
    }
}

/// Returns a case-insensitive substring predicate for filtering folder picker rows.
pub fn picker_filter(query: &str) -> impl Fn(&str) -> bool + use<> {
    let query = query.trim().to_lowercase();
    move |name| name.to_lowercase().contains(&query)
}

/// Returns the empty-state message for a folder or label picker (`any` indicates whether
/// items exist before filtering).
pub fn picker_empty_text(labels: bool, any: bool) -> Text {
    Text::key(match (labels, any) {
        (true, false) => "picker.no_labels",
        (true, true) => "picker.no_label_match",
        (false, _) => "picker.no_folder_match",
    })
}

/// Planned deletion ([`DeleteOutcome`]) and an optional permanent-deletion confirmation.
#[derive(Debug, PartialEq)]
pub struct Deletion {
    pub change: Change,
    /// Prompt shown once when any selected message will be permanently deleted.
    pub confirm: Option<Confirm>,
}

/// Plans a deletion for `messages`, skipping messages whose account is not in `accounts`.
pub fn deletion(messages: &[MessageSummary], accounts: &[AccountEntry]) -> Deletion {
    let (mut ids, mut for_good) = (Vec::new(), Vec::new());
    // Only allow permanent deletion without Trash when the user confirms; if Trash vanished
    // since the sidebar loaded, the engine rejects ToTrash safely.
    let mut mode = DeleteMode::ToTrash;
    for message in messages {
        let Some(entry) = AccountEntry::find(accounts, message.account_id) else {
            continue;
        };
        ids.push(message.id);
        let outcome = entry.folders.delete_outcome(message.folder_id);
        if outcome == DeleteOutcome::NoTrash {
            mode = DeleteMode::ByOutcome;
        }
        if outcome.is_permanent() {
            for_good.push(message);
        }
    }
    let confirm = match for_good[..] {
        [] => None,
        [message] => Some(Confirm {
            title: Text::key("command.delete_one_title")
                .arg("subject", format::subject(message.subject.as_deref())),
            description: Text::key("command.delete_one_desc"),
            action: Text::key("common.delete"),
        }),
        _ => Some(Confirm {
            title: Text::key("command.delete_many_title").arg("count", for_good.len()),
            description: Text::key("command.delete_many_desc"),
            action: Text::key("common.delete"),
        }),
    };
    Deletion {
        change: Change::new(
            ids,
            Op::Delete(mode),
            "error.delete_message",
            "error.delete_messages",
        ),
        confirm,
    }
}

/// Formats an error message explaining why the server rejected a pending operation.
pub fn refused_change(op: &PendingOp) -> Text {
    let subject = match &op.subject {
        Some(subject) => subject.into(),
        None => Text::key("command.refused.a_message"),
    };
    match op.status {
        OpStatus::Conflict => Text::key("command.refused.conflict").arg("subject", subject),
        _ => {
            let key = match op.kind {
                OpKind::Flags { .. } | OpKind::Label { .. } => "command.refused.change",
                OpKind::Move { .. } => "command.refused.move",
                OpKind::Delete => "command.refused.delete",
            };
            let base = Text::key(key).arg("subject", subject);
            match op.last_error.as_deref().map(str::trim) {
                Some(detail) if !detail.is_empty() => Text::key("command.refused.with_detail")
                    .arg("what", base)
                    .arg("detail", detail),
                _ => base,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use catmail_core::{FolderRole, UnifiedFolder};

    use super::*;
    use crate::fixtures::{account, folder, gmail, gmail_folder, message, standard};
    use crate::mailbox::{Place, Source};

    /// Account 1 has Trash (`standard(1)`), account 2 has no Trash, and account 3 is Gmail.
    fn accounts() -> Vec<AccountEntry> {
        let gmail = gmail(
            3,
            vec![
                gmail_folder(31, 3, "INBOX"),
                gmail_folder(32, 3, "All Mail"),
                gmail_folder(33, 3, "Trash"),
                gmail_folder(34, 3, "Work"),
                gmail_folder(35, 3, "Drafts"),
            ],
        );
        vec![standard(1), account(2, vec![folder(21, 2, "INBOX")]), gmail]
    }

    fn ids(change: &Change) -> Vec<i64> {
        change.ids.iter().map(|id| id.0).collect()
    }

    #[test]
    fn archive_takes_what_it_changes_and_says_what_failed() {
        let accounts = accounts();
        let mut in_inbox = message(3, 3, 32);
        in_inbox.labels = vec![FolderId(31)];
        let messages = [
            message(1, 1, 11), // Moves to Archive.
            message(2, 1, 13), // Already in Archive.
            message(4, 2, 21), // Account has no Archive folder.
            in_inbox,          // Removes INBOX label on Gmail.
            message(5, 3, 32), // Only in All Mail (nothing to archive).
            message(6, 9, 91), // Account not in `accounts`.
        ];
        let change = archivable(&messages, &accounts);
        assert_eq!(ids(&change), [1, 3]);
        assert_eq!(change.failure(), Text::key("error.archive_messages"));
        assert_eq!(
            archivable(&messages[..1], &accounts).failure(),
            Text::key("error.archive_message")
        );
        assert!(archivable(&messages[1..2], &accounts).is_empty());
        let applies = Applies::of(&messages[..2], &accounts);
        assert!(applies.enables(MessageCommand::Archive) && applies.enables(MessageCommand::Move));
        let applies = Applies::of(&messages[1..3], &accounts);
        assert!(!applies.enables(MessageCommand::Archive), "neither changes");
        assert!(!applies.enables(MessageCommand::Move), "of two accounts");
    }

    #[test]
    fn moving_on_gmail_takes_off_the_label_it_is_looked_at_in() {
        let accounts = accounts();
        let mut work = message(1, 3, 32);
        work.labels = vec![FolderId(34)];
        let messages = [work];
        let (inbox, work) = (FolderId(31), FolderId(34));
        // Viewed in Work, moved to INBOX: removes Work; in All Mail it only adds INBOX.
        let listed = Source::Place(Place::Folder(work));
        let change = movable(
            &messages,
            &accounts,
            Some(&listed),
            inbox,
            &SidebarSettings::default(),
        );
        assert_eq!(
            (ids(&change), change.failure()),
            (vec![1], Text::key("error.move_message"))
        );
        let to = inbox;
        assert_eq!(
            change.op,
            Op::Move {
                shown_in: Some(work),
                to
            }
        );
        assert!(change.unchecks() && change.may_remove());
        let targets = move_targets(
            &messages,
            &accounts,
            Some(&listed),
            &SidebarSettings::default(),
        )
        .unwrap();
        assert!(targets.iter().any(|(id, _)| *id == inbox));
        assert!(!targets.iter().any(|(id, _)| *id == work), "it is there");
        // Opened from a conversation read in INBOX, it isn't in INBOX itself: it can be
        // moved there, and no label comes off.
        let read_in = Source::Place(Place::Folder(inbox));
        let sidebar = SidebarSettings::default();
        let targets = move_targets(&messages, &accounts, Some(&read_in), &sidebar).unwrap();
        assert!(targets.iter().any(|(id, _)| *id == inbox));
        let change = movable(&messages, &accounts, Some(&read_in), inbox, &sidebar);
        assert_eq!(
            (ids(&change), &change.op),
            (vec![1], &Op::Move { shown_in: None, to })
        );
        // Search results span all folders, so no source label is removed.
        let search = Source::Search("lunch".into());
        let change = movable(
            &messages,
            &accounts,
            Some(&search),
            inbox,
            &SidebarSettings::default(),
        );
        assert_eq!(change.op, Op::Move { shown_in: None, to });
        // Messages from multiple accounts have no common move targets.
        let two = [message(1, 1, 11), message(2, 2, 21)];
        assert_eq!(
            move_targets(&two, &accounts, None, &SidebarSettings::default()),
            None
        );
        assert!(
            movable(
                &two,
                &accounts,
                None,
                FolderId(12),
                &SidebarSettings::default()
            )
            .is_empty()
        );
    }

    #[test]
    fn moving_another_clients_draft_on_gmail_takes_it_out_of_drafts() {
        let accounts = accounts();
        let (all_mail, work, drafts) = (FolderId(32), FolderId(34), FolderId(35));
        let mut draft = message(1, 3, 32);
        draft.labels = vec![drafts];
        let messages = [draft];
        let listed = Source::Place(Place::Drafts(AccountId(3)));
        let change = movable(
            &messages,
            &accounts,
            Some(&listed),
            work,
            &SidebarSettings::default(),
        );
        assert_eq!(
            change.op,
            Op::Move {
                shown_in: Some(drafts),
                to: work
            }
        );
        let targets = move_targets(
            &messages,
            &accounts,
            Some(&listed),
            &SidebarSettings::default(),
        )
        .unwrap();
        let offered = |to| targets.iter().any(|(id, _)| *id == to);
        assert!(offered(all_mail), "takes Drafts off");
        assert!(!offered(drafts), "it is there");
    }

    #[test]
    fn a_message_is_looked_at_where_the_list_shows_it() {
        let accounts = accounts();
        let (one, gmail) = (&accounts[0], &accounts[2]);
        #[rustfmt::skip]
        let cases = [
            (Source::Place(Place::Unified(UnifiedFolder::INBOX)), one, Some(11)),
            (Source::Place(Place::Unified(UnifiedFolder::INBOX)), gmail, Some(31)),
            (Source::Place(Place::Folder(FolderId(12))), one, Some(12)),
            // Folder belongs to a different account.
            (Source::Place(Place::Folder(FolderId(12))), gmail, None),
            (Source::Search("lunch".into()), one, None),
            (Source::Place(Place::Drafts(gmail.account.id)), gmail, Some(35)),
            (Source::Place(Place::Drafts(one.account.id)), gmail, None),
            (Source::Place(Place::UnifiedDrafts(None)), gmail, Some(35)),
            (Source::Place(Place::Outbox(gmail.account.id)), gmail, None),
        ];
        let sidebar = SidebarSettings::default();
        for (source, entry, expected) in cases {
            let shown_in = source.shown_in(entry, &sidebar);
            assert_eq!(
                shown_in,
                expected.map(FolderId),
                "{source:?} {:?}",
                entry.account.id
            );
        }
        let inbox = gmail.folders.with_role(FolderRole::Inbox).unwrap();
        let each =
            Source::Place(Place::Unified(UnifiedFolder::INBOX)).shown_in_each(&accounts, &sidebar);
        assert_eq!(each.get(&AccountId(3)), Some(&inbox.id));
        assert_eq!(each.len(), 3);
        assert!(
            Source::Search("lunch".into())
                .shown_in_each(&accounts, &sidebar)
                .is_empty()
        );
    }

    #[test]
    fn deleting_asks_first_for_what_goes_for_good() {
        let accounts = accounts();
        let delete = |messages: &[MessageSummary]| deletion(messages, &accounts);
        let to_trash = message(1, 1, 11);
        let mut from_trash = message(2, 1, 14);
        from_trash.subject = Some("Lunch".into());
        let no_trash = message(3, 2, 21);
        let one = delete(std::slice::from_ref(&to_trash));
        assert_eq!(one.change.op, Op::Delete(DeleteMode::ToTrash));
        assert_eq!(one.confirm, None);
        assert_eq!(one.change.failure(), Text::key("error.delete_message"));

        let two = delete(&[to_trash, from_trash.clone()]);
        assert_eq!(two.change.op, Op::Delete(DeleteMode::ToTrash));
        assert_eq!(
            two.confirm.unwrap().title,
            Text::key("command.delete_one_title").arg("subject", "Lunch")
        );
        assert_eq!(two.change.failure(), Text::key("error.delete_messages"));

        let for_good = delete(&[from_trash, no_trash, message(4, 9, 91)]);
        assert_eq!(ids(&for_good.change), [2, 3], "not of an account not shown");
        assert_eq!(for_good.change.op, Op::Delete(DeleteMode::ByOutcome));
        assert_eq!(
            for_good.confirm.unwrap().title,
            Text::key("command.delete_many_title").arg("count", 2usize)
        );
    }

    #[test]
    fn toggles_and_labels_say_what_they_change() {
        let mut read = message(1, 1, 11);
        read.flags = Flags::SEEN;
        let unread = message(2, 1, 11);
        let flags = |add, remove| Op::Flags { add, remove };
        let toggle = toggled(&[read.clone(), unread.clone()], Flags::SEEN);
        assert_eq!(toggle.op, flags(Flags::SEEN, Flags::empty()));
        assert_eq!(toggle.failure(), Text::key("error.change_messages"));
        // Flag changes never remove messages from the list or clear checkboxes.
        assert!(!toggle.may_remove() && !toggle.unchecks());
        let toggle = toggled(std::slice::from_ref(&read), Flags::SEEN);
        assert_eq!(toggle.op, flags(Flags::empty(), Flags::SEEN));
        assert_eq!(toggle.failure(), Text::key("error.change_message"));
        assert_eq!(
            mark_read(MessageId(2)).op,
            flags(Flags::SEEN, Flags::empty())
        );

        read.labels = vec![FolderId(34)];
        let off = label_change(&read, FolderId(34));
        let labels = |add, remove| Op::Labels { add, remove };
        assert_eq!(off.op, labels(vec![], vec![FolderId(34)]));
        let on = label_change(&read, FolderId(35));
        assert_eq!(on.op, labels(vec![FolderId(35)], vec![]));
        assert_eq!(on.failure(), Text::key("error.change_labels"));
        // Label changes may remove a message from a label view, but keep checkboxes selected.
        assert!(on.may_remove() && !on.unchecks());
    }

    #[test]
    fn toggles_name_what_they_do() {
        let both = Flags::SEEN | Flags::FLAGGED;
        assert_eq!(
            MessageCommand::ToggleRead.label(both),
            Text::key("command.mark_unread")
        );
        assert_eq!(
            MessageCommand::ToggleRead.label(Flags::empty()),
            Text::key("command.mark_read")
        );
        assert_eq!(
            MessageCommand::ToggleFlag.label(both),
            Text::key("command.remove_flag")
        );
        assert_eq!(
            MessageCommand::ToggleFlag.label(Flags::SEEN),
            Text::key("command.flag")
        );
    }

    #[test]
    fn the_picker_filters_by_name() {
        assert!(picker_filter(" invo ")("Clients / Invoices"));
        assert!(picker_filter("")("Inbox"));
        assert!(!picker_filter("sent")("Inbox"));
    }
}
