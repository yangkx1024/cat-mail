//! Message list data, paging, day grouping, and row formatting:
//! - [`ListModel`] and [`Listing`]: row fetching, pagination, and day-grouped layout
//! - `selection`: selection preservation across reloads and pending removals or reveals

mod model;
mod selection;

use std::collections::HashMap;
use std::hash::Hash;
use std::rc::Rc;
use std::time::Duration;

use catmail_core::{
    AccountId, DraftId, DraftSummary, FlagFilter, Flags, FolderId, ListQuery, MailClient,
    MessageId, MessageSummary, OutboxEntry, OutboxId, OutboxStatus, SearchQuery,
};
use jiff::civil::Date;

use crate::format::{self, Calendar};
use crate::i18n::Text;
use crate::mailbox::commands::common_flags;
use crate::mailbox::{Place, Source};
use crate::settings::sidebar::SidebarSettings;

pub use model::{Fetch, Line, LineKey, ListModel, Listing, Loaded, Rows, ServerSearch, Typed};
pub use selection::Select;

/// Number of rows fetched per page.
pub const PAGE: u32 = 200;

/// Debounce delay after typing in the search field before running local search.
pub const SEARCH_DELAY: Duration = Duration::from_millis(200);

/// Delay before escalating a search query to IMAP servers.
/// Servers without a full-text index scan the whole folder for each query and serialize
/// subsequent commands, so waiting avoids firing server searches between keystrokes.
pub const SERVER_SEARCH_DELAY: Duration = Duration::from_secs(1);

/// Maximum number of label pills displayed by name on a row before showing a `+N` count.
pub const ROW_LABELS: usize = 2;

#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Message(MessageSummary),
    /// Reference-counted because the reading pane shares the summary, which may contain a
    /// full forwarded message.
    Draft(Rc<DraftSummary>),
    Outbox(OutboxEntry),
}

/// Stable row identifier preserved across list reloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RowId {
    Message(MessageId),
    Draft(DraftId),
    Outbox(OutboxId),
}

impl Row {
    pub fn id(&self) -> RowId {
        match self {
            Row::Message(m) => RowId::Message(m.id),
            Row::Draft(d) => RowId::Draft(d.id),
            Row::Outbox(e) => RowId::Outbox(e.id),
        }
    }

    pub fn message(&self) -> Option<&MessageSummary> {
        match self {
            Row::Message(m) => Some(m),
            _ => None,
        }
    }

    /// Returns whether this is the row of the message `id`, or of its conversation (a list
    /// read by conversation has one row for the messages of each).
    pub fn holds(&self, id: MessageId) -> bool {
        self.message()
            .is_some_and(|m| m.whole().any(|m| m.id == id))
    }

    /// Returns the row's sort timestamp (message date, draft update time, or outbox creation time).
    pub fn date(&self) -> Option<i64> {
        match self {
            Row::Message(m) => m.date,
            Row::Draft(d) => Some(d.updated_at),
            Row::Outbox(e) => Some(e.created_at),
        }
    }
}

/// Fetches a page of rows from `source` using `query`, along with whether more rows may
/// exist. `found_on_server` supplies extra message IDs matched by server-side search
/// (`MailClient::search_server`). Drafts and outbox ignore the query's filter.
pub(crate) async fn fetch(
    client: &MailClient,
    source: &Source,
    sidebar: &SidebarSettings,
    query: ListQuery,
    found_on_server: &[MessageId],
) -> catmail_core::Result<(Vec<Row>, bool)> {
    let limit = query.limit;
    // Returning a full page indicates more rows may follow.
    let page = |messages: Vec<MessageSummary>| {
        let more = messages.len() == limit as usize;
        (messages.into_iter().map(Row::Message).collect(), more)
    };
    Ok(match source {
        Source::Place(Place::Inboxes) => page(client.list_inboxes(None, query).await?),
        Source::Place(Place::Unified(folder)) => {
            page(client.list_unified(folder.clone(), None, query).await?)
        }
        Source::Place(Place::GroupInboxes(group)) => page(
            client
                .list_inboxes(Some(sidebar.accounts_of(*group)), query)
                .await?,
        ),
        Source::Place(Place::GroupUnified { group, folder }) => page(
            client
                .list_unified(folder.clone(), Some(sidebar.accounts_of(*group)), query)
                .await?,
        ),
        Source::Place(Place::Folder(folder)) => page(client.list_messages(*folder, query).await?),
        Source::Search(text) => {
            let mut search = SearchQuery::paged(text.clone(), query);
            search.found_on_server = found_on_server.to_vec();
            page(client.search(search).await?)
        }
        Source::Place(Place::Drafts(account)) => {
            let drafts = client.list_drafts(Some(*account)).await?;
            let mut rows: Vec<Row> = drafts
                .into_iter()
                .map(|draft| Row::Draft(Rc::new(draft)))
                .collect();
            rows.extend(
                client
                    .list_server_drafts(Some(*account))
                    .await?
                    .into_iter()
                    .map(Row::Message),
            );
            rows.sort_by_key(|row| std::cmp::Reverse(row.date()));
            (rows, false)
        }
        Source::Place(Place::UnifiedDrafts(group)) => {
            let mut rows: Vec<Row> = Vec::new();
            let accounts: Option<Vec<AccountId>> = group.map(|group| sidebar.accounts_of(group));
            match accounts {
                None => {
                    rows.extend(
                        client
                            .list_drafts(None)
                            .await?
                            .into_iter()
                            .map(|draft| Row::Draft(Rc::new(draft))),
                    );
                    rows.extend(
                        client
                            .list_server_drafts(None)
                            .await?
                            .into_iter()
                            .map(Row::Message),
                    );
                }
                Some(accounts) => {
                    for account in accounts {
                        rows.extend(
                            client
                                .list_drafts(Some(account))
                                .await?
                                .into_iter()
                                .map(|draft| Row::Draft(Rc::new(draft))),
                        );
                        rows.extend(
                            client
                                .list_server_drafts(Some(account))
                                .await?
                                .into_iter()
                                .map(Row::Message),
                        );
                    }
                }
            }
            rows.sort_by_key(|row| std::cmp::Reverse(row.date()));
            (rows, false)
        }
        Source::Place(Place::Outbox(account)) => {
            let entries = client.list_outbox(Some(*account)).await?;
            // Display newest first to match message lists.
            (entries.into_iter().rev().map(Row::Outbox).collect(), false)
        }
        Source::Place(Place::UnifiedOutbox(group)) => {
            let mut entries = Vec::new();
            match group {
                None => entries.extend(client.list_outbox(None).await?),
                Some(group) => {
                    for account in sidebar.accounts_of(*group) {
                        entries.extend(client.list_outbox(Some(account)).await?);
                    }
                }
            }
            // Outbox ids grow with creation time; display newest first like message dates.
            entries.sort_by_key(|entry| std::cmp::Reverse(entry.id));
            (entries.into_iter().map(Row::Outbox).collect(), false)
        }
    })
}

/// Contiguous run of rows sharing the same day heading.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Day {
    day: Option<Date>,
    label: Text,
    /// Index of the first row in this group (top to bottom).
    start: usize,
    len: usize,
}

/// List rows grouped into contiguous day sections.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Days(Vec<Day>);

impl Days {
    fn new(rows: &[Row], calendar: &Calendar) -> Self {
        let mut days = Self::default();
        days.extend(rows, 0, calendar);
        days
    }

    /// Groups `rows[from..]` into day sections using `calendar`, extending the last section
    /// when consecutive rows share a day. Rows are ordered newest-first, though out-of-order
    /// dates simply start a new heading run.
    fn extend(&mut self, rows: &[Row], from: usize, calendar: &Calendar) {
        for (ix, row) in rows.iter().enumerate().skip(from) {
            let day = calendar.day(row.date());
            match self.0.last_mut() {
                Some(last) if last.day == day => last.len += 1,
                _ => self.0.push(Day {
                    day,
                    label: calendar.heading(day),
                    start: ix,
                    len: 1,
                }),
            }
        }
    }

    fn get(&self, ix: usize) -> Option<&Day> {
        self.0.get(ix)
    }

    fn iter(&self) -> impl Iterator<Item = &Day> {
        self.0.iter()
    }
}

/// Flag filter choices shown in the list header's selection dropdown, in display order.
pub const FILTERS: [FlagFilter; 5] = [
    FlagFilter::All,
    FlagFilter::Read,
    FlagFilter::Unread,
    FlagFilter::Flagged,
    FlagFilter::Unflagged,
];

pub fn filter_label(filter: FlagFilter) -> Text {
    Text::key(match filter {
        FlagFilter::All => "list.filter.all",
        FlagFilter::Read => "list.filter.read",
        FlagFilter::Unread => "list.filter.unread",
        FlagFilter::Flagged => "list.filter.flagged",
        FlagFilter::Unflagged => "list.filter.unflagged",
    })
}

/// Returns the messages the row of `message` stands for, each on its own: the message,
/// and in a list read by conversation the others of its conversation there. What is done
/// to a row is done to these.
pub fn stood_for(message: &MessageSummary) -> Vec<MessageSummary> {
    let mut own = message.clone();
    let others = std::mem::take(&mut own.others);
    std::iter::once(own).chain(others).collect()
}

/// Returns the flags the row of `message` shows: read once every message it stands for
/// is, flagged when one of them is.
pub fn row_flags(message: &MessageSummary) -> Flags {
    // Read as the toggle reads them: only once all are.
    let seen = common_flags(message.whole()).contains(Flags::SEEN);
    let flagged = message.whole().any(|m| m.flags.contains(Flags::FLAGGED));
    let flag = |on: bool, flag| if on { flag } else { Flags::empty() };
    (message.flags).apply(flag(flagged, Flags::FLAGGED), flag(!seen, Flags::SEEN))
}

/// Returns how many messages the row of `message` stands for when it is more than one,
/// to show on the row.
pub fn row_count(message: &MessageSummary) -> Option<usize> {
    (!message.others.is_empty()).then(|| message.others.len() + 1)
}

/// Returns sorted user label names for `message`, excluding `except` (the currently
/// viewed label) and looking up display names in `labels` (`AccountFolders::user_labels`).
pub fn label_names<S: Clone + Ord>(
    labels: &HashMap<FolderId, S>,
    message: &MessageSummary,
    except: Option<FolderId>,
) -> Vec<S> {
    let mut names: Vec<_> = message
        .labels
        .iter()
        .filter(|&&id| Some(id) != except)
        .filter_map(|id| labels.get(id).cloned())
        .collect();
    names.sort();
    names
}

/// Formats `message` recipient addresses using `To`, falling back to `Cc` when `To` is empty.
pub fn recipients(message: &MessageSummary) -> Text {
    let to = if message.to.is_empty() {
        &message.cc
    } else {
        &message.to
    };
    Text::list(to.iter().map(|a| a.email.as_str()))
}

pub fn draft_recipients(draft: &DraftSummary) -> Text {
    let to = format::names(draft.recipients());
    if to.is_empty() {
        Text::key("list.no_recipients")
    } else {
        Text::key("list.to_recipients").arg("recipients", to)
    }
}

/// Formats an outbox entry's recipients for display on its list row.
pub fn outbox_recipients(entry: &OutboxEntry) -> Text {
    Text::key("list.to_recipients").arg("recipients", Text::list(&entry.recipients))
}

/// Builds an accessible screen-reader summary for a message row.
pub fn message_label(
    message: &MessageSummary,
    labels: &[impl AsRef<str>],
    clock: &format::Clock,
) -> Text {
    let flags = row_flags(message);
    let unread = !flags.contains(Flags::SEEN);
    let flagged = flags.contains(Flags::FLAGGED);
    let part = |on: bool, key| if on { Text::key(key) } else { Text::default() };
    let labels = if labels.is_empty() {
        Text::default()
    } else {
        let names = Text::list(labels.iter().map(AsRef::as_ref));
        Text::key("list.a11y.labels").arg("labels", names)
    };
    Text::key("list.a11y.message")
        .arg("sender", format::sender(&message.from))
        .arg("subject", format::subject(message.subject.as_deref()))
        .arg(
            "time",
            format::time(message.date, clock).unwrap_or_default(),
        )
        .arg(
            "count",
            row_count(message).map_or_else(Text::default, |count| {
                Text::key("list.a11y.count").arg("count", count)
            }),
        )
        .arg("unread", part(unread, "list.a11y.unread"))
        .arg("flagged", part(flagged, "list.a11y.flagged"))
        .arg(
            "attachments",
            part(message.has_attachments, "list.a11y.has_attachments"),
        )
        .arg("labels", labels)
}

/// Visual severity for outbox statuses that need user action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Warning,
    Danger,
}

/// Returns the status label and optional severity for an outbox entry.
pub fn outbox_status(entry: &OutboxEntry) -> (Text, Option<Severity>) {
    let text = Text::key(match entry.status {
        OutboxStatus::Queued if entry.attempts > 0 => "outbox.status.waiting_retry",
        OutboxStatus::Queued => "outbox.status.waiting_send",
        OutboxStatus::Sending => "outbox.status.sending",
        OutboxStatus::Accepted => "outbox.status.accepted",
        OutboxStatus::Unsaved => "outbox.status.unsaved",
        OutboxStatus::Unknown => "outbox.status.unknown",
        OutboxStatus::Failed => "outbox.status.failed",
        OutboxStatus::Done => "outbox.status.done",
    });
    let severity = entry.status.needs_user().then_some(match entry.status {
        OutboxStatus::Failed => Severity::Danger,
        _ => Severity::Warning,
    });
    (text, severity)
}

/// Returns what follows the pointer while `messages` are dragged: the subject of one
/// message, or how many there are.
pub fn dragged_label(messages: &[MessageSummary]) -> Text {
    match messages {
        [one] => crate::format::subject(one.subject.as_deref()),
        many => Text::key("list.dragged_count").arg("count", many.len()),
    }
}

/// Returns the empty-state message when `source` yields no rows under `filter`.
pub fn empty_text(source: Option<&Source>, filter: FlagFilter) -> Text {
    Text::key(match source {
        None => "list.empty.no_folder",
        Some(Source::Place(
            Place::Inboxes
            | Place::Unified(_)
            | Place::GroupInboxes(_)
            | Place::GroupUnified { .. }
            | Place::Folder(_),
        )) => match filter {
            FlagFilter::All => "list.empty.all",
            FlagFilter::Read => "list.empty.read",
            FlagFilter::Unread => "list.empty.unread",
            FlagFilter::Flagged => "list.empty.flagged",
            FlagFilter::Unflagged => "list.empty.unflagged",
        },
        Some(Source::Search(_)) => "list.empty.search",
        Some(Source::Place(Place::Drafts(_) | Place::UnifiedDrafts(_))) => "list.empty.drafts",
        Some(Source::Place(Place::Outbox(_) | Place::UnifiedOutbox(_))) => "list.empty.outbox",
    })
}

/// Picks one of six avatar palette indices deterministically from `seed`.
pub fn avatar_hue(seed: &str) -> usize {
    (crate::fnv1a(seed.to_lowercase().bytes()) % 6) as usize
}

/// Returns the uppercase first character of `name` for avatar badges.
pub fn initial(name: &str) -> String {
    name.chars().take(1).collect::<String>().to_uppercase()
}

#[cfg(test)]
mod tests {
    use catmail_core::Address;

    use super::*;
    use crate::fixtures;

    #[test]
    fn a_row_shows_unread_while_one_of_its_messages_is_and_flagged_when_one_is() {
        let message = |id, flags| MessageSummary {
            flags,
            ..fixtures::message(id, 1, 1)
        };
        let mut row = message(3, Flags::SEEN);
        assert_eq!(row_flags(&row), Flags::SEEN);
        assert_eq!(row_count(&row), None);
        row.others = vec![message(2, Flags::FLAGGED), message(1, Flags::SEEN)];
        assert_eq!(row_flags(&row), Flags::FLAGGED);
        assert_eq!(row_count(&row), Some(3));
        row.others[0].flags = Flags::SEEN;
        assert_eq!(row_flags(&row), Flags::SEEN);
        let all: Vec<_> = stood_for(&row).iter().map(|m| m.id.0).collect();
        assert_eq!(all, [3, 2, 1]);
    }

    #[test]
    fn an_outbox_row_says_who_it_goes_to() {
        let mut entry = fixtures::outbox_entry(1, 1, OutboxStatus::Queued);
        entry.recipients = vec!["a@example.com".into(), "b@example.com".into()];
        assert_eq!(
            outbox_recipients(&entry),
            Text::key("list.to_recipients")
                .arg("recipients", Text::list(["a@example.com", "b@example.com"]))
        );
    }

    fn summary(id: i64, date: Option<i64>) -> MessageSummary {
        MessageSummary {
            date,
            ..fixtures::message(id, 1, 1)
        }
    }

    fn message(id: i64, day: Option<&str>) -> Row {
        Row::Message(summary(id, day.map(fixtures::midday)))
    }

    #[test]
    fn rows_are_grouped_by_day() {
        let rows = vec![
            message(1, Some("2020-03-02")),
            message(2, Some("2020-03-02")),
            message(3, Some("2020-03-01")),
            message(4, None),
            message(5, None),
        ];
        let days = Days::new(&rows, &Calendar::now(&jiff::tz::TimeZone::UTC));
        let shape: Vec<_> = days
            .iter()
            .map(|s| (s.label.sketch(), s.start, s.len))
            .collect();
        assert_eq!(
            shape,
            [
                ("[format.day_other_year]".to_owned(), 0, 2),
                ("[format.day_other_year]".to_owned(), 2, 1),
                ("[format.no_date]".to_owned(), 3, 2),
            ]
        );
        let calendar = Calendar::now(&jiff::tz::TimeZone::UTC);
        assert!(Days::new(&[], &calendar).get(0).is_none());
    }

    #[test]
    fn recipients_are_to_or_else_cc() {
        let address = |email: &str| Address {
            name: Some("Name".into()),
            email: email.into(),
        };
        let mut message = summary(1, None);
        message.to = vec![address("a@example.com"), address("b@example.com")];
        message.cc = vec![address("c@example.com")];
        assert_eq!(
            recipients(&message),
            Text::list(["a@example.com", "b@example.com"])
        );
        message.to.clear();
        assert_eq!(recipients(&message), Text::list(["c@example.com"]));
    }

    #[test]
    fn label_names_leave_out_the_label_listed() {
        let labels = HashMap::from([
            (FolderId(1), "Work"),
            (FolderId(2), "Clients"),
            (FolderId(3), "Hidden"),
        ]);
        let mut message = summary(1, None);
        message.labels = vec![FolderId(1), FolderId(2), FolderId(9)];
        assert_eq!(label_names(&labels, &message, None), ["Clients", "Work"]);
        assert_eq!(label_names(&labels, &message, Some(FolderId(2))), ["Work"]);
    }

    #[test]
    fn avatars_keep_their_hue_whatever_the_case() {
        assert_eq!(avatar_hue("A@Example.com"), avatar_hue("a@example.com"));
        assert!(avatar_hue("someone@example.com") < 6);
        assert_eq!(initial("émile"), "É");
        assert_eq!(initial(""), "");
    }
}
