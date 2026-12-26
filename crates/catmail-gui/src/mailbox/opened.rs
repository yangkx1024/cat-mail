//! The message the reading pane has open, and its conversation.
//!
//! The open message is the selected row's, until another message of its conversation is
//! opened from the reader (`catmail_frontend`'s `Opened` has the rule). What acts on "this
//! message" (the reader's toolbar, the shortcuts, reply and forward) asks here, not the
//! list.

use std::cell::RefCell;
use std::rc::Rc;

use catmail_core::{ConversationMessage, Event, MessageId, MessageSummary};
use catmail_frontend::coalesce::Coalesce;
use catmail_frontend::composer::ComposeFrom;
use catmail_frontend::mailbox::conversation::{self, Conversation, Opened};
use nsh_core::prelude::*;

use crate::accounts::Accounts;
use crate::engine::client;
use crate::mailbox::listing::{self, FromReader};
use crate::shell::Window;

/// The open message's conversation as last read: every row of it. What is shown of it
/// follows from this, the open message and the accounts' folders ([`conversation()`]).
#[derive(Clone, Default)]
struct Read(Vec<ConversationMessage>);

#[derive(Clone, Default)]
struct Reads(Rc<RefCell<Coalesce>>);

/// Returns the open message's ID (reactive).
pub fn id(w: Window) -> Option<MessageId> {
    let selected = listing::selected_id(w)?;
    Some(Opened::id(w.local::<FromReader>().get().0, selected))
}

/// Returns what is shown of the open message's conversation, once it has been read
/// (reactive; worth a memo where it is read).
pub fn conversation(w: Window) -> Option<Conversation> {
    let id = id(w)?;
    let accounts = w.local::<Accounts>();
    accounts.with(|a| {
        w.local::<Read>()
            .with(|all| Conversation::of(&all.0, id, a.list()))
    })
}

/// Returns the open message's summary (reactive): the list's when it has the row, else the
/// conversation's.
pub fn message(w: Window) -> Option<MessageSummary> {
    let id = id(w)?;
    listing::message(w, id).or_else(|| read_message(w, id))
}

/// Returns the summary of `id` in the conversation as last read (reactive).
fn read_message(w: Window, id: MessageId) -> Option<MessageSummary> {
    w.local::<Read>().with(|all| {
        let message = all.0.iter().find(|m| m.summary.id == id);
        message.map(|m| m.summary.clone())
    })
}

/// Whether the reader shows the selected row's own message (reactive), rather than
/// another one of its conversation.
fn shows_row(w: Window) -> bool {
    let opened = w.local::<FromReader>().get().0;
    listing::selected_id(w).is_some_and(|selected| Opened::shows_row(opened, selected))
}

/// Returns what editing the open message opens (reactive): the selected row's draft,
/// while the reader shows that row's own message.
pub fn edits(w: Window) -> Option<ComposeFrom> {
    listing::edits_selected(w).filter(|_| shows_row(w))
}

/// Returns what the reader's commands act on (reactive): the open message, which is all
/// the selected row stands for while the reader shows the row's own message. In a list by
/// conversation that is the conversation's messages there; one of them opened from the
/// reader is acted on alone.
pub fn acted_on(w: Window) -> Vec<MessageSummary> {
    let Some(open) = message(w) else {
        return Vec::new();
    };
    // A row of a search has the message alone, and the list may not have read the row yet.
    let row = if shows_row(w) {
        listing::selected_messages(w)
    } else {
        Vec::new()
    };
    if row.is_empty() { vec![open] } else { row }
}

/// Returns the target messages for keyboard shortcuts: the checked rows, else what the
/// reader's commands act on.
pub fn keyed(w: Window) -> Vec<MessageSummary> {
    untracked(|| {
        let checked = listing::checked_messages(w);
        if checked.is_empty() {
            return acted_on(w);
        }
        checked
    })
}

/// Opens `id`, a message of the open one's conversation, in the reader, leaving the list's
/// selection where it is.
pub fn open(w: Window, id: MessageId) {
    let Some(under) = untracked(|| listing::selected_id(w)) else {
        return;
    };
    let Some(message) = untracked(|| read_message(w, id)) else {
        return;
    };
    listing::open_from_reader(w, under, &message);
}

/// Reads the open message's conversation again, one read at a time.
pub fn read(w: Window) {
    let Some(open) = untracked(|| id(w)) else {
        return;
    };
    let reads = w.local::<Reads>().with_untracked(|r| r.0.clone());
    if !reads.borrow_mut().start() {
        return;
    }
    w.spawn(async move {
        let all = client().conversation(open).await;
        let again = reads.borrow_mut().finish();
        // Another message was opened meanwhile: its own read follows.
        if again || untracked(|| id(w)) != Some(open) {
            return read(w);
        }
        let all = match all {
            Ok(all) => all,
            Err(e) => {
                tracing::warn!(message = %open, error = %e, "couldn't read the conversation");
                return;
            }
        };
        // Back to the selected message, which is read in its turn.
        let from_reader = w.local::<FromReader>();
        if from_reader.get_untracked().0.is_some_and(|o| o.left(&all)) {
            from_reader.set(FromReader(None));
        }
        // Most reads during a sync find what was there.
        let read = w.local::<Read>();
        if read.with_untracked(|was| was.0 != all) {
            read.set(Read(all));
        }
    });
}

/// Reads the conversation again if `event` may have changed it (`None`: events were
/// missed).
pub fn on_event(w: Window, event: Option<&Event>) {
    if !matches!(event, Some(Event::MessagesChanged { .. }) | None) {
        return;
    }
    let account = untracked(|| message(w)).map(|m| m.account_id);
    if account.is_some_and(|account| conversation::reads_again(event, account)) {
        read(w);
    }
}
