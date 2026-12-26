//! GUI state and async orchestration for the message list, shared across mailbox components.
//!
//! Delegates paging, day grouping, and selection logic to `catmail_frontend::mailbox::list`
//! (`Listing`, `ListModel`) and exposes reactive nsh window-local signals for views in `list/`:
//! - [`SelectedPlace`], [`Selected`], [`Checked`], [`CheckAnchor`], [`Loading`], [`SearchText`], [`LabelNames`], [`ShownIn`]
//! - [`run_change`]: executes message commands and advances selection when the active item leaves

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use catmail_core::{
    AccountId, DraftSummary, FlagFilter, Flags, FolderId, MessageId, MessageSummary, OutboxEntry,
};
use catmail_frontend::mailbox::commands::Change;
use catmail_frontend::mailbox::conversation::Opened;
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

/// Currently selected sidebar place; displayed when no search query is active.
#[derive(Clone, Default)]
pub struct SelectedPlace(pub Option<Place>);

/// Row currently shown in the detail pane, tracked by stable [`RowId`] across list updates.
#[derive(Clone, Default)]
pub struct Selected(pub Option<RowId>);

/// A message opened from the reader instead of the selected row's (`mailbox::opened` reads
/// and sets it). Here because opening a row ends it, whichever row that is.
#[derive(Clone, Copy, Default)]
pub struct FromReader(pub Option<Opened>);

/// Message IDs checked for bulk commands, independent of [`Selected`]. Always a subset of visible rows.
#[derive(Clone, Default)]
pub struct Checked(pub HashSet<MessageId>);

/// Anchor message for Shift-click range checking; reset when the source or filter changes.
#[derive(Clone, Copy, Default)]
pub struct CheckAnchor(pub Option<MessageId>);

/// Whether a list fetch is currently in flight (stored separately so [`Listing`] does not re-emit).
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Loading(pub bool);

#[derive(Clone, Default)]
pub struct SearchText(pub String);

/// Map of user label IDs to display names across all accounts, used when rendering row badges.
#[derive(Clone, Default)]
pub struct LabelNames(pub HashMap<FolderId, String>);

/// Non-reactive wrapper holding [`ListModel`] and startup auto-open state.
#[derive(Default)]
struct ListState {
    model: ListModel,
    /// Whether `CATMAIL_GUI_OPEN` has already been applied on the initial load.
    opened_from_env: bool,
}

#[derive(Clone, Default)]
struct State(Rc<RefCell<ListState>>);

fn state<T>(w: Window, f: impl FnOnce(&mut ListState) -> T) -> T {
    let state = w.local::<State>().with_untracked(|s| s.0.clone());
    f(&mut state.borrow_mut())
}

/// Runs `f` with mutable access to `ListModel` and untracked access to the current [`Listing`].
fn reads<T>(w: Window, f: impl FnOnce(&mut ListModel, &Listing) -> T) -> T {
    w.local::<Listing>()
        .with_untracked(|listing| state(w, |s| f(&mut s.model, listing)))
}

/// Reference to the virtual list element so new listings can scroll back to the top.
#[derive(Clone, Default)]
pub struct ListRef(pub Option<ElementRef>);

/// Replaces the list with `source` starting at the top, or clears it when `None`.
pub fn show(w: Window, source: Option<Source>) {
    let (listing, fetch) = state(w, |s| s.model.show(source, FlagFilter::All));
    shown(w, listing, fetch);
}

/// Lists a row for each conversation (`on`) or for each message from now on, starting
/// with the list that is shown: read again from the top when this changes.
pub fn group_conversations(w: Window, on: bool) {
    if !state(w, |s| s.model.group_conversations(on)) {
        return;
    }
    filter(w, w.local::<Listing>().with_untracked(Listing::filter));
}

/// Reloads the current source from the top, keeping only messages matching `filter`.
pub fn filter(w: Window, filter: FlagFilter) {
    let (listing, fetch) = reads(w, |model, listing| {
        model.show(listing.source().cloned(), filter)
    });
    shown(w, listing, fetch);
}

/// Installs `listing` in window signals, resets selection and scroll position, and runs the initial `fetch`.
fn shown(w: Window, listing: Listing, fetch: Option<Fetch>) {
    if let Some(search) = state(w, |s| s.model.server_search(&listing)) {
        search_server(w, search);
    }
    w.local::<Listing>().set(listing);
    set_shown_in(w);
    w.local::<Selected>().set(Selected(None));
    w.local::<Checked>().set(Checked::default());
    w.local::<CheckAnchor>().set(CheckAnchor(None));
    if let Some(list) = w.kept::<ListRef>().with(|r| r.0) {
        list.scroll_to_index(0, Percentage(0.0), px(0.0), false);
    }
    read(w, fetch);
}

/// Runs `search` on IMAP servers after [`SERVER_SEARCH_DELAY`] and merges hits into the list. Logs failures without disturbing local results.
fn search_server(w: Window, search: ServerSearch) {
    w.spawn(async move {
        timer(SERVER_SEARCH_DELAY).await;
        if !state(w, |s| s.model.is_shown(&search)) {
            return;
        }
        // Individual server errors are logged by the engine; this catches setup failures.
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

/// Reloads the visible rows after an engine event while preserving selection (`ListModel::refresh`).
pub fn refresh(w: Window) {
    let fetch = reads(w, |model, listing| model.refresh(listing));
    read(w, fetch);
}

pub fn load_more(w: Window) {
    let fetch = reads(w, |model, listing| model.more(listing));
    read(w, fetch);
}

/// Executes `fetch` asynchronously if present and applies the resulting rows and selection state.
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
        // Discard stale results because the active source changed while fetching.
        let Some(loaded) = loaded else {
            return;
        };
        show_loading(w);
        if let Some(e) = error {
            report(w, crate::shell::i18n::key("error.load_list"), e);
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
    select(w, loaded.select);
    if replaced {
        open_from_env(w);
    }
    if loaded.again {
        refresh(w);
    }
}

/// Makes the change to the selection that the list's model asks for.
fn select(w: Window, select: Select) {
    match select {
        Select::Keep => {}
        Select::Open(row) => open(w, row),
        Select::OpenUnder(row, id) => open_under(w, row, id),
        Select::Follow(row) => follow(w, row),
        Select::Clear => w.local::<Selected>().set(Selected(None)),
    }
}

/// Selects `row` and opens `id`, one of the other messages it stands for, as the reader
/// does from a conversation's lines.
fn open_under(w: Window, row: RowId, id: MessageId) {
    let (RowId::Message(under), Some(message)) = (row, untracked(|| message(w, id))) else {
        return open(w, row);
    };
    state(w, |s| s.model.opened());
    open_from_reader(w, under, &message);
    w.local::<Selected>().set(Selected(Some(row)));
}

/// Opens `message` in the reader as one of those the row of `under` stands for or leads
/// to, in place of the row's own, marking it read as opening a row does.
pub fn open_from_reader(w: Window, under: MessageId, message: &MessageSummary) {
    w.local::<FromReader>()
        .set(FromReader(Some(Opened::new(under, message))));
    mark_read_on_open(w, message);
}

/// Selects `row`, which now stands for the selected row's message (a newer message of
/// its conversation arrived), keeping open what is open.
fn follow(w: Window, row: RowId) {
    let selected = untracked(|| selected_id(w).and_then(|id| message(w, id)));
    if let (RowId::Message(under), Some(selected)) = (row, selected) {
        let from_reader = w.local::<FromReader>();
        let open = Opened::under(from_reader.get_untracked().0, &selected, under);
        from_reader.set(FromReader(Some(open)));
    }
    w.local::<Selected>().set(Selected(Some(row)));
}

/// Returns `true` when `rows` replaces a non-empty listing so incremental changes animate (`motion::still_rows` suppresses this during pane transitions).
fn glides(w: Window, rows: &Rows) -> bool {
    matches!(rows, Rows::Replace(..)) && !w.local::<Listing>().with_untracked(Listing::is_empty)
}

/// Selects the row index given by `CATMAIL_GUI_OPEN` once after the initial load (for headless screenshots).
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

/// Opens `id` immediately if already listed, or queues a reveal for the next reload; cancels if missing, source changes, or the user selects another row.
pub fn reveal(w: Window, id: MessageId) {
    let (found, again) = reads(w, |model, listing| model.reveal(id, listing));
    tracing::info!(message = %id, listed = found.is_some(), read_again = again,
        "revealing a message");
    if let Some(found) = found {
        select(w, found);
    }
    if again {
        refresh(w);
    }
}

/// Selects `row` and marks unread messages as read when `mark_read_on_open` is enabled.
pub fn open(w: Window, row: RowId) {
    // Clear any pending notification reveal once the user explicitly opens a row.
    state(w, |s| s.model.opened());
    // The row's own message, also when the row was selected already and the reader had gone
    // on to another message of its conversation.
    if w.local::<FromReader>().with_untracked(|f| f.0.is_some()) {
        w.local::<FromReader>().set(FromReader(None));
    }
    w.local::<Selected>().set(Selected(Some(row)));
    let RowId::Message(id) = row else {
        return;
    };
    if let Some(message) = untracked(|| message(w, id)) {
        mark_read_on_open(w, &message);
    }
}

/// Marks `message`, which was just opened, as read if it isn't and `mark_read_on_open` is
/// enabled.
pub fn mark_read_on_open(w: Window, message: &MessageSummary) {
    if crate::shell::settings().mark_read_on_open && !message.flags.contains(Flags::SEEN) {
        run_change(
            w,
            catmail_frontend::mailbox::commands::mark_read(message.id),
        );
    }
}

/// Returns the listed summary for `id` (reactive).
pub fn message(w: Window, id: MessageId) -> Option<MessageSummary> {
    w.local::<Listing>().with(|l| l.message(id).cloned())
}

/// Returns the selected message ID, if a message row is selected (reactive).
pub fn selected_id(w: Window) -> Option<MessageId> {
    match w.local::<Selected>().with(|s| s.0) {
        Some(RowId::Message(id)) => Some(id),
        _ => None,
    }
}

/// Returns the selected draft summary, if a draft row is selected (reactive).
pub fn selected_draft(w: Window) -> Option<Rc<DraftSummary>> {
    selected_row(w, |row| match row {
        Row::Draft(draft) => Some(draft.clone()),
        _ => None,
    })
}

/// Returns the selected outbox entry, if an outbox row is selected (reactive).
pub fn selected_outbox(w: Window) -> Option<OutboxEntry> {
    selected_row(w, |row| match row {
        Row::Outbox(entry) => Some(entry.clone()),
        _ => None,
    })
}

/// Maps the currently selected [`Row`] with `pick` (reactive).
fn selected_row<T>(w: Window, pick: impl FnOnce(&Row) -> Option<T>) -> Option<T> {
    let id = w.local::<Selected>().with(|s| s.0)?;
    w.local::<Listing>().with(|l| l.row(id).and_then(pick))
}

/// Returns checked messages in list order (reactive).
pub fn checked_messages(w: Window) -> Vec<MessageSummary> {
    w.local::<Checked>()
        .with(|c| w.local::<Listing>().with(|l| l.checked(&c.0)))
}

/// Returns the messages a drag of the row `id` carries: the checked messages when it is one
/// of them, otherwise that message alone.
pub fn dragged(w: Window, id: MessageId) -> Vec<MessageSummary> {
    // Tracked: what follows the pointer names them, and follows the checks.
    w.local::<Checked>()
        .with(|c| w.local::<Listing>().with(|l| l.dragged(id, &c.0)))
}

/// Removes `ids` from [`Checked`] after move or delete actions (important on Gmail where moved messages may remain in All Mail).
fn uncheck(w: Window, ids: &[MessageId]) {
    let checked = w.local::<Checked>();
    if checked.with_untracked(|c| ids.iter().any(|id| c.0.contains(id))) {
        checked.update(|c| c.0.retain(|id| !ids.contains(id)));
    }
}

/// Returns the place selected in the sidebar without subscribing to signal updates.
pub fn selected_place(w: Window) -> Option<Place> {
    w.local::<SelectedPlace>().with_untracked(|p| p.0.clone())
}

/// Returns the current list [`Source`] without subscribing to signal updates.
pub fn source(w: Window) -> Option<Source> {
    w.local::<Listing>().with_untracked(|l| l.source().cloned())
}

/// Records an upcoming move/delete of `ids` so the next row is selected if the active row leaves; returns a token for [`removal_settled`].
fn expect_removal(w: Window, ids: &[MessageId]) -> Option<u64> {
    let selected = w.local::<Selected>().with_untracked(|s| s.0);
    state(w, |s| s.model.expect_removal(selected, ids))
}

/// Finalizes a tracked removal token and triggers a list refresh when the model expects the row to move.
fn removal_settled(w: Window, removal: u64, made: bool) {
    if state(w, |s| s.model.removal_settled(removal, made)) {
        refresh(w);
    }
}

/// Executes `change`, unchecking affected messages and advancing selection if the active message is removed.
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

/// Rebuilds [`LabelNames`] across all accounts and updates [`ShownIn`].
pub fn set_labels(w: Window) {
    let names: HashMap<_, _> = with_accounts(w, |accounts| {
        let labels = accounts
            .iter()
            .flat_map(|entry| entry.folders.user_labels());
        labels.collect()
    });
    if w.local::<LabelNames>().with_untracked(|l| l.0 != names) {
        w.local::<LabelNames>().set(LabelNames(names));
    }
    set_shown_in(w);
}

/// Per-account folder currently viewed (`Source::shown_in_each`), omitted from row label badges. Computed once per source/account change.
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

/// Updates [`SearchText`] and schedules a debounced search (or restores [`SelectedPlace`] when cleared).
pub fn typed(w: Window, text: String) {
    w.local::<SearchText>().set(SearchText(text.clone()));
    let typed = state(w, |s| s.model.typed());
    w.spawn(async move {
        timer(SEARCH_DELAY).await;
        settle(w, typed, &text);
    });
}

/// Applies `text` if no newer keystroke arrived since `typed` (`ListModel::paused`).
pub fn settle(w: Window, typed: Typed, text: &str) {
    let place = selected_place(w);
    if let Some(source) = reads(w, |model, listing| {
        model.paused(typed, text, place, listing)
    }) {
        show(w, source);
    }
}

/// Clears [`SearchText`] and invalidates pending search timers before switching back to a place.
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
    w.local::<CheckAnchor>().set(CheckAnchor(Some(id)));
}

/// Checks every currently visible message (the same set as the header checkbox) and
/// anchors the next Shift-click range at the first row.
pub fn select_all_messages(w: Window) {
    let ids: Vec<MessageId> = w
        .local::<Listing>()
        .with_untracked(|l| l.visible_messages().map(|m| m.id).collect());
    let anchor = ids.first().copied();
    w.local::<Checked>().set(Checked(ids.into_iter().collect()));
    w.local::<CheckAnchor>().set(CheckAnchor(anchor));
}

/// Clears checked messages and the Shift-click anchor.
pub fn clear_checked(w: Window) {
    w.local::<Checked>().set(Checked::default());
    w.local::<CheckAnchor>().set(CheckAnchor(None));
}

/// Checks every visible message from the anchor through `target`, inclusive. With no live
/// anchor (for example the first Shift-click), checks `target` and anchors there.
pub fn select_range_to(w: Window, target: MessageId) {
    let anchor = w.local::<CheckAnchor>().with_untracked(|a| a.0);
    let range = anchor.and_then(|from| {
        w.local::<Listing>()
            .with_untracked(|l| l.visible_messages_between(from, target))
    });
    match range {
        Some(ids) => w.local::<Checked>().update(|c| {
            c.0.extend(ids);
        }),
        None => {
            w.local::<Checked>().update(|c| {
                c.0.insert(target);
            });
            w.local::<CheckAnchor>().set(CheckAnchor(Some(target)));
        }
    }
}
