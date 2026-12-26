//! Message list data model and async read orchestration:
//!
//! - [`Listing`]: rows, flag filter, day-grouped layout, and stable line keys
//! - [`ListModel`]: coalesced reads, stale-fetch rejection, pagination, and selection updates

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use catmail_core::{
    FlagFilter, ListFilter, MailClient, MessageCursor, MessageId, MessageSummary, SearchQuery,
};
use jiff::civil::Date;

use super::selection::{Removal, Reveal, Select};
use super::{Days, PAGE, Row, RowId, fetch, stood_for};
use crate::coalesce::Coalesce;
use crate::format::Calendar;
use crate::i18n::Text;
use crate::mailbox::{Place, Source};

/// Current list state: filtered rows grouped by day and flattened into layout lines.
/// Lines index into `rows` and `days` so appending a page only appends lines.
#[derive(Debug, Clone, Default)]
pub struct Listing {
    source: Option<Source>,
    filter: FlagFilter,
    rows: Vec<Row>,
    /// Time zone and current day used to compute day headings.
    calendar: Option<Calendar>,
    days: Days,
    lines: Vec<LineAt>,
    has_more: bool,
}

/// Index into either `days` or `rows` for a rendered list item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineAt {
    Day(usize),
    Row(usize),
}

/// Rendered list item: either a day section header or a row.
#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    Day(Text),
    Row(Row),
}

/// Stable identifier for a list line across reloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LineKey {
    /// Day heading keyed by date (`None` for undated rows) and 0-based run index.
    /// Including the run index keeps keys unique if out-of-order dates split a day.
    Day(Option<Date>, usize),
    Row(RowId),
}

impl Listing {
    pub fn new(source: Option<Source>) -> Self {
        Self {
            source,
            ..Self::default()
        }
    }

    pub fn source(&self) -> Option<&Source> {
        self.source.as_ref()
    }

    /// Returns the active flag filter. Messages already shown stay visible across
    /// refreshes even after their flags change, until the filter or source changes.
    pub fn filter(&self) -> FlagFilter {
        self.filter
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn messages(&self) -> impl Iterator<Item = &MessageSummary> {
        self.rows.iter().filter_map(Row::message)
    }

    /// Returns messages currently visible as lines.
    pub fn visible_messages(&self) -> impl Iterator<Item = &MessageSummary> {
        self.lines.iter().filter_map(|line| match *line {
            LineAt::Row(ix) => self.rows[ix].message(),
            LineAt::Day(_) => None,
        })
    }

    pub fn row(&self, id: RowId) -> Option<&Row> {
        self.rows.iter().find(|row| row.id() == id)
    }

    /// Returns the listed message `id`: a row's own, or one of those it stands for.
    pub fn message(&self, id: MessageId) -> Option<&MessageSummary> {
        self.messages()
            .flat_map(MessageSummary::whole)
            .find(|m| m.id == id)
    }

    /// Returns the visible row message IDs from `from` through `to` inclusive, top to
    /// bottom. Returns `None` when either message is not currently a visible line.
    pub fn visible_messages_between(
        &self,
        from: MessageId,
        to: MessageId,
    ) -> Option<Vec<MessageId>> {
        let visible: Vec<MessageId> = self.visible_messages().map(|m| m.id).collect();
        let a = visible.iter().position(|&id| id == from)?;
        let b = visible.iter().position(|&id| id == to)?;
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        Some(visible[lo..=hi].to_vec())
    }

    /// Returns the messages of the checked rows in list order (top to bottom): of a row
    /// that stands for a conversation, all it stands for.
    pub fn checked(&self, checked: &HashSet<MessageId>) -> Vec<MessageSummary> {
        if checked.is_empty() {
            return Vec::new();
        }
        let checked = self.messages().filter(|m| checked.contains(&m.id));
        checked.flat_map(stood_for).collect()
    }

    /// Returns the messages a drag of the row `row` carries: those of every checked row
    /// when `row` is one of them, otherwise those `row` alone stands for.
    pub fn dragged(&self, row: MessageId, checked: &HashSet<MessageId>) -> Vec<MessageSummary> {
        if checked.contains(&row) {
            return self.checked(checked);
        }
        let row = self.messages().find(|m| m.id == row);
        row.map(stood_for).unwrap_or_default()
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn line(&self, ix: usize) -> Option<Line> {
        Some(match *self.lines.get(ix)? {
            LineAt::Day(day) => Line::Day(self.days.get(day)?.label.clone()),
            LineAt::Row(row) => Line::Row(self.rows[row].clone()),
        })
    }

    /// Returns stable line keys in display order (top to bottom).
    pub fn keys(&self) -> Vec<LineKey> {
        let mut runs: HashMap<Option<Date>, usize> = HashMap::new();
        let key = |line: &LineAt| match *line {
            LineAt::Day(ix) => {
                let day = self.days.get(ix).and_then(|d| d.day);
                let run = runs.entry(day).or_default();
                *run += 1;
                LineKey::Day(day, *run - 1)
            }
            LineAt::Row(row) => LineKey::Row(self.rows[row].id()),
        };
        self.lines.iter().map(key).collect()
    }

    pub fn line_of(&self, id: RowId) -> Option<usize> {
        let row = self.rows.iter().position(|row| row.id() == id)?;
        self.lines.iter().position(|&line| line == LineAt::Row(row))
    }

    /// Returns whether rows are already grouped under `calendar` (or the list is empty).
    /// Call [`regroup`](Self::regroup) when false.
    pub fn grouped_by(&self, calendar: &Calendar) -> bool {
        self.rows.is_empty() || self.grouped_by_only(calendar)
    }

    fn grouped_by_only(&self, calendar: &Calendar) -> bool {
        self.calendar.as_ref() == Some(calendar)
    }

    /// Recomputes day headings and layout lines for `calendar` (for example, after a
    /// time-zone change or midnight rollover).
    pub fn regroup(&mut self, calendar: &Calendar) {
        self.days = Days::new(&self.rows, calendar);
        self.calendar = Some(calendar.clone());
        self.lines.clear();
        self.lay_out(0);
    }

    fn replace(&mut self, rows: Vec<Row>, more: bool, calendar: &Calendar) {
        self.rows = rows;
        self.has_more = more;
        self.regroup(calendar);
    }

    /// Appends the next page after the current last row; concurrent changes above are
    /// reconciled by the subsequent refresh.
    fn append(&mut self, rows: Vec<Row>, more: bool, calendar: &Calendar) {
        let from = self.rows.len();
        self.rows.extend(rows);
        self.has_more = more;
        if self.grouped_by_only(calendar) {
            self.days.extend(&self.rows, from, calendar);
            self.lay_out(from);
        } else {
            self.regroup(calendar);
        }
    }

    /// Appends layout lines for `rows[from..]`, continuing the previous day section if needed.
    fn lay_out(&mut self, from: usize) {
        for (ix, day) in self.days.iter().enumerate() {
            let end = day.start + day.len;
            if end <= from {
                continue;
            }
            if day.start >= from {
                self.lines.push(LineAt::Day(ix));
            }
            self.lines
                .extend((day.start.max(from)..end).map(LineAt::Row));
        }
    }
}

/// Parameters for an in-flight list query passed to [`ListModel::loaded`].
#[derive(Debug, Clone)]
pub struct Fetch {
    source: Source,
    filter: ListFilter,
    found_on_server: Rc<[MessageId]>,
    limit: u32,
    after: Option<MessageCursor>,
    by_conversation: bool,
    /// Source generation counter captured when the fetch started.
    generation: u64,
    /// Monotonic read ID for full refreshes (`None` for Load More page appends).
    read: Option<u64>,
}

impl Fetch {
    /// Executes the fetch and returns `(rows, has_more)`.
    pub async fn run(&self, client: &MailClient) -> catmail_core::Result<(Vec<Row>, bool)> {
        let (source, found) = (&self.source, &self.found_on_server);
        fetch(
            client,
            source,
            self.filter.clone(),
            found,
            self.limit,
            self.after,
            self.by_conversation,
        )
        .await
    }
}

/// Token identifying a search field edit for debouncing in [`ListModel::paused`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Typed(u64);

/// Parameters for a delayed server-side IMAP search (`MailClient::search_server`).
#[derive(Debug, Clone)]
pub struct ServerSearch {
    text: String,
    /// Source generation counter matching [`Fetch::generation`].
    generation: u64,
}

impl ServerSearch {
    pub async fn run(&self, client: &MailClient) -> catmail_core::Result<Vec<MessageId>> {
        client
            .search_server(SearchQuery::new(self.text.clone()))
            .await
    }
}

/// State updates returned after a [`Fetch`] completes.
#[derive(Debug, PartialEq)]
pub struct Loaded {
    /// Row update to apply, or `None` if rows are unchanged or the fetch failed.
    pub rows: Option<Rows>,
    pub select: Select,
    /// Updated set of checked message IDs if any checked messages disappeared.
    pub checked: Option<HashSet<MessageId>>,
    /// True if a refresh was requested mid-fetch and should start now.
    pub again: bool,
}

/// Row transition produced by a completed [`Fetch`].
#[derive(Debug, Clone, PartialEq)]
pub enum Rows {
    /// Replace currently displayed rows with a fresh snapshot.
    Replace(Vec<Row>, bool),
    /// Append a newly fetched page to the end of the list.
    Append(Vec<Row>, bool),
}

impl Rows {
    pub fn apply(self, listing: &mut Listing, calendar: &Calendar) {
        match self {
            Rows::Replace(rows, more) => listing.replace(rows, more, calendar),
            Rows::Append(rows, more) => listing.append(rows, more, calendar),
        }
    }
}

/// Coordinates async reads, pagination, search debouncing, and selection tracking.
/// The frontend owns the [`Listing`] state and passes it in on each operation.
#[derive(Debug, Default)]
pub struct ListModel {
    /// Incremented whenever the source changes so stale fetches from prior sources drop.
    generation: u64,
    /// Ensures at most one fetch runs at a time and queues one follow-up refresh.
    reading: Coalesce,
    /// Additional message IDs found by server search for the current query.
    found_on_server: Rc<[MessageId]>,
    /// Keystroke sequence counter for search debouncing.
    typed: u64,
    /// Monotonic counter of full-list reads started (excludes Load More appends).
    reads: u64,
    /// Tracks a user-removed message so selection advances once it disappears.
    removal: Removal,
    /// Tracks a notification target message to open once it appears in the list.
    reveal: Reveal,
    /// Whether lists of messages are read with a row for each conversation.
    by_conversation: bool,
}

impl ListModel {
    /// Switches to `source` with `filter`, returning a fresh [`Listing`] and its initial
    /// fetch. Clears any pending removal or reveal state from the previous source.
    pub fn show(&mut self, source: Option<Source>, filter: FlagFilter) -> (Listing, Option<Fetch>) {
        self.generation += 1;
        self.reading = Coalesce::default();
        self.found_on_server = Rc::new([]);
        self.removal.clear();
        self.reveal.forget();
        let listing = Listing {
            filter,
            ..Listing::new(source)
        };
        let fetch = self.start(&listing, PAGE, None);
        (listing, fetch)
    }

    pub fn is_reading(&self) -> bool {
        self.reading.is_running()
    }

    /// Sets whether the lists read from now on have a row for each conversation instead
    /// of each message; returns whether that changed, for the list shown to be
    /// [`show`](Self::show)n again.
    pub fn group_conversations(&mut self, on: bool) -> bool {
        std::mem::replace(&mut self.by_conversation, on) != on
    }

    /// Starts a refresh of all currently displayed rows (plus one extra [`PAGE`] so newly
    /// arrived messages do not push the bottom rows out; [`loaded`](Self::loaded) trims the
    /// excess). Coalesces rapid sync events into a single follow-up read ([`Loaded::again`]).
    pub fn refresh(&mut self, listing: &Listing) -> Option<Fetch> {
        let shown = u32::try_from(listing.rows.len()).unwrap_or(u32::MAX);
        self.start(listing, shown.max(PAGE).saturating_add(PAGE), None)
    }

    /// Fetches the next page when scrolled to the bottom.
    /// Returns `None` if no more rows exist, a read is already running, or the source is
    /// not paginated (drafts/outbox).
    pub fn more(&mut self, listing: &Listing) -> Option<Fetch> {
        if !listing.has_more || self.reading.is_running() {
            return None;
        }
        let after = listing.rows.last()?.message()?.cursor();
        self.start(listing, PAGE, Some(after))
    }

    /// Records a search field edit and returns a token for [`paused`](Self::paused).
    pub fn typed(&mut self) -> Typed {
        self.typed += 1;
        Typed(self.typed)
    }

    /// Resolves the target source once the search debounce timer fires for `typed`.
    /// Returns `None` if another edit occurred since `typed` or the source is unchanged.
    pub fn paused(
        &self,
        typed: Typed,
        text: &str,
        place: Option<Place>,
        listing: &Listing,
    ) -> Option<Option<Source>> {
        if typed.0 != self.typed {
            return None;
        }
        let text = text.trim();
        let source = if text.is_empty() {
            place.map(Source::Place)
        } else {
            Some(Source::Search(text.to_owned()))
        };
        (listing.source() != source.as_ref()).then_some(source)
    }

    /// Builds a delayed server search for `listing` after
    /// [`SERVER_SEARCH_DELAY`](super::SERVER_SEARCH_DELAY). Check [`is_shown`](Self::is_shown)
    /// when the delay expires or results return.
    pub fn server_search(&self, listing: &Listing) -> Option<ServerSearch> {
        let Some(Source::Search(text)) = listing.source() else {
            return None;
        };
        Some(ServerSearch {
            text: text.clone(),
            generation: self.generation,
        })
    }

    /// Returns whether `search` still belongs to the currently displayed source.
    pub fn is_shown(&self, search: &ServerSearch) -> bool {
        search.generation == self.generation
    }

    /// Merges server-side search matches into `listing` and triggers a refresh if `found` is
    /// non-empty and `search` is still current.
    pub fn found_on_server(
        &mut self,
        search: &ServerSearch,
        found: Vec<MessageId>,
        listing: &Listing,
    ) -> Option<Fetch> {
        if found.is_empty() || !self.is_shown(search) {
            return None;
        }
        self.found_on_server = found.into();
        self.refresh(listing)
    }

    fn start(
        &mut self,
        listing: &Listing,
        limit: u32,
        after: Option<MessageCursor>,
    ) -> Option<Fetch> {
        let source = listing.source.clone()?;
        if !self.reading.start() {
            return None;
        }
        let read = after.is_none().then(|| {
            self.reads += 1;
            self.reads
        });
        // Keep already-shown messages visible across refreshes even if their flags no
        // longer match the filter (for example, opening an unread message in Unread view).
        // In a list by conversation the next page is told of them too: a row that is shown
        // stays the row of its conversation, or an older message of it that still matches
        // would come back further down as a second row for the same messages. The cursor
        // keeps the shown rows themselves out of that page.
        let mut filter = ListFilter::new(listing.filter);
        if listing.filter != FlagFilter::All && (read.is_some() || self.by_conversation) {
            filter.also = listing.messages().map(|m| m.id).collect();
        }
        Some(Fetch {
            source,
            filter,
            found_on_server: self.found_on_server.clone(),
            limit,
            after,
            by_conversation: self.by_conversation,
            generation: self.generation,
            read,
        })
    }

    /// Applies the result of `fetch` against `listing`, `selected`, and `checked`.
    /// Returns `None` if the source changed while the fetch was in flight.
    pub fn loaded(
        &mut self,
        fetch: &Fetch,
        result: Option<(Vec<Row>, bool)>,
        listing: &Listing,
        selected: Option<RowId>,
        checked: &HashSet<MessageId>,
    ) -> Option<Loaded> {
        if fetch.generation != self.generation {
            return None;
        }
        let again = self.reading.finish();
        let mut loaded = Loaded {
            rows: None,
            select: Select::Keep,
            checked: None,
            again,
        };
        let Some((mut rows, mut more)) = result else {
            return Some(loaded);
        };
        let Some(read) = fetch.read else {
            loaded.rows = Some(Rows::Append(rows, more));
            return Some(loaded);
        };
        // Trim paged sources back to the previous last visible row (or `listing.rows.len()`
        // if that row vanished, with a minimum of one page) so arrivals do not drop tail
        // rows; anything beyond belongs to the next page. Drafts and outbox load whole.
        let paged = fetch.source.lists_messages();
        let page = PAGE as usize;
        let keep = listing
            .rows
            .last()
            .and_then(|last| rows.iter().position(|row| row.id() == last.id()))
            .map_or(listing.rows.len(), |at| at + 1)
            .max(page);
        if paged && keep < rows.len() {
            rows.truncate(keep);
            more = true;
        }
        self.removal.read(read, &rows);
        // Sync events often leave the visible rows unchanged.
        let unchanged = !rows.is_empty() && listing.rows == rows && listing.has_more == more;
        if !unchanged {
            loaded.select = self.removal.reselect(selected, &listing.rows, &rows);
            let listed: HashSet<_> = rows.iter().filter_map(Row::message).map(|m| m.id).collect();
            if !checked.is_subset(&listed) {
                loaded.checked = Some(checked.intersection(&listed).copied().collect());
            }
        }
        let shown = if unchanged { &listing.rows } else { &rows };
        if let Select::Open(_) = loaded.select {
            // Advancing from a user-removed message takes precedence over a pending reveal.
            self.reveal.forget();
        } else if let Some(select) = self.revealed(read, shown) {
            loaded.select = select;
        }
        if !unchanged {
            loaded.rows = Some(Rows::Replace(rows, more));
        }
        Some(loaded)
    }

    /// Cancels any pending notification reveal when the user manually opens a row.
    pub fn opened(&mut self) {
        self.reveal.forget();
    }

    /// Requests opening message `id` in the current source.
    ///
    /// Returns how to open it and `false` if `id` is already in `listing`, or `(None, true)`
    /// to trigger a refresh and open it once loaded. Cancels if the next read still lacks
    /// `id`, the source changes, or the user opens another row first.
    pub fn reveal(&mut self, id: MessageId, listing: &Listing) -> (Option<Select>, bool) {
        // Expect `id` by the next refresh read after any currently running read.
        self.reveal.ask(id, self.reads + 1);
        let open = self.revealed(self.reads, &listing.rows);
        (open, self.reveal.is_waiting())
    }

    /// Looks for the message to reveal in `rows` as read by `read`: how to open it, the
    /// row itself or, when its row is its conversation's and another message's, that
    /// message under the row.
    fn revealed(&mut self, read: u64, rows: &[Row]) -> Option<Select> {
        let (at, id) = self.reveal.read(read, rows)?;
        let row = rows[at].id();
        Some(if row == RowId::Message(id) {
            Select::Open(row)
        } else {
            Select::OpenUnder(row, id)
        })
    }

    /// Records that `ids` are about to be moved or deleted, returning a removal token if
    /// `selected` is among them so selection can advance once it disappears.
    /// Non-selected row actions must not overwrite a pending wait for the selected row.
    pub fn expect_removal(&mut self, selected: Option<RowId>, ids: &[MessageId]) -> Option<u64> {
        let Some(RowId::Message(id)) = selected else {
            return None;
        };
        ids.contains(&id).then(|| self.removal.expect(id))
    }

    /// Notifies the model whether `removal` committed (`made = true`) or failed.
    /// Returns `true` when a refresh should run to check whether the message left the list.
    pub fn removal_settled(&mut self, removal: u64, made: bool) -> bool {
        // An in-flight read may predate the local commit, so require the next read.
        self.removal.settled(removal, made, self.reads + 1)
    }
}

#[cfg(test)]
mod tests {
    use catmail_core::{FolderId, OutboxStatus};

    use super::*;
    use crate::fixtures::{message, midday, outbox_entry};

    fn utc() -> Calendar {
        Calendar::now(&jiff::tz::TimeZone::UTC)
    }

    fn rows(ids: &[i64]) -> Vec<Row> {
        ids.iter()
            .map(|&id| Row::Message(message(id, 1, 1)))
            .collect()
    }

    fn m(id: i64) -> RowId {
        RowId::Message(MessageId(id))
    }

    const FOLDER: Source = Source::Place(Place::Folder(FolderId(1)));

    /// The row of a conversation: the message `id`, standing for `others` too.
    fn conversation(id: i64, others: &[i64]) -> Row {
        let mut head = message(id, 1, 1);
        head.others = others.iter().map(|&id| message(id, 1, 1)).collect();
        Row::Message(head)
    }

    #[test]
    fn a_row_of_a_conversation_stands_for_all_its_messages() {
        let (mut list, fetch) = List::new();
        list.load_rows(&fetch, vec![conversation(5, &[3, 2]), conversation(4, &[])]);
        let ids =
            |messages: Vec<MessageSummary>| messages.iter().map(|m| m.id.0).collect::<Vec<_>>();

        let checked: HashSet<_> = [MessageId(5)].into();
        assert_eq!(ids(list.listing.checked(&checked)), [5, 3, 2]);
        assert_eq!(
            ids(list.listing.dragged(MessageId(5), &HashSet::new())),
            [5, 3, 2]
        );
        assert_eq!(ids(list.listing.dragged(MessageId(4), &checked)), [4]);
        // Each on its own: what is done to them doesn't carry the others along again.
        assert!(
            list.listing
                .checked(&checked)
                .iter()
                .all(|m| m.others.is_empty())
        );
        // One of the others is found, but has no row of its own.
        assert_eq!(list.listing.message(MessageId(3)).map(|m| m.id.0), Some(3));
        assert_eq!(list.listing.line_of(m(3)), None);
    }

    #[test]
    fn a_message_asked_for_opens_under_the_row_of_its_conversation() {
        let (mut list, fetch) = List::new();
        list.load_rows(&fetch, vec![conversation(5, &[3]), conversation(4, &[])]);
        // Not the newest of its conversation by now: that message, not the row's own.
        assert_eq!(
            list.model.reveal(MessageId(3), &list.listing),
            (Some(Select::OpenUnder(m(5), MessageId(3))), false)
        );
        assert_eq!(
            list.model.reveal(MessageId(5), &list.listing),
            (Some(Select::Open(m(5))), false)
        );
        // Found by a later read, the same.
        list.model.reveal(MessageId(2), &list.listing);
        let fetch = list.model.refresh(&list.listing).unwrap();
        let rows = vec![conversation(5, &[3, 2]), conversation(4, &[])];
        let loaded = list.load_rows(&fetch, rows).unwrap();
        assert_eq!(loaded.select, Select::OpenUnder(m(5), MessageId(2)));
    }

    #[test]
    fn the_next_page_of_a_filtered_list_is_told_which_rows_are_shown() {
        let mut model = ListModel::default();
        let (mut listing, fetch) = model.show(Some(FOLDER), FlagFilter::Unread);
        let fetch = fetch.unwrap();
        assert!(fetch.filter.also.is_empty());
        let page: Vec<i64> = (1..=i64::from(PAGE)).rev().collect();
        let loaded = model.loaded(
            &fetch,
            Some((rows(&page), true)),
            &listing,
            None,
            &HashSet::new(),
        );
        loaded.unwrap().rows.unwrap().apply(&mut listing, &utc());
        // A list of messages has no use for them: the cursor is enough.
        assert!(model.more(&listing).unwrap().filter.also.is_empty());
        // By conversation, a row shown stays the row of its conversation on the pages
        // after it, whatever has happened to its flags since.
        let (mut model, mut listing) = (ListModel::default(), listing);
        model.group_conversations(true);
        let (shown, fetch) = model.show(Some(FOLDER), FlagFilter::Unread);
        let loaded = model.loaded(
            &fetch.unwrap(),
            Some((rows(&page), true)),
            &shown,
            None,
            &HashSet::new(),
        );
        listing.clone_from(&shown);
        loaded.unwrap().rows.unwrap().apply(&mut listing, &utc());
        let more = model.more(&listing).unwrap();
        assert_eq!(more.filter.also.len(), page.len());
        assert!(more.filter.also.contains(&MessageId(1)));
    }

    #[test]
    fn the_selection_follows_a_message_under_the_row_of_its_conversation() {
        let (mut list, fetch) = List::new();
        list.load(&fetch, &[3, 2, 1]);
        list.open(m(2));
        // A newer message of its conversation arrives: one row for both.
        let fetch = list.model.refresh(&list.listing).unwrap();
        let rows = vec![
            conversation(4, &[2]),
            conversation(3, &[]),
            conversation(1, &[]),
        ];
        let loaded = list.load_rows(&fetch, rows).unwrap();
        assert_eq!(loaded.select, Select::Follow(m(4)));
        assert_eq!(list.selected, Some(m(4)));
    }

    /// Bundles `ListModel`, `Listing`, `selected`, and `checked` to mirror frontend state.
    struct List {
        model: ListModel,
        listing: Listing,
        selected: Option<RowId>,
        checked: HashSet<MessageId>,
    }

    impl List {
        /// Creates a `List` viewing `FOLDER` with its initial fetch in flight.
        fn new() -> (Self, Fetch) {
            let mut model = ListModel::default();
            let (listing, fetch) = model.show(Some(FOLDER), FlagFilter::All);
            let list = Self {
                model,
                listing,
                selected: None,
                checked: HashSet::new(),
            };
            (list, fetch.unwrap())
        }

        /// Applies a completed `fetch` with `ids` to the list state.
        fn load(&mut self, fetch: &Fetch, ids: &[i64]) -> Option<Loaded> {
            self.load_rows(fetch, rows(ids))
        }

        /// Applies a completed `fetch` with `rows` to the list state.
        fn load_rows(&mut self, fetch: &Fetch, rows: Vec<Row>) -> Option<Loaded> {
            let loaded = self.model.loaded(
                fetch,
                Some((rows, false)),
                &self.listing,
                self.selected,
                &self.checked,
            )?;
            if let Some(rows) = loaded.rows.clone() {
                rows.apply(&mut self.listing, &utc());
            }
            match loaded.select {
                Select::Keep => {}
                Select::Open(row) => self.open(row),
                Select::OpenUnder(row, _) => self.open(row),
                Select::Follow(row) => self.selected = Some(row),
                Select::Clear => self.selected = None,
            }
            if let Some(checked) = &loaded.checked {
                self.checked = checked.clone();
            }
            Some(loaded)
        }

        fn open(&mut self, row: RowId) {
            self.model.opened();
            self.selected = Some(row);
        }

        fn ids(&self) -> Vec<RowId> {
            self.listing.rows.iter().map(Row::id).collect()
        }
    }

    #[test]
    fn a_read_asked_for_meanwhile_follows_and_another_sources_are_dropped() {
        let (mut list, first) = List::new();
        // Multiple refresh requests during an active read coalesce into one follow-up read.
        assert!(list.model.refresh(&list.listing).is_none());
        assert!(list.model.refresh(&list.listing).is_none());
        assert!(list.model.is_reading());
        let loaded = list.load(&first, &[1, 2]).unwrap();
        assert!(loaded.again);
        assert!(!list.model.is_reading());
        let again = list.model.refresh(&list.listing).unwrap();
        assert!(!list.load(&again, &[1, 2]).unwrap().again);

        // Switching sources drops stale in-flight fetches from the previous source.
        let stale = list.model.refresh(&list.listing).unwrap();
        let (listing, next) = list.model.show(
            Some(Source::Place(Place::Unified(
                catmail_core::UnifiedFolder::INBOX,
            ))),
            FlagFilter::All,
        );
        list.listing = listing;
        assert_eq!(list.load(&stale, &[1, 2]), None);
        assert!(
            list.model.is_reading(),
            "the new source's read is still running"
        );
        list.load(&next.unwrap(), &[3]);
        assert_eq!(list.ids(), [m(3)]);
        // Switching to `None` clears the list without starting a fetch.
        let (nothing, fetch) = list.model.show(None, FlagFilter::All);
        assert!(fetch.is_none());
        assert!(list.model.refresh(&nothing).is_none());
    }

    #[test]
    fn a_filter_shows_the_source_again_and_keeps_the_rows_shown_when_read_again() {
        let (mut list, first) = List::new();
        assert_eq!(first.filter, ListFilter::default());
        list.load(&first, &[1, 2, 3]);
        list.open(m(2));
        list.checked.insert(MessageId(3));

        // Applying a flag filter resets to page 1 of the same source with only matching rows.
        let (listing, fetch) = list
            .model
            .show(list.listing.source().cloned(), FlagFilter::Unread);
        assert_eq!(listing.source(), Some(&FOLDER));
        assert_eq!(listing.filter(), FlagFilter::Unread);
        assert!(listing.rows().is_empty());
        let fetch = fetch.unwrap();
        assert_eq!(fetch.filter, ListFilter::new(FlagFilter::Unread));
        list.listing = listing;
        list.load(&fetch, &[1, 3]);

        // Refresh keeps already-shown rows pinned via `filter.also`, while Load More does not.
        let again = list.model.refresh(&list.listing).unwrap();
        assert_eq!(again.filter.flags, FlagFilter::Unread);
        assert_eq!(again.filter.also, [MessageId(1), MessageId(3)]);
        list.load(&again, &[1, 3]);
        let page = list.model.more(&list.listing);
        assert!(page.is_none(), "no more after a short page");

        // Switching to another source resets the flag filter to All.
        let (listing, fetch) = list.model.show(
            Some(Source::Place(Place::Unified(
                catmail_core::UnifiedFolder::INBOX,
            ))),
            FlagFilter::All,
        );
        assert_eq!(listing.filter(), FlagFilter::All);
        assert_eq!(fetch.unwrap().filter, ListFilter::default());
    }

    #[test]
    fn pages_follow_the_rows_shown_and_the_same_rows_are_left_as_they_are() {
        let (mut list, first) = List::new();
        let loaded = list
            .model
            .loaded(
                &first,
                Some((rows(&[1, 2]), true)),
                &list.listing,
                None,
                &HashSet::new(),
            )
            .unwrap();
        loaded.rows.unwrap().apply(&mut list.listing, &utc());
        let page = list.model.more(&list.listing).unwrap();
        assert_eq!(page.after, Some(message(2, 1, 1).cursor()));
        assert!(
            list.model.more(&list.listing).is_none(),
            "one read at a time"
        );
        // A refresh requested while a page append is in flight queues `again = true`.
        assert!(list.model.refresh(&list.listing).is_none());
        let loaded = list.load(&page, &[3]).unwrap();
        assert!(matches!(loaded.rows, Some(Rows::Append(..))) && loaded.again);
        assert_eq!(list.ids(), [m(1), m(2), m(3)]);
        assert!(
            list.model.more(&list.listing).is_none(),
            "no more after that"
        );

        // An identical refresh returns `rows = None` and requests at least one page beyond shown.
        let again = list.model.refresh(&list.listing).unwrap();
        assert_eq!(again.limit, 2 * PAGE);
        assert_eq!(list.load(&again, &[1, 2, 3]).unwrap().rows, None);
    }

    #[test]
    fn arrivals_do_not_push_the_last_rows_out() {
        let (mut list, first) = List::new();
        let shown: Vec<i64> = (1..=i64::from(PAGE)).collect();
        list.load(&first, &shown);
        let last = m(i64::from(PAGE));
        list.open(last);
        // New mail arrived at index 0; trim after the previous last visible row and set `has_more`.
        let read: Vec<i64> = (0..=i64::from(PAGE) + 50).collect();
        let again = list.model.refresh(&list.listing).unwrap();
        let loaded = list.load(&again, &read).unwrap();
        assert_eq!(loaded.select, Select::Keep);
        assert_eq!(list.selected, Some(last));
        assert_eq!(list.ids().first(), Some(&m(0)));
        assert_eq!(list.ids().last(), Some(&last), "the rest is the next page");
        assert!(list.listing.has_more);
    }

    #[test]
    fn the_outbox_keeps_every_row_past_a_page() {
        let mut model = ListModel::default();
        let (mut listing, fetch) = model.show(
            Some(Source::Place(Place::Outbox(Some(catmail_core::AccountId(
                1,
            ))))),
            FlagFilter::All,
        );
        let fetch = fetch.unwrap();
        // Outbox is not paginated, so all rows beyond `PAGE` stay visible.
        let entries: Vec<Row> = (1..=i64::from(PAGE) + 1)
            .map(|id| Row::Outbox(outbox_entry(id, 1, OutboxStatus::Queued)))
            .collect();
        let loaded = model
            .loaded(
                &fetch,
                Some((entries, false)),
                &listing,
                None,
                &HashSet::new(),
            )
            .unwrap();
        loaded.rows.unwrap().apply(&mut listing, &utc());
        assert_eq!(listing.rows.len(), PAGE as usize + 1);
        assert!(!listing.has_more);
    }

    #[test]
    fn a_moved_message_opens_the_next_once_it_is_gone() {
        let (mut list, first) = List::new();
        list.load(&first, &[1, 2, 3]);
        list.open(m(2));
        list.checked = HashSet::from([MessageId(2), MessageId(3)]);
        let removal = list
            .model
            .expect_removal(list.selected, &[MessageId(2)])
            .unwrap();
        // An earlier read started before the commit still includes message 2, so keep waiting.
        let before = list.model.refresh(&list.listing).unwrap();
        assert!(list.model.removal_settled(removal, true));
        assert!(list.model.refresh(&list.listing).is_none());
        let loaded = list.load(&before, &[1, 2, 3]).unwrap();
        assert!(loaded.again);
        assert_eq!(list.selected, Some(m(2)));
        // The post-commit read drops message 2, advancing selection and pruning `checked`.
        let after = list.model.refresh(&list.listing).unwrap();
        let loaded = list.load(&after, &[1, 3]).unwrap();
        assert_eq!(loaded.select, Select::Open(m(3)));
        assert_eq!(list.checked, HashSet::from([MessageId(3)]));

        // If the selected row vanishes without a user removal, clear selection.
        let again = list.model.refresh(&list.listing).unwrap();
        assert_eq!(list.load(&again, &[1]).unwrap().select, Select::Clear);
        assert_eq!(list.selected, None);
    }

    #[test]
    fn a_message_a_notification_asked_for_opens_once_listed() {
        let (mut list, first) = List::new();
        list.load(&first, &[1, 2]);
        // Already present in the listing: open immediately without refreshing.
        assert_eq!(
            list.model.reveal(MessageId(2), &list.listing),
            (Some(Select::Open(m(2))), false)
        );
        // Missing from listing: trigger refresh and open once loaded.
        assert_eq!(list.model.reveal(MessageId(5), &list.listing), (None, true));
        let next = list.model.refresh(&list.listing).unwrap();
        assert_eq!(
            list.load(&next, &[5, 1, 2]).unwrap().select,
            Select::Open(m(5))
        );

        // Even if the listing already got the row via an earlier replace, open it on load.
        list.model.reveal(MessageId(6), &list.listing);
        let next = list.model.refresh(&list.listing).unwrap();
        list.listing.replace(rows(&[6, 5, 1, 2]), false, &utc());
        let loaded = list.load(&next, &[6, 5, 1, 2]).unwrap();
        assert_eq!((loaded.rows, loaded.select), (None, Select::Open(m(6))));

        // Manually opening another row cancels the pending reveal.
        list.model.reveal(MessageId(7), &list.listing);
        list.open(m(1));
        let next = list.model.refresh(&list.listing).unwrap();
        assert_eq!(
            list.load(&next, &[7, 6, 5, 1, 2]).unwrap().select,
            Select::Keep
        );
        // If the expected read finishes without the message, stop waiting for it.
        list.model.reveal(MessageId(8), &list.listing);
        let next = list.model.refresh(&list.listing).unwrap();
        list.load(&next, &[7, 6, 5, 1, 2]);
        let next = list.model.refresh(&list.listing).unwrap();
        let loaded = list.load(&next, &[8, 7, 6, 5, 1, 2]).unwrap();
        assert_eq!(loaded.select, Select::Keep);
        assert_eq!(list.selected, Some(m(1)));
    }

    #[test]
    fn moving_on_from_a_moved_message_wins_over_a_notification() {
        let (mut list, first) = List::new();
        list.load(&first, &[1, 2, 3]);
        list.open(m(2));
        let removal = list
            .model
            .expect_removal(list.selected, &[MessageId(2)])
            .unwrap();
        assert!(list.model.removal_settled(removal, true));
        list.model.reveal(MessageId(9), &list.listing);
        let next = list.model.refresh(&list.listing).unwrap();
        assert_eq!(
            list.load(&next, &[9, 1, 3]).unwrap().select,
            Select::Open(m(3))
        );
        let next = list.model.refresh(&list.listing).unwrap();
        assert_eq!(list.load(&next, &[9, 1, 3]).unwrap().select, Select::Keep);
    }

    #[test]
    fn a_visible_message_range_follows_display_order() {
        let (mut list, fetch) = List::new();
        list.load(&fetch, &[1, 2, 3]);
        assert_eq!(
            list.listing
                .visible_messages_between(MessageId(1), MessageId(3)),
            Some(vec![MessageId(1), MessageId(2), MessageId(3)])
        );
        assert_eq!(
            list.listing
                .visible_messages_between(MessageId(3), MessageId(2)),
            Some(vec![MessageId(2), MessageId(3)])
        );
        assert_eq!(
            list.listing
                .visible_messages_between(MessageId(1), MessageId(9)),
            None
        );
    }

    #[test]
    fn a_drag_carries_its_row_or_every_checked_message_when_the_row_is_checked() {
        let (mut list, first) = List::new();
        list.load(&first, &[1, 2, 3]);
        let dragged = |list: &List, row: i64| -> Vec<i64> {
            let dragged = list.listing.dragged(MessageId(row), &list.checked);
            dragged.iter().map(|m| m.id.0).collect()
        };
        assert_eq!(dragged(&list, 2), [2]);
        list.checked = HashSet::from([MessageId(3), MessageId(1)]);
        assert_eq!(dragged(&list, 3), [1, 3]);
        // A row that isn't checked goes alone, and leaves the checked ones where they are.
        assert_eq!(dragged(&list, 2), [2]);
        // A row that has left the list carries nothing.
        assert!(dragged(&list, 9).is_empty());
    }

    #[test]
    fn only_the_selected_messages_removal_is_waited_for() {
        let (mut list, first) = List::new();
        list.load(&first, &[1, 2, 3]);
        assert_eq!(list.model.expect_removal(None, &[MessageId(1)]), None);
        list.open(m(2));
        // Hover command on an unselected row does not wait to advance selection.
        assert_eq!(
            list.model.expect_removal(list.selected, &[MessageId(1)]),
            None
        );
        let ids = [MessageId(1), MessageId(2)];
        assert!(list.model.expect_removal(list.selected, &ids).is_some());
    }

    #[test]
    fn the_servers_results_are_read_with_the_search_they_were_for() {
        let mut model = ListModel::default();
        let (folder, _) = model.show(Some(FOLDER), FlagFilter::All);
        assert!(model.server_search(&folder).is_none(), "not search results");
        let (listing, fetch) = model.show(Some(Source::Search("lunch".into())), FlagFilter::All);
        let search = model.server_search(&listing).unwrap();
        assert_eq!(search.text, "lunch");
        // Empty server results do not trigger a refresh.
        assert!(
            model
                .found_on_server(&search, Vec::new(), &listing)
                .is_none()
        );
        // Server results arriving during an active read trigger a follow-up refresh.
        let found = vec![MessageId(4)];
        assert!(
            model
                .found_on_server(&search, found.clone(), &listing)
                .is_none()
        );
        let loaded = model.loaded(&fetch.unwrap(), None, &listing, None, &HashSet::new());
        assert!(loaded.unwrap().again);
        let again = model.refresh(&listing).unwrap();
        assert_eq!(&*again.found_on_server, [MessageId(4)]);
        model.loaded(&again, None, &listing, None, &HashSet::new());
        // When idle, server results start a refresh immediately.
        let at_once = model
            .found_on_server(&search, found.clone(), &listing)
            .unwrap();
        model.loaded(&at_once, None, &listing, None, &HashSet::new());
        // Navigating away invalidates in-flight server results for the old query.
        model.show(Some(FOLDER), FlagFilter::All);
        assert!(!model.is_shown(&search));
        assert!(model.found_on_server(&search, found, &listing).is_none());
    }

    #[test]
    fn a_pause_in_typing_searches_or_goes_back_to_the_place() {
        let mut model = ListModel::default();
        let (listing, _) = model.show(Some(FOLDER), FlagFilter::All);
        let place = Some(Place::Folder(FolderId(1)));
        let search = |text: &str| Some(Some(Source::Search(text.into())));
        let first = model.typed();
        let second = model.typed();
        // Superseded debounce tokens are ignored once newer typing happens.
        assert_eq!(model.paused(first, "lun", place.clone(), &listing), None);
        assert_eq!(
            model.paused(second, " lunch ", place.clone(), &listing),
            search("lunch")
        );
        // Blank search text restores `place`, returning `None` if already showing `place`.
        assert_eq!(model.paused(second, "  ", place.clone(), &listing), None);
        let (results, _) = model.show(Some(Source::Search("lunch".into())), FlagFilter::All);
        let typed = model.typed();
        assert_eq!(model.paused(typed, "lunch", place.clone(), &results), None);
        assert_eq!(model.paused(typed, "", place, &results), Some(Some(FOLDER)));
        assert_eq!(model.paused(typed, "", None, &results), Some(None));
    }

    #[test]
    fn a_page_more_adds_lines_to_the_last_day_and_after_it() {
        let dated = |id, day: &str| {
            let mut message = message(id, 1, 1);
            message.date = Some(midday(day));
            Row::Message(message)
        };
        let mut listing = Listing::new(Some(FOLDER));
        let calendar = utc();
        listing.replace(vec![dated(1, "2020-03-02")], true, &calendar);
        listing.append(
            vec![
                dated(2, "2020-03-02"),
                dated(3, "2020-03-01"),
                dated(4, "2020-03-01"),
            ],
            false,
            &calendar,
        );
        let lines: Vec<_> = (0..listing.len())
            .map(|ix| listing.line(ix).unwrap())
            .collect();
        let row = |id| Line::Row(dated(id, if id < 3 { "2020-03-02" } else { "2020-03-01" }));
        let march = |day: i8| {
            Text::key("format.day_other_year")
                .arg("month", Text::key("month.3"))
                .arg("day", day)
                .arg("year", 2020i16)
        };
        assert_eq!(
            lines,
            [
                Line::Day(march(2)),
                row(1),
                row(2),
                Line::Day(march(1)),
                row(3),
                row(4),
            ]
        );
        let march = |d| Some(jiff::civil::date(2020, 3, d));
        assert_eq!(
            listing.keys()[..4],
            [
                LineKey::Day(march(2), 0),
                LineKey::Row(m(1)),
                LineKey::Row(m(2)),
                LineKey::Day(march(1), 0)
            ]
        );
        assert_eq!(listing.line_of(m(3)), Some(4));
        assert_eq!(listing.line_of(m(9)), None);
        // Day headings keep their keys across insertions above, and repeated dates get
        // distinct run indices.
        listing.replace(
            vec![
                dated(5, "2020-03-01"),
                dated(1, "2020-03-02"),
                dated(3, "2020-03-01"),
            ],
            false,
            &calendar,
        );
        assert_eq!(
            listing.keys(),
            [
                LineKey::Day(march(1), 0),
                LineKey::Row(m(5)),
                LineKey::Day(march(2), 0),
                LineKey::Row(m(1)),
                LineKey::Day(march(1), 1),
                LineKey::Row(m(3)),
            ]
        );
    }

    #[test]
    fn the_days_follow_the_users_zone_and_today() {
        let at = |id, time: &str| {
            let mut message = message(id, 1, 1);
            message.date = Some(time.parse::<jiff::Timestamp>().unwrap().as_second());
            Row::Message(message)
        };
        let (late, earlier) = (at(1, "2026-10-18T23:30:00Z"), at(2, "2026-10-18T12:00:00Z"));
        let calendar = |now: &str| Calendar::at(&now.parse().unwrap());
        let lines = |listing: &Listing| -> Vec<_> {
            (0..listing.len())
                .map(|ix| listing.line(ix).unwrap())
                .collect()
        };
        let day = |key: &'static str| Line::Day(Text::key(key));
        let (l, e) = (Line::Row(late.clone()), Line::Row(earlier.clone()));

        let london = calendar("2026-10-19T10:00:00+00:00[UTC]");
        let mut listing = Listing::new(Some(FOLDER));
        assert!(listing.grouped_by(&london), "nothing to group yet");
        listing.replace(vec![late.clone()], true, &london);
        listing.append(vec![earlier.clone()], false, &london);
        assert_eq!(
            lines(&listing),
            [day("format.yesterday"), l.clone(), e.clone()]
        );

        // In Beijing (+08:00), 23:30 UTC on Oct 18 falls on Oct 19 (Today).
        let beijing = calendar("2026-10-19T18:00:00+08:00[+08:00]");
        assert!(!listing.grouped_by(&beijing));
        listing.regroup(&beijing);
        assert!(listing.grouped_by(&beijing));
        let in_beijing = [
            day("format.today"),
            l.clone(),
            day("format.yesterday"),
            e.clone(),
        ];
        assert_eq!(lines(&listing), in_beijing);
        assert_eq!(listing.line_of(m(2)), Some(3));

        // Appending a page after a time-zone change regroups all rows under the new calendar.
        let mut listing = Listing::new(Some(FOLDER));
        listing.replace(vec![late], true, &london);
        listing.append(vec![earlier], false, &beijing);
        assert_eq!(lines(&listing), in_beijing);

        // After midnight in Beijing, headings advance to the new calendar day.
        let next_day = calendar("2026-10-20T00:00:30+08:00[+08:00]");
        assert!(!listing.grouped_by(&next_day));
        listing.regroup(&next_day);
        assert_eq!(
            lines(&listing),
            [
                day("format.yesterday"),
                l,
                Line::Day(
                    Text::key("format.day_same_year")
                        .arg("month", Text::key("month.10"))
                        .arg("day", 18i8)
                        .arg("weekday", Text::key("weekday.sunday")),
                ),
                e
            ]
        );
    }
}
