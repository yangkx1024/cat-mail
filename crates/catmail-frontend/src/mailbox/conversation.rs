//! What the reading pane shows of a conversation: the open message among the others.
//!
//! The engine returns every row of the conversation (`MailClient::conversation`). Shown
//! are its messages, once each: a copy in another folder is left out, and so is what was
//! thrown away or is still being written, unless that is where the open message is.

use std::collections::HashMap;

use catmail_core::{
    AccountId, ConversationMessage, Event, FolderId, FolderRole, MessageId, MessageSummary,
};

use crate::format;
use crate::i18n::Text;
use crate::mailbox::AccountEntry;

/// The messages of a conversation as the reader shows them, oldest first, one of them open.
#[derive(Debug, Clone, PartialEq)]
pub struct Conversation {
    messages: Vec<MessageSummary>,
    open: usize,
}

impl Conversation {
    /// Picks what to show of `all` (a conversation as the engine returned it) around the
    /// message `open`. `None` when `open` is not among them: it is gone.
    pub fn of(
        all: &[ConversationMessage],
        open: MessageId,
        accounts: &[AccountEntry],
    ) -> Option<Self> {
        let opened = &all.iter().find(|m| m.summary.id == open)?.summary;
        let at = opened.folder_id;
        let role_of = |m: &MessageSummary, folder: FolderId| {
            let account = AccountEntry::find(accounts, m.account_id)?;
            account.folders.get(folder)?.role
        };
        let role = |m: &MessageSummary| role_of(m, m.folder_id);
        // On Gmail a draft is in All Mail under the Drafts label, not in a place of its own.
        let draft = |m: &MessageSummary| {
            let mut shown_in = std::iter::once(m.folder_id).chain(m.labels.iter().copied());
            shown_in.any(|folder| role_of(m, folder) == Some(FolderRole::Drafts))
        };
        let among_drafts = draft(opened);
        let set_aside = |m: &MessageSummary| {
            let thrown_away = matches!(role(m), Some(FolderRole::Trash | FolderRole::Junk));
            (thrown_away && m.folder_id != at) || (draft(m) && !among_drafts)
        };
        // Of each message, the copy to show: the open one, else one that was kept, else
        // the one beside the open message.
        let rank = |m: &MessageSummary| (m.id != open, set_aside(m), m.folder_id != at);
        let mut copies: HashMap<&str, &MessageSummary> = HashMap::new();
        for m in all {
            if let Some(id) = m.message_id.as_deref() {
                let shown = copies.entry(id).or_insert(&m.summary);
                if rank(&m.summary) < rank(shown) {
                    *shown = &m.summary;
                }
            }
        }
        let shown = |m: &ConversationMessage| {
            let summary = &m.summary;
            let the_copy = (m.message_id.as_deref())
                .is_none_or(|id| copies.get(id).is_some_and(|shown| shown.id == summary.id));
            the_copy && !set_aside(summary)
        };
        let messages: Vec<MessageSummary> = (all.iter())
            .filter(|m| shown(m))
            .map(|m| m.summary.clone())
            .collect();
        let open = messages.iter().position(|m| m.id == open)?;
        Some(Self { messages, open })
    }

    /// The message that is open.
    pub fn open(&self) -> &MessageSummary {
        &self.messages[self.open]
    }

    /// The messages before the open one, oldest first.
    fn earlier(&self) -> &[MessageSummary] {
        &self.messages[..self.open]
    }

    /// The messages after the open one, oldest first.
    fn later(&self) -> &[MessageSummary] {
        &self.messages[self.open + 1..]
    }

    /// The messages listed on one side of the open one (after it if `later`, else before
    /// it), oldest first, once more were asked for `presses` times: those nearest to the
    /// open message, three at first and three more for each press.
    pub fn side(&self, later: bool, presses: usize) -> Side {
        let listed = LISTED_AT_ONCE.saturating_mul(presses.saturating_add(1));
        let all = if later { self.later() } else { self.earlier() };
        let more = all.len().saturating_sub(listed);
        let lines = if later {
            &all[..all.len() - more]
        } else {
            &all[more..]
        };
        Side::of(lines, more)
    }
}

/// How many messages are listed before the open one and after it, and how many more each
/// press of what [`more_label`] says lists: a long conversation doesn't push the open
/// message out of sight.
const LISTED_AT_ONCE: usize = 3;

/// The messages listed on one side of the open one, oldest first, and how many on that
/// side are not listed yet (those further from the open message).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Side {
    pub lines: Vec<Line>,
    pub more: usize,
}

impl Side {
    fn of(messages: &[MessageSummary], more: usize) -> Self {
        Self {
            lines: messages.iter().map(Line::of).collect(),
            more,
        }
    }
}

/// A message opened from the reader rather than from the list: the selected row's message
/// it was opened under, and the folder it was in. A reply in Sent has no row in the list of
/// INBOX, so what is open is kept apart from what is selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Opened {
    under: MessageId,
    id: MessageId,
    at: FolderId,
}

impl Opened {
    /// `message`, opened while the row of `under` is selected.
    pub fn new(under: MessageId, message: &MessageSummary) -> Self {
        Self {
            under,
            id: message.id,
            at: message.folder_id,
        }
    }

    /// Returns what is open once the row of `row` is selected in place of the row of
    /// `selected`, whose message that row now stands for (a newer message of its
    /// conversation arrived): what was open stays open, under the new row.
    pub fn under(opened: Option<Self>, selected: &MessageSummary, row: MessageId) -> Self {
        match opened {
            Some(opened) if opened.under == selected.id => Self {
                under: row,
                ..opened
            },
            _ => Self::new(row, selected),
        }
    }

    /// Returns the open message while `selected` is the selected row's: `opened` if it
    /// was opened under that row, else the row's own. Selecting another row opens that one.
    pub fn id(opened: Option<Self>, selected: MessageId) -> MessageId {
        match opened {
            Some(opened) if opened.under == selected => opened.id,
            _ => selected,
        }
    }

    /// Whether the reader shows the row's own message while `selected` is the selected
    /// row's, rather than another message of its conversation opened under it. What is
    /// offered for the row (acting on all it stands for, editing its draft) is offered for
    /// the open message only then.
    pub fn shows_row(opened: Option<Self>, selected: MessageId) -> bool {
        Self::id(opened, selected) == selected
    }

    /// Whether the message has left where it was opened, going by its conversation `all`
    /// as just read: deleted, or moved to another folder (Trash, an archive). It is then
    /// no longer open, as a row that leaves the list is no longer selected.
    pub fn left(&self, all: &[ConversationMessage]) -> bool {
        let row = all.iter().find(|m| m.summary.id == self.id);
        row.is_none_or(|m| m.summary.folder_id != self.at)
    }
}

/// One of a conversation's other messages, as a line to open it from.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub id: MessageId,
    /// Sender display name, or the address without one.
    pub sender: String,
    /// Unix timestamp of the Date header.
    pub date: Option<i64>,
    pub snippet: String,
}

impl Line {
    pub fn of(message: &MessageSummary) -> Self {
        Self {
            id: message.id,
            sender: format::sender(&message.from).to_owned(),
            date: message.date,
            snippet: message.snippet.clone().unwrap_or_default(),
        }
    }
}

/// What the control standing for the `count` messages a [`Side`] doesn't list says.
pub fn more_label(count: usize) -> Text {
    match count {
        1 => Text::key("reader.one_more_message"),
        _ => Text::key("reader.more_messages").arg("count", count),
    }
}

/// Whether a conversation of `account` has to be read again after `event` (`None`: events
/// were missed). Any of the account's folders changing can change it: a reply arriving in
/// another folder, a message of it deleted or read, two conversations brought together.
pub fn reads_again(event: Option<&Event>, account: AccountId) -> bool {
    match event {
        Some(Event::MessagesChanged { account: of, .. }) => *of == account,
        Some(_) => false,
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{folder, gmail_folder, message, standard};

    /// Message `id` of account 1 in `folder`, with the `Message-ID` `named`.
    fn row(id: i64, folder: i64, named: Option<&str>) -> ConversationMessage {
        ConversationMessage {
            summary: message(id, 1, folder),
            message_id: named.map(str::to_owned),
        }
    }

    /// The ids shown before the open one, the open one, and those after.
    fn shown(
        all: &[ConversationMessage],
        open: i64,
        accounts: &[AccountEntry],
    ) -> Option<(Vec<i64>, i64, Vec<i64>)> {
        let conversation = Conversation::of(all, MessageId(open), accounts)?;
        let ids = |messages: &[MessageSummary]| messages.iter().map(|m| m.id.0).collect();
        Some((
            ids(conversation.earlier()),
            conversation.open().id.0,
            ids(conversation.later()),
        ))
    }

    #[test]
    fn the_open_message_sits_among_the_others() {
        let accounts = [standard(1)];
        // INBOX is 11, Sent 12.
        let all = [
            row(1, 11, Some("a")),
            row(2, 12, Some("b")),
            row(3, 11, Some("c")),
            row(4, 11, None),
        ];
        assert_eq!(shown(&all, 3, &accounts), Some((vec![1, 2], 3, vec![4])));
        assert_eq!(shown(&all, 1, &accounts), Some((vec![], 1, vec![2, 3, 4])));
        assert_eq!(shown(&all, 2, &accounts), Some((vec![1], 2, vec![3, 4])));
        assert_eq!(shown(&all, 9, &accounts), None);
        assert_eq!(shown(&[], 1, &accounts), None);
    }

    #[test]
    fn each_side_lists_the_messages_nearest_to_the_open_one() {
        let accounts = [standard(1)];
        let all: Vec<_> = (1..=9).map(|id| row(id, 11, None)).collect();
        let sides = |open: i64, presses: usize| {
            let conversation = Conversation::of(&all, MessageId(open), &accounts).unwrap();
            let ids = |later: bool| {
                let side = conversation.side(later, presses);
                let ids: Vec<i64> = side.lines.iter().map(|l| l.id.0).collect();
                (ids, side.more)
            };
            (ids(false), ids(true))
        };
        assert_eq!(sides(5, 0), ((vec![2, 3, 4], 1), (vec![6, 7, 8], 1)));
        assert_eq!(sides(9, 0), ((vec![6, 7, 8], 5), (vec![], 0)));
        assert_eq!(sides(1, 0), ((vec![], 0), (vec![2, 3, 4], 5)));
        assert_eq!(sides(2, 0), ((vec![1], 0), (vec![3, 4, 5], 4)));
        // Each press lists three more, the oldest last before the open message and the
        // newest last after it, until all are.
        assert_eq!(sides(9, 1), ((vec![3, 4, 5, 6, 7, 8], 2), (vec![], 0)));
        assert_eq!(
            sides(9, 2),
            ((vec![1, 2, 3, 4, 5, 6, 7, 8], 0), (vec![], 0))
        );
        assert_eq!(sides(1, 1), ((vec![], 0), (vec![2, 3, 4, 5, 6, 7], 2)));
    }

    #[test]
    fn a_copy_is_shown_once() {
        let accounts = [standard(1)];
        // "a" is in INBOX (11) and in Archive (13); "b" in Sent (12) and in INBOX.
        let all = [
            row(1, 13, Some("a")),
            row(2, 11, Some("a")),
            row(3, 12, Some("b")),
            row(4, 11, Some("b")),
            row(5, 11, Some("c")),
        ];
        // Beside the open message's folder first.
        assert_eq!(shown(&all, 5, &accounts), Some((vec![2, 4], 5, vec![])));
        // The open one, whichever copy it is; with none beside it, the first.
        assert_eq!(shown(&all, 1, &accounts), Some((vec![], 1, vec![3, 5])));
        assert_eq!(shown(&all, 3, &accounts), Some((vec![1], 3, vec![5])));
        // Messages that name no ID are not each other's copies.
        let unnamed = [row(1, 11, None), row(2, 11, None)];
        assert_eq!(shown(&unnamed, 2, &accounts), Some((vec![1], 2, vec![])));
    }

    #[test]
    fn what_was_thrown_away_shows_only_where_it_is() {
        let mut entry = standard(1);
        let mut folders = crate::fixtures::standard_overview(1).folders;
        folders.extend([folder(15, 1, "Spam"), folder(16, 1, "Drafts")]);
        entry = AccountEntry::new(
            crate::fixtures::overview(1, folders),
            std::mem::take(&mut entry.status),
        );
        let accounts = [entry];
        // Trash is 14.
        let all = [
            row(1, 11, Some("a")),
            row(2, 14, Some("b")),
            row(3, 15, Some("c")),
            row(4, 16, Some("d")),
            row(5, 14, Some("e")),
            row(6, 12, Some("f")),
        ];
        assert_eq!(shown(&all, 1, &accounts), Some((vec![], 1, vec![6])));
        assert_eq!(shown(&all, 2, &accounts), Some((vec![1], 2, vec![5, 6])));
        assert_eq!(shown(&all, 3, &accounts), Some((vec![1], 3, vec![6])));
        // A copy in Trash doesn't stand for the one that was kept.
        let copied = [
            row(1, 14, Some("a")),
            row(2, 12, Some("a")),
            row(3, 11, Some("b")),
        ];
        assert_eq!(shown(&copied, 3, &accounts), Some((vec![2], 3, vec![])));
        // An account that is gone hides nothing.
        assert_eq!(shown(&all, 1, &[]), Some((vec![], 1, vec![2, 3, 4, 5, 6])));
    }

    #[test]
    fn on_gmail_trash_and_spam_are_the_places_set_aside() {
        let folders = vec![
            gmail_folder(1, 1, "INBOX"),
            gmail_folder(2, 1, "[Gmail]/All Mail"),
            gmail_folder(3, 1, "[Gmail]/Trash"),
        ];
        let accounts = [crate::fixtures::gmail(1, folders)];
        let all = [
            row(1, 2, Some("a")),
            row(2, 3, Some("b")),
            row(3, 2, Some("c")),
        ];
        assert_eq!(shown(&all, 3, &accounts), Some((vec![1], 3, vec![])));
        assert_eq!(shown(&all, 2, &accounts), Some((vec![1], 2, vec![3])));
    }

    #[test]
    fn on_gmail_a_draft_is_known_by_its_label() {
        let folders = vec![
            gmail_folder(1, 1, "INBOX"),
            gmail_folder(2, 1, "[Gmail]/All Mail"),
            gmail_folder(4, 1, "[Gmail]/Drafts"),
        ];
        let accounts = [crate::fixtures::gmail(1, folders)];
        // All in All Mail; the second is an unfinished reply.
        let mut reply = row(2, 2, Some("b"));
        reply.summary.labels = vec![FolderId(4)];
        let mut received = row(1, 2, Some("a"));
        received.summary.labels = vec![FolderId(1)];
        let all = [received, reply, row(3, 2, Some("c"))];
        assert_eq!(shown(&all, 1, &accounts), Some((vec![], 1, vec![3])));
        assert_eq!(shown(&all, 2, &accounts), Some((vec![1], 2, vec![3])));
    }

    #[test]
    fn a_message_opened_from_the_reader_stays_open_under_its_row_and_in_its_folder() {
        // Opened under the row of message 3: the answer in Sent (12).
        let all = [
            row(1, 11, Some("a")),
            row(2, 12, Some("b")),
            row(3, 11, Some("c")),
        ];
        let opened = Opened::new(MessageId(3), &all[1].summary);
        assert_eq!(Opened::id(Some(opened), MessageId(3)), MessageId(2));
        assert_eq!(Opened::id(Some(opened), MessageId(1)), MessageId(1));
        assert_eq!(Opened::id(None, MessageId(3)), MessageId(3));
        // The row's own message shows until another is opened under that row.
        assert!(!Opened::shows_row(Some(opened), MessageId(3)));
        assert!(Opened::shows_row(Some(opened), MessageId(1)));
        assert!(Opened::shows_row(None, MessageId(3)));

        assert!(!opened.left(&all));
        // Moved to Trash (14), then gone.
        let trashed = [all[0].clone(), row(2, 14, Some("b")), all[2].clone()];
        assert!(opened.left(&trashed));
        assert!(opened.left(&all[..1]));
    }

    #[test]
    fn what_is_open_stays_open_when_its_row_becomes_another() {
        let message = |id, folder| crate::fixtures::message(id, 1, folder);
        // The selected row's own message was open: it is now under the new row.
        let open = Opened::under(None, &message(2, 1), MessageId(4));
        assert_eq!(Opened::id(Some(open), MessageId(4)), MessageId(2));
        // A reply in Sent was open under it: still that reply.
        let reply = Opened::new(MessageId(2), &message(9, 5));
        let open = Opened::under(Some(reply), &message(2, 1), MessageId(4));
        assert_eq!(Opened::id(Some(open), MessageId(4)), MessageId(9));
        assert!(!open.left(&[row(9, 5, None)]));
    }

    #[test]
    fn a_conversation_is_read_again_when_its_account_changes() {
        let changed = |account| Event::MessagesChanged {
            account: AccountId(account),
            folder: FolderId(7),
        };
        assert!(reads_again(Some(&changed(1)), AccountId(1)));
        assert!(!reads_again(Some(&changed(2)), AccountId(1)));
        let drafts = Event::DraftsChanged {
            account: AccountId(1),
        };
        assert!(!reads_again(Some(&drafts), AccountId(1)));
        assert!(reads_again(None, AccountId(1)));
    }
}
