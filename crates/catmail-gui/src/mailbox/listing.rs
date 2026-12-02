//! What the list shows, which the mailbox's parts share: the rows of the place selected in
//! the sidebar ([`SelectedPlace`]) or of a search, read a page at a time and again after
//! the engine's events; the row selected, which the right pane shows, and the messages
//! checked; and the changes to messages, after which the selection moves on when the
//! selected one leaves ([`run_change`]). What a source lists, the reads and where the
//! selection goes after them are `catmail_frontend::mailbox::list`'s (`Listing`, `ListModel`);
//! here they are run and kept in nsh's signals, which the list (`list/`) draws.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use catmail_core::{
    AccountId, DraftSummary, FlagFilter, Flags, FolderId, MessageId, MessageSummary, OutboxEntry,
};
use catmail_frontend::mailbox::commands::Change;
use catmail_frontend::mailbox::list::{
    Fetch, ListModel, Listing, Loaded, Row, RowId, Rows, SEARCH_DELAY, SERVER_SEARCH_DELAY, Select,
    ServerSearch, Typed,
};
use catmail_frontend::mailbox::{Place, Source};
use nsh_core::element::ElementRef;
use nsh_core::geometry::Percentage;
use nsh_core::prelude::*;

use crate::accounts::with_accounts;
use crate::clock;
use crate::engine::client;
use crate::motion;
use crate::shell::Window;
use crate::toast::report;

/// The place selected in the sidebar: the list shows it, unless a search is typed.
#[derive(Clone, Default)]
pub struct SelectedPlace(pub Option<Place>);

/// The row the reading pane shows. Its index changes as rows come and go; it doesn't.
#[derive(Clone, Default)]
pub struct Selected(pub Option<RowId>);

/// The messages checked, for a command on them all: apart from the selected row, the one
/// the reader shows. Always among the rows.
#[derive(Clone, Default)]
pub struct Checked(pub HashSet<MessageId>);

/// A page is being read. Apart from the [`Listing`]: the rows don't change with it.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Loading(pub bool);

#[derive(Clone, Default)]
pub struct SearchText(pub String);

/// The name of each user label shown, of every account: a row shows those of its
/// message's labels.
#[derive(Clone, Default)]
pub struct LabelNames(pub HashMap<FolderId, String>);

/// The reads of the list, and the row `CATMAIL_GUI_OPEN` opens. Not reactive.
#[derive(Default)]
struct ListState {
    model: ListModel,
    /// `CATMAIL_GUI_OPEN` opened its row already.
    opened_from_env: bool,
}

#[derive(Clone, Default)]
struct State(Rc<RefCell<ListState>>);

fn state<T>(w: Window, f: impl FnOnce(&mut ListState) -> T) -> T {
    let state = w.local::<State>().with_untracked(|s| s.0.clone());
    f(&mut state.borrow_mut())
}

/// `f` with the reads, and the listing they are of. Untracked.
fn reads<T>(w: Window, f: impl FnOnce(&mut ListModel, &Listing) -> T) -> T {
    w.local::<Listing>()
        .with_untracked(|listing| state(w, |s| f(&mut s.model, listing)))
}

/// The list's element, which a new listing scrolls to its top. The list's view sets it.
#[derive(Clone, Default)]
pub struct ListRef(pub Option<ElementRef>);

/// Shows `source` from the top, or nothing.
pub fn show(w: Window, source: Option<Source>) {
    let (listing, fetch) = state(w, |s| s.model.show(source, FlagFilter::All));
    shown(w, listing, fetch);
}

/// Shows the source shown from the top again, only the messages `filter` takes.
pub fn filter(w: Window, filter: FlagFilter) {
    let (listing, fetch) = reads(w, |model, listing| {
        model.show(listing.source().cloned(), filter)
    });
    shown(w, listing, fetch);
}

/// `listing` is shown in place of the list's rows, with `fetch` its first read.
fn shown(w: Window, listing: Listing, fetch: Option<Fetch>) {
    if let Some(search) = state(w, |s| s.model.server_search(&listing)) {
        search_server(w, search);
    }
    w.local::<Listing>().set(listing);
    set_shown_in(w);
    w.local::<Selected>().set(Selected(None));
    w.local::<Checked>().set(Checked::default());
    if let Some(list) = w.local::<ListRef>().with_untracked(|r| r.0) {
        list.scroll_to_index(0, Percentage(0.0), px(0.0), false);
    }
    read(w, fetch);
}

/// Asks the servers once the local results showed for [`SERVER_SEARCH_DELAY`], and reads
/// the results again with what they found, if anything. Failures leave the local results
/// alone; they are only logged.
fn search_server(w: Window, search: ServerSearch) {
    w.spawn(async move {
        timer(SERVER_SEARCH_DELAY).await;
        if !state(w, |s| s.model.is_shown(&search)) {
            return;
        }
        // The engine logs what each server said; this is what kept it from asking.
        let found = match search.run(&client()).await {
            Ok(found) => found,
            Err(e) => {
                tracing::warn!(error = %e, "couldn't search the servers");
                return;
            }
        };
        read(
            w,
            reads(w, |model, listing| {
                model.found_on_server(&search, found, listing)
            }),
        );
    });
}

/// Reads the rows shown again (after the engine reported a change), keeping the selected
/// row selected; one more read follows one running (`ListModel::refresh`).
pub fn refresh(w: Window) {
    let fetch = reads(w, |model, listing| model.refresh(listing));
    read(w, fetch);
}

pub fn load_more(w: Window) {
    let fetch = reads(w, |model, listing| model.more(listing));
    read(w, fetch);
}

/// Runs `fetch`, if a read is to start, and shows what it brings.
fn read(w: Window, fetch: Option<Fetch>) {
    show_loading(w);
    let Some(fetch) = fetch else {
        return;
    };
    w.spawn(async move {
        let (rows, error) = match fetch.run(&client()).await {
            Ok(rows) => (Some(rows), None),
            Err(e) => (None, Some(e)),
        };
        let selected = w.local::<Selected>().with_untracked(|s| s.0);
        let loaded = w.local::<Checked>().with_untracked(|checked| {
            reads(w, |model, listing| {
                model.loaded(&fetch, rows, listing, selected, &checked.0)
            })
        });
        // Another source is shown.
        let Some(loaded) = loaded else {
            return;
        };
        show_loading(w);
        if let Some(e) = error {
            report(w, crate::shell::i18n::t_now("error.load_list"), e);
        }
        show_loaded(w, loaded);
    });
}

fn show_loading(w: Window) {
    let reading = Loading(state(w, |s| s.model.is_reading()));
    if w.local::<Loading>().get_untracked() != reading {
        w.local::<Loading>().set(reading);
    }
}

fn show_loaded(w: Window, loaded: Loaded) {
    if let Some(checked) = loaded.checked {
        w.local::<Checked>().set(Checked(checked));
    }
    let replaced = matches!(loaded.rows, Some(Rows::Replace(..)));
    if let Some(rows) = loaded.rows {
        if glides(w, &rows) {
            motion::glide_rows(w);
        }
        let calendar = untracked(move || clock::calendar(w));
        w.local::<Listing>()
            .update(|listing| rows.apply(listing, &calendar));
    }
    match loaded.select {
        Select::Keep => {}
        Select::Open(row) => open(w, row),
        Select::Clear => w.local::<Selected>().set(Selected(None)),
    }
    if replaced {
        open_from_env(w);
    }
    if loaded.again {
        refresh(w);
    }
}

/// Whether `rows` glide in: the rows shown read again, with messages come or gone (new
/// mail, one moved or deleted), rather than a source's first rows. Not while the list
/// switches its shape, either (`motion::still_rows`, from the list's `follow_selection`).
fn glides(w: Window, rows: &Rows) -> bool {
    matches!(rows, Rows::Replace(..)) && !w.local::<Listing>().with_untracked(Listing::is_empty)
}

/// For looking at the reading pane without a mouse (screenshots): the row
/// at index `CATMAIL_GUI_OPEN` of the first rows read opens.
fn open_from_env(w: Window) {
    if state(w, |s| std::mem::replace(&mut s.opened_from_env, true)) {
        return;
    }
    let row = std::env::var("CATMAIL_GUI_OPEN")
        .ok()
        .and_then(|ix| ix.parse::<usize>().ok())
        .and_then(|ix| {
            w.local::<Listing>()
                .with_untracked(|l| l.rows().get(ix).map(Row::id))
        });
    if row.is_some() {
        w.local::<Selected>().set(Selected(row));
    }
}

/// Selects and opens message `id` of the source shown: now if it is listed, or else once
/// the rows read from now on have it (it may have just arrived). Nothing happens if the
/// next of them doesn't, if another source is shown first, or if the user opens a row
/// meanwhile.
pub fn reveal(w: Window, id: MessageId) {
    let (row, again) = reads(w, |model, listing| model.reveal(id, listing));
    tracing::info!(message = %id, listed = row.is_some(), read_again = again,
        "revealing a message");
    if let Some(row) = row {
        open(w, row);
    }
    if again {
        refresh(w);
    }
}

/// The user opened `row` (or the list moved on to it from one the user moved): opening a
/// message marks it read, unless the settings say not to. Read again after a refresh, it
/// stays as it is.
pub fn open(w: Window, row: RowId) {
    // The user's choice wins over a notification clicked before.
    state(w, |s| s.model.opened());
    w.local::<Selected>().set(Selected(Some(row)));
    let RowId::Message(id) = row else {
        return;
    };
    if crate::shell::settings().mark_read_on_open
        && message(w, id).is_some_and(|m| !m.flags.contains(Flags::SEEN))
    {
        run_change(w, catmail_frontend::mailbox::commands::mark_read(id));
    }
}

/// The message listed with `id`. Tracked.
pub fn message(w: Window, id: MessageId) -> Option<MessageSummary> {
    w.local::<Listing>().with(|l| l.message(id).cloned())
}

/// The selected row's identity. Tracked.
pub fn selected_id(w: Window) -> Option<MessageId> {
    match w.local::<Selected>().with(|s| s.0) {
        Some(RowId::Message(id)) => Some(id),
        _ => None,
    }
}

/// The selected draft, as the list has it now. Tracked.
pub fn selected_draft(w: Window) -> Option<Rc<DraftSummary>> {
    selected_row(w, |row| match row {
        Row::Draft(draft) => Some(draft.clone()),
        _ => None,
    })
}

/// The selected outbox entry, as the list has it now. Tracked.
pub fn selected_outbox(w: Window) -> Option<OutboxEntry> {
    selected_row(w, |row| match row {
        Row::Outbox(entry) => Some(entry.clone()),
        _ => None,
    })
}

/// The row selected, as `pick` takes it. Tracked.
fn selected_row<T>(w: Window, pick: impl FnOnce(&Row) -> Option<T>) -> Option<T> {
    let id = w.local::<Selected>().with(|s| s.0)?;
    w.local::<Listing>().with(|l| l.row(id).and_then(pick))
}

/// The selected message, as the list has it now. Tracked.
pub fn selected_message(w: Window) -> Option<MessageSummary> {
    message(w, selected_id(w)?)
}

/// The messages checked, top to bottom. Tracked.
pub fn checked_messages(w: Window) -> Vec<MessageSummary> {
    w.local::<Checked>()
        .with(|c| w.local::<Listing>().with(|l| l.checked(&c.0)))
}

/// What a key acts on: the messages checked, or else the selected one.
pub fn keyed(w: Window) -> Vec<MessageSummary> {
    let selected = w.local::<Selected>().with_untracked(|s| s.0);
    w.local::<Checked>().with_untracked(|c| {
        w.local::<Listing>()
            .with_untracked(|l| l.keyed(&c.0, selected))
    })
}

/// Unchecks the messages moved or deleted: those still listed (on Gmail, one moved to a
/// label from All Mail) have been dealt with.
fn uncheck(w: Window, ids: &[MessageId]) {
    let checked = w.local::<Checked>();
    if checked.with_untracked(|c| ids.iter().any(|id| c.0.contains(id))) {
        checked.update(|c| c.0.retain(|id| !ids.contains(id)));
    }
}

/// What the list shows. Untracked.
pub fn source(w: Window) -> Option<Source> {
    w.local::<Listing>().with_untracked(|l| l.source().cloned())
}

/// `ids` are about to be moved or deleted: if the selected message is among them, the
/// next row is selected once it goes away. Returns the removal's number, for
/// [`removal_settled`].
fn expect_removal(w: Window, ids: &[MessageId]) -> Option<u64> {
    let selected = w.local::<Selected>().with_untracked(|s| s.0);
    state(w, |s| s.model.expect_removal(selected, ids))
}

/// The change behind `removal`, which may take the message out of the list, was made
/// locally (`made`), or failed: the rows are read again, and say whether it left.
fn removal_settled(w: Window, removal: u64, made: bool) {
    if state(w, |s| s.model.removal_settled(removal, made)) {
        refresh(w);
    }
}

/// Makes `change`. If it may take the messages out of the list and the selected one goes,
/// the next one is selected (`ListModel::expect_removal`); those dealt with are no longer
/// checked.
pub fn run_change(w: Window, change: Change) {
    if change.is_empty() {
        return;
    }
    if change.unchecks() {
        uncheck(w, &change.ids);
    }
    let removal = change
        .may_remove()
        .then(|| expect_removal(w, &change.ids))
        .flatten();
    w.spawn(async move {
        let result = change.run(&client()).await;
        if let Err(e) = &result {
            report(w, change.failure(), e);
        }
        if let Some(removal) = removal {
            removal_settled(w, removal, result.is_ok());
        }
    });
}

/// The accounts' user labels, by the name a row shows them by.
/// Also where each account's messages are looked at ([`ShownIn`]).
pub fn set_labels(w: Window) {
    let names: HashMap<_, _> = with_accounts(w, |accounts| {
        let labels = accounts
            .iter()
            .flat_map(|entry| entry.folders.user_labels());
        // A user's own names, untranslated.
        labels
            .map(|(id, name)| (id, crate::shell::i18n::text_now(&name)))
            .collect()
    });
    if w.local::<LabelNames>().with_untracked(|l| l.0 != names) {
        w.local::<LabelNames>().set(LabelNames(names));
    }
    set_shown_in(w);
}

/// Where the rows' messages are looked at, by account (`Source::shown_in_each`): the
/// label a row needn't name. Worked out once for the source and the accounts, not by
/// each row.
#[derive(Clone, Default, PartialEq)]
pub struct ShownIn(pub HashMap<AccountId, FolderId>);

fn set_shown_in(w: Window) {
    let source = source(w);
    let shown_in = match source {
        Some(source) => with_accounts(w, |a| source.shown_in_each(a)),
        None => HashMap::new(),
    };
    if w.local::<ShownIn>().with_untracked(|s| s.0 != shown_in) {
        w.local::<ShownIn>().set(ShownIn(shown_in));
    }
}

/// The search field changed: a pause in typing searches, or with nothing typed shows
/// the place selected again (`ListModel::paused`).
pub fn typed(w: Window, text: String) {
    w.local::<SearchText>().set(SearchText(text.clone()));
    let typed = state(w, |s| s.model.typed());
    w.spawn(async move {
        timer(SEARCH_DELAY).await;
        settle(w, typed, &text);
    });
}

/// The search field holds `text` since `typed`: its results, or with nothing typed the
/// place selected, unless shown already or another key came since.
pub fn settle(w: Window, typed: Typed, text: &str) {
    let place = w.local::<SelectedPlace>().with_untracked(|p| p.0);
    if let Some(source) = reads(w, |model, listing| {
        model.paused(typed, text, place, listing)
    }) {
        show(w, source);
    }
}

/// Leaving a search for a place: the place's rows, not the results.
pub fn clear_search(w: Window) -> Typed {
    let typed = state(w, |s| s.model.typed());
    w.local::<SearchText>().set(SearchText::default());
    typed
}

pub fn toggle_checked(w: Window, id: MessageId) {
    w.local::<Checked>().update(|c| {
        if !c.0.remove(&id) {
            c.0.insert(id);
        }
    });
}
