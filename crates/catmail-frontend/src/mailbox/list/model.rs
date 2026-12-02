//! The list's rows and their reads: what is listed and how it is laid out ([`Listing`]),
//! and the reads that fill it ([`ListModel`]): one at a time, those of a source shown
//! before dropped, a page more or the rows shown again, and where the selection goes once
//! they come, with the messages the user moved or a notification asked for.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use catmail_core::{
    FlagFilter, ListFilter, MailClient, MessageCursor, MessageId, MessageSummary, SearchQuery,
};
use jiff::civil::Date;

use super::selection::{Removal, Reveal, Select};
use super::{Days, PAGE, Row, RowId, fetch};
use crate::coalesce::Coalesce;
use crate::format::Calendar;
use crate::i18n::Text;
use crate::mailbox::{Place, Source};

/// What the list shows: a source's rows (those of its messages the filter takes), grouped
/// by day, and the lines they are laid out as. The lines refer to the rows and the days, so
/// a page more only adds lines.
#[derive(Debug, Clone, Default)]
pub struct Listing {
    source: Option<Source>,
    filter: FlagFilter,
    rows: Vec<Row>,
    /// What the days are of: the user's zone, and today.
    calendar: Option<Calendar>,
    days: Days,
    lines: Vec<LineAt>,
    has_more: bool,
}

/// A line of the list, by where its day or row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineAt {
    Day(usize),
    Row(usize),
}

/// A line of the list: a day's heading or one of its rows.
#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    Day(Text),
    Row(Row),
}

/// A line's identity, across reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LineKey {
    /// A day's heading, by its date (none for rows without one) and how many runs of it
    /// came before (a day can head two runs, when the rows aren't by date): it keeps its
    /// identity as rows come and go above it, so it moves with them.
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

    /// Which of the source's messages are listed. Rows a change took out of it since they
    /// were read stay until it changes, or another source is shown.
    pub fn filter(&self) -> FlagFilter {
        self.filter
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn messages(&self) -> impl Iterator<Item = &MessageSummary> {
        self.rows.iter().filter_map(Row::message)
    }

    pub fn row(&self, id: RowId) -> Option<&Row> {
        self.rows.iter().find(|row| row.id() == id)
    }

    pub fn message(&self, id: MessageId) -> Option<&MessageSummary> {
        self.messages().find(|m| m.id == id)
    }

    /// The messages checked, top to bottom.
    pub fn checked(&self, checked: &HashSet<MessageId>) -> Vec<MessageSummary> {
        if checked.is_empty() {
            return Vec::new();
        }
        let checked = self.messages().filter(|m| checked.contains(&m.id));
        checked.cloned().collect()
    }

    /// What a command from a key acts on: the messages checked, or else the one selected.
    pub fn keyed(
        &self,
        checked: &HashSet<MessageId>,
        selected: Option<RowId>,
    ) -> Vec<MessageSummary> {
        let messages = self.checked(checked);
        if !messages.is_empty() {
            return messages;
        }
        let selected = match selected {
            Some(RowId::Message(id)) => self.message(id),
            _ => None,
        };
        selected.into_iter().cloned().collect()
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

    /// Each line's identity, top to bottom.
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

    /// Whether the rows are under `calendar`'s days, or there are none: if not,
    /// [`regroup`](Self::regroup) them.
    pub fn grouped_by(&self, calendar: &Calendar) -> bool {
        self.rows.is_empty() || self.grouped_by_only(calendar)
    }

    fn grouped_by_only(&self, calendar: &Calendar) -> bool {
        self.calendar.as_ref() == Some(calendar)
    }

    /// Puts the rows under `calendar`'s days: the user's time zone changed, or another day
    /// began, and with it what Today is.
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

    /// The page starts after the last row shown, whatever came or went above it since;
    /// the refresh such a change brings updates those.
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

    /// Adds the lines of `rows[from..]`: the rest of the last day, then the days after.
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

/// A read of the list for [`ListModel::loaded`]: which rows of which source.
#[derive(Debug, Clone)]
pub struct Fetch {
    source: Source,
    filter: ListFilter,
    found_on_server: Rc<[MessageId]>,
    limit: u32,
    after: Option<MessageCursor>,
    /// The source's, counted when it is shown.
    generation: u64,
    /// The number of a read of the rows shown, not of a page more.
    read: Option<u64>,
}

impl Fetch {
    /// Reads the rows, and whether there may be more.
    pub async fn run(&self, client: &MailClient) -> catmail_core::Result<(Vec<Row>, bool)> {
        let (source, found) = (&self.source, &self.found_on_server);
        fetch(
            client,
            source,
            self.filter.clone(),
            found,
            self.limit,
            self.after,
        )
        .await
    }
}

/// A change of the search field, counted, for [`ListModel::paused`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Typed(u64);

/// Asking the servers about the search shown (`MailClient::search_server`), for what
/// local search can't find.
#[derive(Debug, Clone)]
pub struct ServerSearch {
    text: String,
    /// The source's, as [`Fetch`]'s.
    generation: u64,
}

impl ServerSearch {
    pub async fn run(&self, client: &MailClient) -> catmail_core::Result<Vec<MessageId>> {
        client
            .search_server(SearchQuery::new(self.text.clone()))
            .await
    }
}

/// What a read of the list changes.
#[derive(Debug, PartialEq)]
pub struct Loaded {
    /// The rows to show; nothing if they are as shown, or the read failed.
    pub rows: Option<Rows>,
    pub select: Select,
    /// The messages still checked, if any of those checked are gone (moved, deleted, or
    /// expunged on the server).
    pub checked: Option<HashSet<MessageId>>,
    /// Read the rows shown again: something changed while they were read.
    pub again: bool,
}

/// Rows a read brought, for the listing.
#[derive(Debug, Clone, PartialEq)]
pub enum Rows {
    /// The rows shown, read again: in place of them.
    Replace(Vec<Row>, bool),
    /// A page more, after them.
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

/// The reads of the list. Not what it shows: that is the [`Listing`], which the frontend
/// keeps where its views read it, and hands in.
#[derive(Debug, Default)]
pub struct ListModel {
    /// Counted when the source changes, so rows read for the one before are dropped.
    generation: u64,
    /// One read at a time; the engine reporting a change meanwhile reads again after it.
    reading: Coalesce,
    /// Search results the servers found that local search can't, by their text: read
    /// with every page of the results.
    found_on_server: Rc<[MessageId]>,
    /// Keys typed in the search field so far.
    typed: u64,
    /// Reads of the rows shown started so far (not of more pages).
    reads: u64,
    /// The message the user moved or deleted: once it is gone while still selected, the
    /// next row still there opens.
    removal: Removal,
    /// The message a notification was about, to open once the rows have it.
    reveal: Reveal,
}

impl ListModel {
    /// Shows `source` from the top, only the messages `filter` takes, or nothing: the
    /// listing to show, and its first read. Whatever was waited for of the source before
    /// is no longer.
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

    /// The rows `listing` shows (at least a page), read again after the engine reported
    /// a change, keeping the selected row selected. During a sync changes come faster
    /// than a page is read: at most one read runs, and one more follows if asked for
    /// meanwhile ([`Loaded::again`]). A page more than is shown is read, so that messages
    /// that arrived don't push the last rows out ([`loaded`](Self::loaded) cuts it after
    /// them).
    pub fn refresh(&mut self, listing: &Listing) -> Option<Fetch> {
        let shown = u32::try_from(listing.rows.len()).unwrap_or(u32::MAX);
        self.start(listing, shown.max(PAGE).saturating_add(PAGE), None)
    }

    /// The next page, when the list is scrolled to its end: only of messages (folders,
    /// the inboxes and search results), only if there may be more, and not while the list
    /// is being read, which leaves it to a later scroll.
    pub fn more(&mut self, listing: &Listing) -> Option<Fetch> {
        if !listing.has_more || self.reading.is_running() {
            return None;
        }
        let after = listing.rows.last()?.message()?.cursor();
        self.start(listing, PAGE, Some(after))
    }

    /// The search field changed, or was cleared: a pause that follows searches, unless
    /// another key comes first ([`paused`](Self::paused)).
    pub fn typed(&mut self) -> Typed {
        self.typed += 1;
        Typed(self.typed)
    }

    /// The pause after `typed` is over, with `text` in the search field: the source to
    /// show, if it changes. The results for the text, or with nothing typed what `place`
    /// lists. Nothing if another key came since, or that source is shown already.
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
            place.map(Place::source)
        } else {
            Some(Source::Search(text.to_owned()))
        };
        (listing.source() != source.as_ref()).then_some(source)
    }

    /// For search results `listing` shows: the servers to ask about the text once they
    /// showed for [`SERVER_SEARCH_DELAY`](super::SERVER_SEARCH_DELAY). A search the user
    /// moves on from by then isn't asked about ([`is_shown`](Self::is_shown)).
    pub fn server_search(&self, listing: &Listing) -> Option<ServerSearch> {
        let Some(Source::Search(text)) = listing.source() else {
            return None;
        };
        Some(ServerSearch {
            text: text.clone(),
            generation: self.generation,
        })
    }

    /// Whether `search`'s results are still shown.
    pub fn is_shown(&self, search: &ServerSearch) -> bool {
        search.generation == self.generation
    }

    /// The servers found `found` for `search`: the read of `listing`, its results, with
    /// them, if they found any and the results are still shown.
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
        // Read again, the rows shown stay, whatever changed about them since: a message
        // opened in Unread is read now, and leaving would close it.
        let mut filter = ListFilter::new(listing.filter);
        if read.is_some() && listing.filter != FlagFilter::All {
            filter.also = listing.messages().map(|m| m.id).collect();
        }
        Some(Fetch {
            source,
            filter,
            found_on_server: self.found_on_server.clone(),
            limit,
            after,
            generation: self.generation,
            read,
        })
    }

    /// `fetch` came back with rows and whether there may be more, or `None` if it failed,
    /// while `listing` is shown with `selected` selected and `checked` checked. Nothing if
    /// another source is shown since.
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
        // Down to the last row shown, wherever arrivals moved it, or to as many rows as
        // were shown if it is gone: what follows is the next page's. Drafts and the
        // outbox are read whole and have no next page, so they keep every row.
        let paged = !matches!(fetch.source, Source::Drafts(_) | Source::Outbox(_));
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
        // A sync's events often bring nothing this list shows.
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
            // The user's move wins over a notification clicked before.
            self.reveal.forget();
        } else if let Some(at) = self.reveal.read(read, shown) {
            loaded.select = Select::Open(shown[at].id());
        }
        if !unchanged {
            loaded.rows = Some(Rows::Replace(rows, more));
        }
        Some(loaded)
    }

    /// The user opened a row (or the list moved on to it): a message a notification asked
    /// for before is no longer waited for.
    pub fn opened(&mut self) {
        self.reveal.forget();
    }

    /// Selects message `id` of the source shown: now if `listing` has it, or else once
    /// the rows read from now on have it (it may have just arrived). Returns the row to
    /// open now, and whether to read the rows again for it. Nothing happens if the next
    /// read doesn't have it, if another source is shown first, or if the user opens a row
    /// meanwhile.
    pub fn reveal(&mut self, id: MessageId, listing: &Listing) -> (Option<RowId>, bool) {
        // The next read starts after now, once one running is done.
        self.reveal.ask(id, self.reads + 1);
        let open = self
            .reveal
            .read(self.reads, &listing.rows)
            .map(|at| listing.rows[at].id());
        (open, self.reveal.is_waiting())
    }

    /// `ids` are about to be moved or deleted: if `selected` is among them, the next row
    /// is selected once it goes away. Only the selected message's removal is waited for:
    /// another's (a row's own command) must not take the place of one pending for it.
    /// Returns the removal's number, for [`removal_settled`](Self::removal_settled).
    pub fn expect_removal(&mut self, selected: Option<RowId>, ids: &[MessageId]) -> Option<u64> {
        let Some(RowId::Message(id)) = selected else {
            return None;
        };
        ids.contains(&id).then(|| self.removal.expect(id))
    }

    /// The change behind `removal`, which may take the message out of the list, was made
    /// locally (`made`), or failed: whether to read the rows again, which say whether it
    /// left (`Removal::settled`).
    pub fn removal_settled(&mut self, removal: u64, made: bool) -> bool {
        // A read running may have started before the change: the next one shows it.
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

    const FOLDER: Source = Source::Folder(FolderId(1));

    /// The model and the listing as a frontend keeps them, and what is selected and
    /// checked.
    struct List {
        model: ListModel,
        listing: Listing,
        selected: Option<RowId>,
        checked: HashSet<MessageId>,
    }

    impl List {
        /// `FOLDER` shown, with its first read on its way.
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

        /// `fetch` came back with `ids`; applies what it changes, as a frontend does.
        fn load(&mut self, fetch: &Fetch, ids: &[i64]) -> Option<Loaded> {
            let loaded = self.model.loaded(
                fetch,
                Some((rows(ids), false)),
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
        // Changes while the first page is on its way: one more read after it.
        assert!(list.model.refresh(&list.listing).is_none());
        assert!(list.model.refresh(&list.listing).is_none());
        assert!(list.model.is_reading());
        let loaded = list.load(&first, &[1, 2]).unwrap();
        assert!(loaded.again);
        assert!(!list.model.is_reading());
        let again = list.model.refresh(&list.listing).unwrap();
        assert!(!list.load(&again, &[1, 2]).unwrap().again);

        // Another source shown: what was read for this one is dropped.
        let stale = list.model.refresh(&list.listing).unwrap();
        let (listing, next) = list.model.show(Some(Source::Inboxes), FlagFilter::All);
        list.listing = listing;
        assert_eq!(list.load(&stale, &[1, 2]), None);
        assert!(
            list.model.is_reading(),
            "the new source's read is still running"
        );
        list.load(&next.unwrap(), &[3]);
        assert_eq!(list.ids(), [m(3)]);
        // Nothing shown: nothing read.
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

        // From the top, of the same source, only what it takes.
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

        // Read again: the rows shown stay, though no longer unread. A page more is
        // only of what the filter takes.
        let again = list.model.refresh(&list.listing).unwrap();
        assert_eq!(again.filter.flags, FlagFilter::Unread);
        assert_eq!(again.filter.also, [MessageId(1), MessageId(3)]);
        list.load(&again, &[1, 3]);
        let page = list.model.more(&list.listing);
        assert!(page.is_none(), "no more after a short page");

        // Another source: every message again.
        let (listing, fetch) = list.model.show(Some(Source::Inboxes), FlagFilter::All);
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
        // A refresh while the page is read waits for it.
        assert!(list.model.refresh(&list.listing).is_none());
        let loaded = list.load(&page, &[3]).unwrap();
        assert!(matches!(loaded.rows, Some(Rows::Append(..))) && loaded.again);
        assert_eq!(list.ids(), [m(1), m(2), m(3)]);
        assert!(
            list.model.more(&list.listing).is_none(),
            "no more after that"
        );

        // Read again, the same: nothing to change. At least a page, or what is shown.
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
        // One arrived, and the folder goes on after what is shown.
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
            Some(Source::Outbox(catmail_core::AccountId(1))),
            FlagFilter::All,
        );
        let fetch = fetch.unwrap();
        // Read whole, with no next page to load the rest from.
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
        // A read started before the change still has it: it stays selected. The read
        // the change asks for follows it.
        let before = list.model.refresh(&list.listing).unwrap();
        assert!(list.model.removal_settled(removal, true));
        assert!(list.model.refresh(&list.listing).is_none());
        let loaded = list.load(&before, &[1, 2, 3]).unwrap();
        assert!(loaded.again);
        assert_eq!(list.selected, Some(m(2)));
        // The read after the change: on to the next, and it is no longer checked.
        let after = list.model.refresh(&list.listing).unwrap();
        let loaded = list.load(&after, &[1, 3]).unwrap();
        assert_eq!(loaded.select, Select::Open(m(3)));
        assert_eq!(list.checked, HashSet::from([MessageId(3)]));

        // Gone by itself: nothing is selected.
        let again = list.model.refresh(&list.listing).unwrap();
        assert_eq!(list.load(&again, &[1]).unwrap().select, Select::Clear);
        assert_eq!(list.selected, None);
    }

    #[test]
    fn a_message_a_notification_asked_for_opens_once_listed() {
        let (mut list, first) = List::new();
        list.load(&first, &[1, 2]);
        // Listed: at once.
        assert_eq!(
            list.model.reveal(MessageId(2), &list.listing),
            (Some(m(2)), false)
        );
        // Not yet: the next read has it.
        assert_eq!(list.model.reveal(MessageId(5), &list.listing), (None, true));
        let next = list.model.refresh(&list.listing).unwrap();
        assert_eq!(
            list.load(&next, &[5, 1, 2]).unwrap().select,
            Select::Open(m(5))
        );

        // The read has it, but the rows are as shown: still opens.
        list.model.reveal(MessageId(6), &list.listing);
        let next = list.model.refresh(&list.listing).unwrap();
        list.listing.replace(rows(&[6, 5, 1, 2]), false, &utc());
        let loaded = list.load(&next, &[6, 5, 1, 2]).unwrap();
        assert_eq!((loaded.rows, loaded.select), (None, Select::Open(m(6))));

        // The user opens another row first: it isn't waited for.
        list.model.reveal(MessageId(7), &list.listing);
        list.open(m(1));
        let next = list.model.refresh(&list.listing).unwrap();
        assert_eq!(
            list.load(&next, &[7, 6, 5, 1, 2]).unwrap().select,
            Select::Keep
        );
        // Nor once a read that should have had it didn't.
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
    fn a_key_acts_on_the_messages_checked_or_else_the_one_selected() {
        let (mut list, first) = List::new();
        list.load(&first, &[1, 2, 3]);
        let keyed = |list: &List| -> Vec<i64> {
            let keyed = list.listing.keyed(&list.checked, list.selected);
            keyed.iter().map(|m| m.id.0).collect()
        };
        assert!(keyed(&list).is_empty());
        list.open(m(2));
        assert_eq!(keyed(&list), [2]);
        // Top to bottom, whatever order they were checked in.
        list.checked = HashSet::from([MessageId(3), MessageId(1)]);
        assert_eq!(keyed(&list), [1, 3]);
        // A draft selected isn't a message.
        list.checked.clear();
        list.selected = Some(RowId::Draft(catmail_core::DraftId(2)));
        assert!(keyed(&list).is_empty());
    }

    #[test]
    fn only_the_selected_messages_removal_is_waited_for() {
        let (mut list, first) = List::new();
        list.load(&first, &[1, 2, 3]);
        assert_eq!(list.model.expect_removal(None, &[MessageId(1)]), None);
        list.open(m(2));
        // A row's own command, on another message.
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
        // Nothing found: nothing to read again.
        assert!(
            model
                .found_on_server(&search, Vec::new(), &listing)
                .is_none()
        );
        // Found while the first page is read: with the read that follows it.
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
        // At once, when nothing is read.
        let at_once = model
            .found_on_server(&search, found.clone(), &listing)
            .unwrap();
        model.loaded(&at_once, None, &listing, None, &HashSet::new());
        // The user moved on: not asked, and not read with what was found.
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
        // Another key came: the pause after the first doesn't search.
        assert_eq!(model.paused(first, "lun", place, &listing), None);
        assert_eq!(
            model.paused(second, " lunch ", place, &listing),
            search("lunch")
        );
        // Nothing typed: the place, which is shown already.
        assert_eq!(model.paused(second, "  ", place, &listing), None);
        let (results, _) = model.show(Some(Source::Search("lunch".into())), FlagFilter::All);
        let typed = model.typed();
        assert_eq!(model.paused(typed, "lunch", place, &results), None);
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
        // A day's heading keeps its key as rows come above it, so it moves with them; a
        // day heading a second run has a key of its own.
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

        // The same moment in Beijing: the later one is today there.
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

        // A page read before the zone changed comes after: all the rows go by the new one.
        let mut listing = Listing::new(Some(FOLDER));
        listing.replace(vec![late], true, &london);
        listing.append(vec![earlier], false, &beijing);
        assert_eq!(lines(&listing), in_beijing);

        // Past midnight there, today is another day.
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
