//! Folder and label message list paging, full-text search, message loading, and
//! new-mail detection.

use std::collections::HashMap;
use std::sync::LazyLock;

use catmail_types::{
    AccountId, Address, FlagFilter, Flags, FolderId, FolderKind, FolderRole, ListFilter, ListQuery,
    Message, MessageBody, MessageCursor, MessageId, MessageSummary, SearchQuery, ThreadId,
    UnifiedPart,
};
use rusqlite::{OptionalExtension, Row, named_params, params};

use super::attachments::Attachments;
use super::{Messages, fts};
use crate::Result;
use crate::columns::{id_list, json, parse_opt_text, parse_text, to_json};
use crate::identities::Identities;

/// Summary columns for `messages m`; label IDs use a primary-key lookup on `message_labels`.
pub(super) const SUMMARY_COLUMNS: &str = "m.id, m.account_id, m.folder_id, m.thread_id, m.subject,
    m.from_json, m.to_json, m.cc_json, m.date,
    m.snippet, m.flags, m.has_attachments,
    EXISTS (SELECT 1 FROM pinned_messages p WHERE p.message_id = m.id) AS pinned,
    (SELECT group_concat(folder_id) FROM message_labels WHERE message_id = m.id) AS labels";

/// Matches `messages m` in `:inboxes` (JSON array), including Gmail `All Mail` rows
/// carrying an `INBOX` label.
pub(super) const IN_INBOX: &str = "(m.folder_id IN (SELECT value FROM json_each(:inboxes))
         OR (m.folder_id IN all_mail
             AND EXISTS (SELECT 1 FROM message_labels
                         WHERE message_id = m.id
                           AND folder_id IN (SELECT value FROM json_each(:inboxes)))))";

/// Matches unread `messages m` among `:ids` (`:seen` is `\Seen`) inside `:inboxes`.
static UNREAD_IN_INBOX: LazyLock<String> = LazyLock::new(|| {
    format!("m.id IN (SELECT value FROM json_each(:ids)) AND m.flags & :seen = 0 AND {IN_INBOX}")
});

/// Canonical sort order for lists and search results ([`MessageCursor`]); `list_date`
/// places undated messages last.
pub(super) const NEWEST_FIRST: &str = "list_date DESC, id DESC";

/// Keyset cursor filter after [`cursor_params`] in [`NEWEST_FIRST`] order. Used only by
/// search (which sorts all matches anyway); folder paging avoids scanning every row on the
/// same `list_date`.
const AFTER: &str = "(list_date, id) < (:after_date, :after_id)";

/// Applies [`ListFilter`] flag masks and `:also` kept-in-view IDs to `messages m`.
const FILTERED: &str = "(m.flags & :mask = :want OR m.id IN (SELECT value FROM json_each(:also)))";

/// Binds `:mask`, `:want`, and `:also` for [`FILTERED`].
fn filter_params(filter: &ListFilter) -> (u32, u32, String) {
    let (mask, want) = filter.flags.mask();
    (mask.bits(), want.bits(), to_json(&filter.also))
}

/// The queries that page one kind of list ([`Messages::list`]).
struct Page {
    /// A row for each message.
    messages: Seek,
    /// A row for each conversation ([`ListQuery::by_conversation`]).
    conversations: Seek,
    /// The other messages the list holds of the conversations of the rows `:heads`, each
    /// with its row as `head`, newest first.
    others: String,
}

/// Two-step keyset query: remaining rows on the cursor's `list_date`, then older dates.
/// Unlike [`AFTER`], this seeks directly into the index even across large groups of
/// identical or missing dates.
struct Seek {
    same_date: String,
    older: String,
}

/// Returns `condition`, written for `messages m`, for `messages o`: each `m.` that is
/// the alias, not the end of a longer name.
fn of_other(condition: &str) -> String {
    let mut other = String::with_capacity(condition.len());
    let mut before = ' ';
    let mut rest = condition.chars().peekable();
    while let Some(c) = rest.next() {
        let alias = c == 'm' && rest.peek() == Some(&'.') && !is_name(before);
        other.push(if alias { 'o' } else { c });
        before = c;
    }
    other
}

/// Whether `c` can be part of a name in SQL.
fn is_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Returns the condition that keeps of each conversation the newest message `m` among
/// those the list holds (`listed`) and the filter lets through, so that a list read by
/// conversation is the same rows in the same order with the others left out, and a
/// cursor means what it does in a list of messages.
fn newest_of_its_conversation(listed: &str) -> String {
    format!(
        " AND NOT EXISTS (SELECT 1 FROM messages o INDEXED BY messages_thread
                          WHERE o.thread_id = m.thread_id AND {} AND {}
                            AND (o.list_date, o.id) > (m.list_date, m.id))",
        of_other(listed),
        of_other(FILTERED),
    )
}

/// See [`Page::others`]; `listed` says which messages `m` the list holds.
fn others(listed: &str) -> String {
    format!(
        "SELECT h.id AS head, {SUMMARY_COLUMNS}
         FROM json_each(:heads) j CROSS JOIN messages h ON h.id = j.value
         JOIN messages m INDEXED BY messages_thread ON m.thread_id = h.thread_id
         WHERE m.id <> h.id AND {listed}
         ORDER BY m.list_date DESC, m.id DESC"
    )
}

impl Page {
    /// Builds a [`Page`] seeking on `(date, id)` over `from` matching `filter`; `listed`
    /// is the condition that a message `m` is in the list, whatever `from` joins.
    fn new(from: &str, filter: &str, date: &str, id: &str, listed: &str) -> Self {
        let seek = |only: &str| Seek {
            same_date: format!(
                "SELECT {SUMMARY_COLUMNS} FROM {from}
                 WHERE {filter} AND {FILTERED} AND {date} = :after_date AND {id} < :after_id
                   {only}
                 ORDER BY {id} DESC LIMIT :limit"
            ),
            older: format!(
                "SELECT {SUMMARY_COLUMNS} FROM {from}
                 WHERE {filter} AND {FILTERED} AND {date} < :after_date {only}
                 ORDER BY {date} DESC, {id} DESC LIMIT :limit"
            ),
        };
        Self::of(listed, seek)
    }

    /// Builds the queries of a list that holds the messages `m` that are `listed`, from
    /// `seek`, which is given one more condition to add, or none.
    fn of(listed: &str, seek: impl Fn(&str) -> Seek) -> Self {
        Self {
            messages: seek(""),
            conversations: seek(&newest_of_its_conversation(listed)),
            others: others(listed),
        }
    }

    /// Builds a [`Page`] for selective filters (`Unread`, `Flagged`) using partial indexes
    /// (`messages_unread`, `messages_flagged`) instead of scanning the main list index to the
    /// end when few rows match.
    ///
    /// `taken` must match the partial index's literal predicate (not `:mask` parameters) so
    /// SQLite selects the partial index. `:also` rows are fetched via `CROSS JOIN` by row ID
    /// so SQLite does not scan the folder index for them.
    fn sparse(taken: &str, listed: &str) -> Self {
        let page = |cursor: &str, only: &str| {
            format!(
                "SELECT {SUMMARY_COLUMNS}, m.list_date FROM messages m
                 WHERE {taken} AND {cursor} {only}
                 UNION ALL
                 SELECT {SUMMARY_COLUMNS}, m.list_date
                 FROM json_each(:also) a CROSS JOIN messages m ON m.id = a.value
                 WHERE m.flags & :mask <> :want AND {listed} AND {cursor} {only}"
            )
        };
        let seek = |only: &str| Seek {
            same_date: format!(
                "{} ORDER BY id DESC LIMIT :limit",
                page("m.list_date = :after_date AND m.id < :after_id", only)
            ),
            older: format!(
                "{} ORDER BY list_date DESC, id DESC LIMIT :limit",
                page("m.list_date < :after_date", only)
            ),
        };
        Self::of(listed, seek)
    }
}

/// See [`Messages::new_mail`].
static NEW_MAIL: LazyLock<String> = LazyLock::new(|| {
    let unread_in_inbox = &*UNREAD_IN_INBOX;
    format!("SELECT m.id FROM messages m WHERE {unread_in_inbox} AND m.uid >= :from ORDER BY m.id")
});

/// See [`Messages::arrived`].
static ARRIVED: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT m.id FROM messages m
         WHERE m.id IN (SELECT value FROM json_each(:ids)) AND {IN_INBOX} AND m.uid >= :from
           AND NOT EXISTS (SELECT 1 FROM messages o JOIN folders f ON f.id = o.folder_id
                           WHERE o.account_id = m.account_id
                             AND o.message_id_hdr = m.message_id_hdr
                             AND o.internal_date = m.internal_date
                             AND o.folder_id <> m.folder_id
                             AND f.role IS NOT 'sent' AND f.role IS NOT 'drafts')
         ORDER BY m.id"
    )
});

/// See [`Messages::unread_in_inbox`].
static STILL_NEW: LazyLock<String> = LazyLock::new(|| {
    let unread_in_inbox = &*UNREAD_IN_INBOX;
    format!(
        "SELECT {SUMMARY_COLUMNS} FROM messages m WHERE {unread_in_inbox} ORDER BY {NEWEST_FIRST}"
    )
});

/// Paging queries for a location folder using `messages_folder_date`.
static LIST_FOLDER: LazyLock<Page> =
    LazyLock::new(|| Page::new("messages m", IN_FOLDER, "m.list_date", "m.id", IN_FOLDER));

/// Matches `messages m` in the location `:key`.
const IN_FOLDER: &str = "m.folder_id = :key";

/// Paging queries for a Gmail label using `message_labels_list` (rows in `All Mail`).
static LIST_LABEL: LazyLock<Page> = LazyLock::new(|| {
    Page::new(
        "message_labels l JOIN messages m ON m.id = l.message_id",
        "l.folder_id = :key AND m.folder_id IN all_mail",
        "l.list_date",
        "l.message_id",
        LABELLED,
    )
});

/// Matches `messages m` in `All Mail` carrying Gmail label `:key` (`+` avoids scanning
/// `All Mail`'s index).
const LABELLED: &str = "+m.folder_id IN all_mail
    AND EXISTS (SELECT 1 FROM message_labels WHERE message_id = m.id AND folder_id = :key)";

/// Subquery resolving the account ID for folder `:key`.
const KEY_ACCOUNT: &str = "(SELECT account_id FROM folders WHERE id = :key)";

/// Paging queries for unread messages in a location using `messages_unread`.
static UNREAD_IN_FOLDER: LazyLock<Page> = LazyLock::new(|| {
    Page::sparse(
        "m.folder_id = :key AND m.flags & 1 = 0",
        "m.folder_id = :key",
    )
});

/// Paging queries for unread messages with a Gmail label using `messages_unread` on
/// `All Mail`.
static UNREAD_IN_LABEL: LazyLock<Page> = LazyLock::new(|| {
    Page::sparse(
        &format!(
            "m.folder_id = (SELECT id FROM folders
                            WHERE account_id = {KEY_ACCOUNT} AND kind = 'location'
                              AND role = 'all')
             AND m.flags & 1 = 0 AND {LABELLED}"
        ),
        LABELLED,
    )
});

/// Paging queries for flagged messages in a location using `messages_flagged` (`+`
/// prevents scanning the folder index).
static FLAGGED_IN_FOLDER: LazyLock<Page> = LazyLock::new(|| {
    Page::sparse(
        &format!("m.account_id = {KEY_ACCOUNT} AND m.flags & 2 <> 0 AND +m.folder_id = :key"),
        "m.folder_id = :key",
    )
});

/// Paging queries for flagged messages with a Gmail label using `messages_flagged`.
static FLAGGED_IN_LABEL: LazyLock<Page> = LazyLock::new(|| {
    Page::sparse(
        &format!("m.account_id = {KEY_ACCOUNT} AND m.flags & 2 <> 0 AND {LABELLED}"),
        LABELLED,
    )
});

/// Paging queries for Gmail `Starred` (flagged messages in `All Mail`) via `messages_flagged`.
static LIST_STARRED: LazyLock<Page> =
    LazyLock::new(|| Page::new("messages m", STARRED, "m.list_date", "m.id", STARRED));

/// Matches the messages `m` of account `:key` that Gmail's `Starred` lists.
const STARRED: &str = "m.account_id = :key AND m.flags & 2 <> 0 AND m.folder_id IN all_mail";

/// Matches the messages `m` of account `:key` that are flagged ([`UnifiedPart::Flagged`]).
/// Trash and Junk are left out, as Gmail's `Starred` does.
const FLAGGED: &str = "m.account_id = :key AND m.flags & 2 <> 0
    AND m.folder_id NOT IN gathering
    AND m.folder_id NOT IN (SELECT id FROM folders WHERE role IN ('trash', 'junk'))";

/// Paging queries for the flagged messages of an account using `messages_flagged`.
static LIST_FLAGGED: LazyLock<Page> =
    LazyLock::new(|| Page::new("messages m", FLAGGED, "m.list_date", "m.id", FLAGGED));

/// Matches the messages `m` of Gmail's `All Mail` (`:key`) that are archived
/// ([`UnifiedPart::Archived`]).
const ARCHIVED: &str = "m.folder_id = :key
    AND NOT EXISTS (SELECT 1 FROM message_labels l JOIN folders f ON f.id = l.folder_id
                    WHERE l.message_id = m.id AND f.role IN ('inbox', 'sent', 'drafts'))";

/// Paging queries for the archived messages in `All Mail` using `messages_folder_date`.
static LIST_ARCHIVED: LazyLock<Page> =
    LazyLock::new(|| Page::new("messages m", ARCHIVED, "m.list_date", "m.id", ARCHIVED));

/// Paging queries for the unread ones using `messages_unread`.
static UNREAD_ARCHIVED: LazyLock<Page> =
    LazyLock::new(|| Page::sparse(&format!("{ARCHIVED} AND m.flags & 1 = 0"), ARCHIVED));

/// Paging queries for the flagged ones using `messages_flagged`.
static FLAGGED_ARCHIVED: LazyLock<Page> = LazyLock::new(|| {
    Page::sparse(
        &format!("m.account_id = {KEY_ACCOUNT} AND m.flags & 2 <> 0 AND +{ARCHIVED}"),
        ARCHIVED,
    )
});

/// Scope filter for [`Messages::search`]. On standard accounts, skips virtual gathering
/// folders (`\All`, `\Flagged`) unless `:folder` targets them directly. On Gmail, `All Mail`
/// is a real location while labels and `Starred` filter against `All Mail`.
const SEARCHED: &str = "
    (:folder IS NULL AND m.folder_id NOT IN gathering)
    OR m.folder_id = :folder
    OR (m.folder_id IN all_mail
        AND (EXISTS (SELECT 1 FROM message_labels
                     WHERE message_id = m.id AND folder_id = :folder)
             OR (m.flags & 2 <> 0
                 AND m.account_id IN (SELECT account_id FROM starred WHERE id = :folder))))";

/// Returns `(:after_date, :after_id)`, defaulting to `(i64::MAX, i64::MAX)` when `None`.
fn cursor_params(cursor: Option<MessageCursor>) -> (i64, i64) {
    match cursor {
        // Sentinel value stored in `list_date` for undated messages.
        Some(c) => (c.date.unwrap_or(i64::MIN), c.id.0),
        None => (i64::MAX, i64::MAX),
    }
}

impl Messages<'_> {
    /// Returns unread message IDs in `ids` located in `inbox` with `uid >= from_uid` (the
    /// folder's `UIDNEXT` before they arrived).
    pub fn new_mail(
        &self,
        ids: &[MessageId],
        from_uid: u32,
        inbox: FolderId,
    ) -> Result<Vec<MessageId>> {
        let mut stmt = self.conn.prepare_cached(&NEW_MAIL)?;
        let rows = stmt.query_map(
            named_params! {
                ":ids": to_json(ids),
                ":seen": Flags::SEEN.bits(),
                ":inboxes": to_json(&[inbox]),
                ":from": from_uid,
            },
            |r| Ok(MessageId(r.get(0)?)),
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Returns newly arrived message IDs in `ids` in `inbox` with `uid >= from_uid`, whether
    /// read or unread, for rule evaluation.
    ///
    /// Excludes messages copied or moved from another folder of the same account (which share
    /// `message_id_hdr` and `internal_date`), except copies in `Sent` or `Drafts` because
    /// self-sent mail arrives in `INBOX` with the same `Message-ID` and delivery time.
    pub fn arrived(
        &self,
        ids: &[MessageId],
        from_uid: u32,
        inbox: FolderId,
    ) -> Result<Vec<MessageId>> {
        let mut stmt = self.conn.prepare_cached(&ARRIVED)?;
        let rows = stmt.query_map(
            named_params! {
                ":ids": to_json(ids),
                ":inboxes": to_json(&[inbox]),
                ":from": from_uid,
            },
            |r| Ok(MessageId(r.get(0)?)),
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Returns summaries for messages in `ids` that are still unread in `inboxes`, newest
    /// first, to refresh pending notifications.
    pub fn unread_in_inbox(
        &self,
        ids: &[MessageId],
        inboxes: &[FolderId],
    ) -> Result<Vec<MessageSummary>> {
        let mut stmt = self.conn.prepare_cached(&STILL_NEW)?;
        let rows = stmt.query_map(
            named_params! {
                ":ids": to_json(ids),
                ":seen": Flags::SEEN.bits(),
                ":inboxes": to_json(inboxes),
            },
            summary_from_row,
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Returns a page of messages in `folder` newest first (see [`MessageCursor`]). Gmail
    /// labels list matching messages in `All Mail`; `Starred` lists flagged messages in `All Mail`.
    pub fn list(&self, folder: FolderId, query: &ListQuery) -> Result<Vec<MessageSummary>> {
        let Some((account, kind, role)) = self
            .conn
            .prepare_cached("SELECT account_id, kind, role FROM folders WHERE id = ?1")?
            .query_row([folder.0], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    parse_text::<FolderKind>(r, "kind")?,
                    parse_opt_text::<FolderRole>(r, "role")?,
                ))
            })
            .optional()?
        else {
            return Ok(Vec::new());
        };
        // `Starred` already reads `messages_flagged`, so extra flag filters add no new index.
        let (sql, key) = match (kind, role, query.filter.flags) {
            (FolderKind::Location, _, FlagFilter::Unread) => (&*UNREAD_IN_FOLDER, folder.0),
            (FolderKind::Location, _, FlagFilter::Flagged) => (&*FLAGGED_IN_FOLDER, folder.0),
            (FolderKind::Location, _, _) => (&*LIST_FOLDER, folder.0),
            (FolderKind::Label, Some(FolderRole::Flagged), _) => (&*LIST_STARRED, account),
            (FolderKind::Label, _, FlagFilter::Unread) => (&*UNREAD_IN_LABEL, folder.0),
            (FolderKind::Label, _, FlagFilter::Flagged) => (&*FLAGGED_IN_LABEL, folder.0),
            (FolderKind::Label, _, _) => (&*LIST_LABEL, folder.0),
        };
        self.page(sql, key, query)
    }

    /// Returns a page of what `part` lists, ordered like [`list`](Self::list).
    pub fn list_part(
        &self,
        part: UnifiedPart<'_>,
        query: &ListQuery,
    ) -> Result<Vec<MessageSummary>> {
        match part {
            UnifiedPart::Folder(folder) => self.list(folder.id, query),
            UnifiedPart::Archived(all_mail) => {
                let sql = match query.filter.flags {
                    FlagFilter::Unread => &*UNREAD_ARCHIVED,
                    FlagFilter::Flagged => &*FLAGGED_ARCHIVED,
                    _ => &*LIST_ARCHIVED,
                };
                self.page(sql, all_mail.id.0, query)
            }
            UnifiedPart::Flagged(account) => self.page(&LIST_FLAGGED, account.0, query),
        }
    }

    /// Counts the unread messages `part` lists.
    pub fn count_unread(&self, part: UnifiedPart<'_>) -> Result<u32> {
        let (matches, key) = match part {
            UnifiedPart::Folder(folder) => return Ok(folder.unread_count),
            UnifiedPart::Archived(all_mail) => (ARCHIVED, all_mail.id.0),
            UnifiedPart::Flagged(account) => (FLAGGED, account.0),
        };
        let sql = format!("SELECT count(*) FROM messages m WHERE {matches} AND m.flags & 1 = 0");
        let mut stmt = self.conn.prepare_cached(&sql)?;
        Ok(stmt.query_row(named_params! {":key": key}, |r| r.get(0))?)
    }

    /// Runs the paging queries `sql` with `key`.
    fn page(&self, list: &Page, key: i64, query: &ListQuery) -> Result<Vec<MessageSummary>> {
        let (after_date, after_id) = cursor_params(query.after);
        let (mask, want, also) = filter_params(&query.filter);
        let sql = if query.by_conversation {
            &list.conversations
        } else {
            &list.messages
        };
        let mut same_date = self.conn.prepare_cached(&sql.same_date)?;
        let mut page = same_date
            .query_map(
                named_params! {
                    ":key": key,
                    ":mask": mask,
                    ":want": want,
                    ":also": also,
                    ":after_date": after_date,
                    ":after_id": after_id,
                    ":limit": query.limit,
                },
                summary_from_row,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let left = query.limit - page.len() as u32;
        if left > 0 {
            let mut older = self.conn.prepare_cached(&sql.older)?;
            let rows = older.query_map(
                named_params! {
                    ":key": key,
                    ":mask": mask,
                    ":want": want,
                    ":also": also,
                    ":after_date": after_date,
                    ":limit": left,
                },
                summary_from_row,
            )?;
            page.extend(rows.collect::<rusqlite::Result<Vec<_>>>()?);
        }
        if query.by_conversation {
            self.others(&list.others, key, &mut page)?;
        }
        Ok(page)
    }

    /// Gives each of `rows`, read by conversation, the other messages it stands for.
    fn others(&self, sql: &str, key: i64, rows: &mut [MessageSummary]) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let heads: Vec<MessageId> = rows.iter().map(|m| m.id).collect();
        let mut stmt = self.conn.prepare_cached(sql)?;
        let mut found = stmt.query(named_params! {":key": key, ":heads": to_json(&heads)})?;
        let mut others: HashMap<MessageId, Vec<MessageSummary>> = HashMap::new();
        while let Some(row) = found.next()? {
            let head = MessageId(row.get("head")?);
            others.entry(head).or_default().push(summary_from_row(row)?);
        }
        for row in rows {
            row.others = others.remove(&row.id).unwrap_or_default();
        }
        Ok(())
    }

    /// Merges pages across `parts`, deduplicating shared messages and keeping the top
    /// `query.limit` entries.
    pub fn list_merged<'a>(
        &self,
        parts: impl IntoIterator<Item = UnifiedPart<'a>>,
        query: &ListQuery,
    ) -> Result<Vec<MessageSummary>> {
        let mut merged = Vec::new();
        for part in parts {
            merged.extend(self.list_part(part, query)?);
        }
        // Sort in `NEWEST_FIRST` order matching the cursor.
        merged.sort_unstable_by_key(|m| std::cmp::Reverse(cursor_params(Some(m.cursor()))));
        // Equal dates are sorted by ID, so messages listed in multiple parts deduplicate cleanly.
        merged.dedup_by_key(|m| m.id);
        merged.truncate(query.limit as usize);
        Ok(merged)
    }

    /// Searches messages matching `query` newest first (see [`MessageCursor`]). Searches
    /// headers always, bodies once downloaded, and server-matched IDs in `found_on_server`.
    pub fn search(&self, query: &SearchQuery) -> Result<Vec<MessageSummary>> {
        let blank = query.text.trim().is_empty();
        if blank
            && !query.has_attachments
            && query.since.is_none()
            && query.page.filter.flags == FlagFilter::All
            && query.found_on_server.is_empty()
        {
            return Ok(Vec::new());
        }
        let expr = if blank {
            None
        } else {
            let Some(expr) = fts::match_expression(&query.text) else {
                return Ok(Vec::new());
            };
            Some(expr)
        };
        // Select matching IDs in a CTE before joining summaries and labels; sorting full
        // summaries first is ~1.6x slower on common terms.
        let sql = format!(
            "WITH page AS MATERIALIZED (
                 SELECT m.id, m.list_date FROM messages m
                 WHERE (:expr IS NULL
                        OR m.id IN (SELECT rowid FROM messages_fts WHERE messages_fts MATCH :expr)
                        OR m.id IN (SELECT value FROM json_each(:found)))
                   AND (:attachments = 0 OR m.has_attachments <> 0)
                   AND (:since IS NULL OR m.list_date >= :since)
                   AND (:accounts IS NULL
                        OR m.account_id IN (SELECT value FROM json_each(:accounts)))
                   AND ({SEARCHED})
                   AND {FILTERED}
                   AND {AFTER}
                 ORDER BY {NEWEST_FIRST} LIMIT :limit)
             SELECT {SUMMARY_COLUMNS} FROM page JOIN messages m ON m.id = page.id
             ORDER BY page.list_date DESC, page.id DESC"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let (after_date, after_id) = cursor_params(query.page.after);
        let (mask, want, also) = filter_params(&query.page.filter);
        let rows = stmt.query_map(
            named_params! {
                ":expr": expr,
                ":attachments": query.has_attachments,
                ":since": query.since,
                ":mask": mask,
                ":want": want,
                ":also": also,
                ":found": to_json(&query.found_on_server),
                ":accounts": query.accounts.as_deref().map(to_json),
                ":folder": query.folder.map(|f| f.0),
                ":after_date": after_date,
                ":after_id": after_id,
                ":limit": query.page.limit,
            },
            summary_from_row,
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Returns the addresses in the newest `limit` messages, newest first and with repeats, each
    /// with whether the user wrote to it: a recipient of a message from one of their own
    /// addresses. Junk, Trash and Drafts are left out.
    pub fn address_book(&self, limit: u32) -> Result<Vec<(Address, bool)>> {
        let own = Identities::new(self.conn).own_addresses()?;
        // Only IDs and dates are sorted: this looks at every message, and the rows are large.
        // Gmail's Drafts is a label, looked up for the newest alone.
        let mut stmt = self.conn.prepare_cached(
            "WITH newest AS MATERIALIZED (
                 SELECT id, list_date FROM messages
                 WHERE folder_id NOT IN
                     (SELECT id FROM folders WHERE role IN ('trash', 'junk', 'drafts'))
                 ORDER BY list_date DESC, id DESC LIMIT ?1)
             SELECT m.from_json, m.reply_to_json, m.to_json, m.cc_json
             FROM newest JOIN messages m ON m.id = newest.id
             WHERE NOT EXISTS (SELECT 1 FROM message_labels l JOIN folders f ON f.id = l.folder_id
                               WHERE l.message_id = m.id AND f.role = 'drafts')
             ORDER BY newest.list_date DESC, newest.id DESC",
        )?;
        let mut rows = stmt.query([limit])?;
        let mut found = Vec::new();
        while let Some(row) = rows.next()? {
            let from: Vec<Address> = json(row, "from_json")?;
            let sent = from.iter().any(|a| own.contains(&a.email.to_lowercase()));
            found.extend(from.into_iter().map(|a| (a, false)));
            for (column, written_to) in [
                ("reply_to_json", false),
                ("to_json", sent),
                ("cc_json", sent),
            ] {
                let addresses: Vec<Address> = json(row, column)?;
                found.extend(addresses.into_iter().map(|a| (a, written_to)));
            }
        }
        Ok(found)
    }

    /// Lists locally pinned messages newest first, optionally scoped to `accounts`.
    pub fn list_pinned(
        &self,
        accounts: Option<&[AccountId]>,
        query: &ListQuery,
    ) -> Result<Vec<MessageSummary>> {
        let sql = format!(
            "WITH page AS MATERIALIZED (
                 SELECT m.id, m.list_date FROM messages m
                 JOIN pinned_messages p ON p.message_id = m.id
                 WHERE (:accounts IS NULL
                        OR m.account_id IN (SELECT value FROM json_each(:accounts)))
                   AND {FILTERED}
                   AND {AFTER}
                 ORDER BY {NEWEST_FIRST} LIMIT :limit)
             SELECT {SUMMARY_COLUMNS} FROM page JOIN messages m ON m.id = page.id
             ORDER BY page.list_date DESC, page.id DESC"
        );
        let (after_date, after_id) = cursor_params(query.after);
        let (mask, want, also) = filter_params(&query.filter);
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(
            named_params! {
                ":mask": mask,
                ":want": want,
                ":also": also,
                ":accounts": accounts.map(to_json),
                ":after_date": after_date,
                ":after_id": after_id,
                ":limit": query.limit,
            },
            summary_from_row,
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Pins or unpins `ids`, returning the `(account, folder)` of each affected message so
    /// callers can emit message-change events.
    pub fn set_pinned(
        &self,
        ids: &[MessageId],
        pinned: bool,
        now: i64,
    ) -> Result<Vec<(AccountId, FolderId)>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, account_id, folder_id FROM messages
             WHERE id IN (SELECT value FROM json_each(?1))",
        )?;
        let affected: Vec<(MessageId, AccountId, FolderId)> = stmt
            .query_map([to_json(ids)], |r| {
                Ok((
                    MessageId(r.get(0)?),
                    AccountId(r.get(1)?),
                    FolderId(r.get(2)?),
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut pin = self.conn.prepare_cached(
            "INSERT INTO pinned_messages (message_id, account_id, pinned_at)
             SELECT id, account_id, ?2 FROM messages WHERE id = ?1
             ON CONFLICT (message_id) DO NOTHING",
        )?;
        let mut unpin = self
            .conn
            .prepare_cached("DELETE FROM pinned_messages WHERE message_id = ?1")?;
        let mut changed = Vec::new();
        for (id, account, folder) in affected {
            let n = if pinned {
                pin.execute(params![id.0, now])?
            } else {
                unpin.execute([id.0])?
            };
            if n > 0 {
                changed.push((account, folder));
            }
        }
        Ok(changed)
    }

    /// Returns `(uid, id)` pairs for `uids` in location `folder` in arbitrary order.
    pub fn at_uids(&self, folder: FolderId, uids: &[u32]) -> Result<Vec<(u32, MessageId)>> {
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT uid, id FROM messages
             WHERE folder_id = ?1 AND uid IN (SELECT value FROM json_each(?2))",
        )?;
        let rows = stmt.query_map(rusqlite::params![folder.0, to_json(uids)], |r| {
            Ok((r.get(0)?, MessageId(r.get(1)?)))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Returns summaries for existing messages in `ids` in arbitrary order.
    pub fn summaries(&self, ids: &[MessageId]) -> Result<Vec<MessageSummary>> {
        let sql = format!(
            "SELECT {SUMMARY_COLUMNS} FROM messages m
             WHERE m.id IN (SELECT value FROM json_each(?1))"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map([to_json(ids)], summary_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Loads message `id` with full headers, plus its body and attachments if downloaded.
    pub fn get(&self, id: MessageId) -> Result<Option<Message>> {
        self.load(id, true)
    }

    /// Loads message `id` with full headers without reading its body (`body` is `None`).
    pub fn headers(&self, id: MessageId) -> Result<Option<Message>> {
        self.load(id, false)
    }

    fn load(&self, id: MessageId, with_body: bool) -> Result<Option<Message>> {
        let body = if with_body {
            "b.message_id IS NOT NULL AS has_body, b.text_plain, b.text_html
             FROM messages m LEFT JOIN message_bodies b ON b.message_id = m.id"
        } else {
            "FALSE AS has_body FROM messages m"
        };
        let sql = format!(
            "SELECT {SUMMARY_COLUMNS}, reply_to_json, message_id_hdr, references_hdr, size, {body}
             WHERE m.id = ?1"
        );
        let found = self
            .conn
            .query_row(&sql, [id.0], |row| {
                let body = row
                    .get::<_, bool>("has_body")?
                    .then(|| -> rusqlite::Result<_> {
                        Ok(MessageBody {
                            text: row.get("text_plain")?,
                            html: row.get("text_html")?,
                            attachments: Vec::new(),
                        })
                    })
                    .transpose()?;
                Ok(Message {
                    summary: summary_from_row(row)?,
                    reply_to: json(row, "reply_to_json")?,
                    message_id: row.get("message_id_hdr")?,
                    references: id_list(row, "references_hdr")?,
                    size: row.get("size")?,
                    body,
                })
            })
            .optional()?;
        let Some(mut message) = found else {
            return Ok(None);
        };
        if let Some(body) = &mut message.body {
            body.attachments = Attachments::new(self.conn).list(id)?;
        }
        Ok(Some(message))
    }
}

pub(super) fn summary_from_row(row: &Row<'_>) -> rusqlite::Result<MessageSummary> {
    Ok(MessageSummary {
        id: MessageId(row.get("id")?),
        account_id: AccountId(row.get("account_id")?),
        folder_id: FolderId(row.get("folder_id")?),
        thread_id: ThreadId(row.get("thread_id")?),
        subject: row.get("subject")?,
        from: json(row, "from_json")?,
        to: json(row, "to_json")?,
        cc: json(row, "cc_json")?,
        date: row.get("date")?,
        snippet: row.get("snippet")?,
        flags: Flags::from_bits(row.get("flags")?),
        has_attachments: row.get("has_attachments")?,
        pinned: row.get("pinned")?,
        labels: row
            .get::<_, Option<String>>("labels")?
            .map(|ids| {
                ids.split(',')
                    .filter_map(|id| id.parse().ok())
                    .map(FolderId)
                    .collect()
            })
            .unwrap_or_default(),
        others: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use catmail_types::{
        AccountId, AccountMode, Flags, FolderId, FolderRole, GmailLabel, ListFilter, ListQuery,
        MessageCursor, MessageId, MessageSummary, SearchQuery,
    };

    use super::*;
    use crate::Store;
    use crate::folders::RemoteFolder;
    use crate::messages::NewMessage;

    use crate::messages::fixtures::{
        body, copy, folders, inbox, inserted, labelled, message, setup, user,
    };
    use crate::test_util::{self, gmail};

    #[test]
    fn pages_follow_the_last_row_across_equal_and_missing_dates() {
        let (store, account, folder) = setup();
        // Inserted as row IDs 1 through 6.
        let dates = [
            Some(2_000),
            None,
            Some(3_000),
            Some(2_000),
            None,
            Some(1_000),
        ];
        let batch: Vec<_> = (1..)
            .zip(dates)
            .map(|(uid, date)| NewMessage {
                internal_date: None,
                ..message(uid, date, Flags::empty())
            })
            .collect();
        store
            .write(|db| db.messages().upsert(account, folder.id, &batch))
            .unwrap();
        let ids = |rows: Vec<MessageSummary>| rows.iter().map(|m| m.id.0).collect::<Vec<_>>();
        let list = |limit, after| {
            let query = ListQuery {
                after,
                ..ListQuery::new(limit)
            };
            store
                .read(|db| db.messages().list(folder.id, &query))
                .unwrap()
        };
        let search = |limit, after| {
            let page = ListQuery {
                after,
                ..ListQuery::new(limit)
            };
            let query = SearchQuery::paged("subject", page);
            ids(store.read(|db| db.messages().search(&query)).unwrap())
        };

        // Order: newest first, equal dates by ID descending, undated messages last.
        let all = list(10, None);
        let order = [3, 4, 1, 6, 5, 2];
        assert_eq!(ids(all.clone()), order);
        assert_eq!(search(10, None), order);
        for (ix, m) in all.iter().enumerate() {
            let page = ids(list(2, Some(m.cursor())));
            assert_eq!(
                page,
                order[ix + 1..].iter().take(2).copied().collect::<Vec<_>>(),
                "after {}",
                m.id.0
            );
            assert_eq!(search(2, Some(m.cursor())), page, "after {}", m.id.0);
        }

        // Inserting a newer message and deleting an earlier one leaves the cursor stable for
        // subsequent pages.
        store
            .write(|db| {
                db.messages().upsert(
                    account,
                    folder.id,
                    &[message(7, Some(5_000), Flags::empty())],
                )?;
                db.messages().delete_uids(folder.id, &[3])
            })
            .unwrap();
        assert_eq!(ids(list(2, Some(all[1].cursor()))), [1, 6]);
        assert_eq!(ids(list(10, None)), [7, 4, 1, 6, 5, 2]);
    }

    #[test]
    fn a_condition_is_rewritten_for_the_other_message_by_its_alias_alone() {
        assert_eq!(
            of_other("m.flags & 2 <> 0 AND +m.folder_id = :key AND (m.id, tm.id) < (am.id, 1)"),
            "o.flags & 2 <> 0 AND +o.folder_id = :key AND (o.id, tm.id) < (am.id, 1)"
        );
    }

    #[test]
    fn every_list_can_be_read_by_conversation() {
        let (store, _, _) = setup();
        let lists = [
            &*LIST_FOLDER,
            &*LIST_LABEL,
            &*UNREAD_IN_FOLDER,
            &*UNREAD_IN_LABEL,
            &*FLAGGED_IN_FOLDER,
            &*FLAGGED_IN_LABEL,
            &*LIST_STARRED,
            &*LIST_FLAGGED,
            &*LIST_ARCHIVED,
            &*UNREAD_ARCHIVED,
            &*FLAGGED_ARCHIVED,
        ];
        store
            .read(|db| {
                let conn = db.messages().conn;
                for list in lists {
                    for sql in [
                        &list.conversations.same_date,
                        &list.conversations.older,
                        &list.others,
                    ] {
                        conn.prepare(sql)?;
                    }
                }
                Ok(())
            })
            .unwrap();
    }

    fn merged(store: &Store, folders: &[FolderId], query: &ListQuery) -> Vec<MessageSummary> {
        store
            .read(|db| {
                let mut listed = Vec::new();
                for &id in folders {
                    listed.extend(db.folders().get(id)?);
                }
                db.messages()
                    .list_merged(listed.iter().map(UnifiedPart::Folder), query)
            })
            .unwrap()
    }

    #[test]
    fn folders_listed_together_page_as_one_list() {
        let (store, account, folder) = setup();
        let other = test_util::account(&store, "b@example.com");
        let other_folder = inbox(&store, other).id;
        // IDs 1..=3 in `folder`, 4..=6 in `other_folder`.
        let batch = |dates: [Option<i64>; 3]| -> Vec<NewMessage> {
            (1..)
                .zip(dates)
                .map(|(uid, date)| NewMessage {
                    internal_date: None,
                    ..message(uid, date, Flags::empty())
                })
                .collect()
        };
        store
            .write(|db| {
                db.messages().upsert(
                    account,
                    folder.id,
                    &batch([Some(3_000), None, Some(1_000)]),
                )?;
                db.messages().upsert(
                    other,
                    other_folder,
                    &batch([Some(2_000), Some(3_000), None]),
                )
            })
            .unwrap();
        let list = |limit, after| {
            let query = ListQuery {
                after,
                ..ListQuery::new(limit)
            };
            merged(&store, &[folder.id, other_folder], &query)
        };
        let ids = |rows: &[MessageSummary]| rows.iter().map(|m| m.id.0).collect::<Vec<_>>();

        let all = list(10, None);
        let order = [5, 1, 4, 3, 6, 2];
        assert_eq!(ids(&all), order);
        for (ix, m) in all.iter().enumerate() {
            let page = list(2, Some(m.cursor()));
            let expected: Vec<_> = order[ix + 1..].iter().take(2).copied().collect();
            assert_eq!(ids(&page), expected, "after {}", m.id.0);
        }
        // Duplicate folder IDs only list each message once.
        let twice = merged(&store, &[folder.id, folder.id], &ListQuery::new(10));
        assert_eq!(ids(&twice), [1, 3, 2]);
    }

    /// Verifies that paging across large same-date groups seeks directly to the cursor without
    /// scanning earlier rows.
    #[test]
    fn a_page_seeks_to_its_cursor() {
        let (store, account, folder) = setup();
        let batch: Vec<_> = (1..=2_000)
            .map(|uid| message(uid, Some(1_000), Flags::empty()))
            .chain([message(2_001, Some(500), Flags::empty())])
            .collect();
        store
            .write(|db| db.messages().upsert(account, folder.id, &batch))
            .unwrap();
        // Target the oldest row in the group (`id = 2`), expecting `id = 1` and `2_001` next.
        let second = MessageCursor {
            date: Some(1_000),
            id: MessageId(2),
        };
        let query = ListQuery {
            after: Some(second),
            ..ListQuery::new(2)
        };
        let page = store
            .read(|db| db.messages().list(folder.id, &query))
            .unwrap();
        let ids: Vec<_> = page.iter().map(|m| m.id.0).collect();
        assert_eq!(ids, [1, 2_001]);

        // Measure SQLite VM steps at the start vs. end of the group (`reset_status` resets
        // accumulated counts on cached statements).
        let work = |after| {
            store
                .read(|db| {
                    let steps = |sql: &str| -> Result<i32> {
                        let stmt = db.conn.prepare_cached(sql)?;
                        Ok(stmt.reset_status(rusqlite::StatementStatus::VmStep))
                    };
                    steps(&LIST_FOLDER.messages.same_date)?;
                    steps(&LIST_FOLDER.messages.older)?;
                    let query = ListQuery {
                        after: Some(after),
                        ..ListQuery::new(2)
                    };
                    db.messages().list(folder.id, &query)?;
                    Ok(steps(&LIST_FOLDER.messages.same_date)?
                        + steps(&LIST_FOLDER.messages.older)?)
                })
                .unwrap()
        };
        let first = MessageCursor {
            date: Some(1_000),
            id: MessageId(2_000),
        };
        let (start, end) = (work(first), work(second));
        assert!(
            end <= start * 2,
            "{end} steps at the end, {start} at the start"
        );
    }

    #[test]
    fn lists_and_searches_only_what_the_filter_takes() {
        use catmail_types::FlagFilter;

        let (store, account, folder) = setup();
        let batch = [
            message(1, Some(100), Flags::SEEN),
            message(2, Some(200), Flags::empty()),
            message(3, Some(300), Flags::SEEN | Flags::FLAGGED),
            message(4, Some(400), Flags::empty()),
        ];
        store
            .write(|db| db.messages().upsert(account, folder.id, &batch))
            .unwrap();
        let subjects = |messages: Vec<MessageSummary>| -> Vec<String> {
            messages.into_iter().map(|m| m.subject.unwrap()).collect()
        };
        let page = |filter: &ListFilter, limit, after| {
            let query = ListQuery {
                limit,
                after,
                filter: filter.clone(),
                by_conversation: false,
            };
            store
                .read(|db| db.messages().list(folder.id, &query))
                .unwrap()
        };
        let list = |filter: &ListFilter, limit, after| subjects(page(filter, limit, after));
        let only = |flags| list(&ListFilter::new(flags), 10, None);
        assert_eq!(only(FlagFilter::All).len(), 4);
        assert_eq!(only(FlagFilter::Unread), ["subject 4", "subject 2"]);
        assert_eq!(only(FlagFilter::Read), ["subject 3", "subject 1"]);
        assert_eq!(only(FlagFilter::Flagged), ["subject 3"]);
        assert_eq!(
            only(FlagFilter::Unflagged),
            ["subject 4", "subject 2", "subject 1"]
        );

        // Pages advance only through rows matching the filter.
        let unread = ListFilter::new(FlagFilter::Unread);
        let first = page(&unread, 1, None);
        assert_eq!(list(&unread, 1, Some(first[0].cursor())), ["subject 2"]);

        // A row in `also` that became read stays in its original position.
        let read_since = page(&ListFilter::default(), 10, None)
            .into_iter()
            .find(|m| m.subject.as_deref() == Some("subject 3"))
            .unwrap()
            .id;
        let kept = ListFilter {
            flags: FlagFilter::Unread,
            also: vec![read_since],
        };
        assert_eq!(
            list(&kept, 10, None),
            ["subject 4", "subject 3", "subject 2"]
        );
        let query = ListQuery {
            filter: kept,
            ..ListQuery::new(10)
        };
        assert_eq!(subjects(merged(&store, &[folder.id], &query)).len(), 3);

        let mut query = SearchQuery::new("alice");
        query.page.filter = ListFilter::new(FlagFilter::Flagged);
        let found = store.read(|db| db.messages().search(&query)).unwrap();
        assert_eq!(subjects(found), ["subject 3"]);
    }

    /// Verifies that `Unread` and `Flagged` filters use their partial indexes and match
    /// in-memory filtering across pages, including `also` rows scoped to the folder.
    #[test]
    fn unread_and_flagged_page_like_the_whole_list() {
        let store = test_util::store();
        let standard = test_util::account(&store, "b@example.com");
        let o = folders(&store, standard, &[("INBOX", None), ("Archive", None)]);
        let (unread, read) = (Flags::empty(), Flags::SEEN);
        let flagged = Flags::FLAGGED;
        let put = |account, folder: FolderId, messages: &[NewMessage]| {
            store
                .write(|db| db.messages().upsert(account, folder, messages))
                .unwrap()
                .added
        };
        let undated = |uid, flags| NewMessage {
            internal_date: None,
            ..message(uid, None, flags)
        };
        // Mix equal dates and missing dates so pages split mid-date.
        let mut ids = put(
            standard,
            o["INBOX"],
            &[
                message(1, Some(100), unread),
                message(2, Some(100), read),
                message(3, Some(100), unread | flagged),
                undated(4, unread),
                undated(5, read | flagged),
                message(6, Some(200), read),
            ],
        );
        ids.extend(put(
            standard,
            o["Archive"],
            &[message(7, Some(100), unread | flagged)],
        ));
        let (gmail, g) = gmail(&store);
        let work = || vec![user("Work")];
        ids.extend(put(
            gmail,
            g["[Gmail]/All Mail"],
            &[
                labelled(20, unread, work()),
                labelled(21, read | flagged, work()),
                labelled(22, unread | flagged, vec![]),
                labelled(23, read, work()),
                labelled(24, unread | flagged, work()),
            ],
        ));
        ids.extend(put(
            gmail,
            g["[Gmail]/Trash"],
            &[labelled(40, unread | flagged, work())],
        ));

        let page = |folder, filter: &ListFilter, limit, after| {
            let query = ListQuery {
                limit,
                after,
                filter: filter.clone(),
                by_conversation: false,
            };
            store.read(|db| db.messages().list(folder, &query)).unwrap()
        };
        for folder in [o["INBOX"], g["Work"], g["[Gmail]/Starred"]] {
            let whole = page(folder, &ListFilter::default(), 50, None);
            for flags in [FlagFilter::Unread, FlagFilter::Flagged] {
                // Passing all IDs from both accounts in `also` only keeps rows belonging to the folder.
                for also in [vec![], ids.clone()] {
                    let filter = ListFilter {
                        flags,
                        also: also.clone(),
                    };
                    let (mask, want) = flags.mask();
                    let expected: Vec<_> = whole
                        .iter()
                        .filter(|m| m.flags.intersection(mask) == want || also.contains(&m.id))
                        .map(|m| m.id)
                        .collect();
                    let mut listed = Vec::new();
                    let mut after = None;
                    while let [last] = &page(folder, &filter, 1, after)[..] {
                        after = Some(last.cursor());
                        listed.push(last.id);
                    }
                    assert_eq!(listed, expected, "{folder:?} {flags:?} also {also:?}");
                    assert_eq!(
                        page(folder, &filter, 50, None)
                            .iter()
                            .map(|m| m.id)
                            .collect::<Vec<_>>(),
                        expected,
                    );
                }
            }
        }
        let subjects = |folder, flags| {
            page(folder, &ListFilter::new(flags), 50, None)
                .into_iter()
                .map(|m| m.subject.unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            subjects(o["INBOX"], FlagFilter::Unread),
            ["subject 3", "subject 1", "subject 4"]
        );
        assert_eq!(
            subjects(o["INBOX"], FlagFilter::Flagged),
            ["subject 3", "subject 5"]
        );
        assert_eq!(
            subjects(g["Work"], FlagFilter::Unread),
            ["subject 24", "subject 20"]
        );
        assert_eq!(
            subjects(g["Work"], FlagFilter::Flagged),
            ["subject 24", "subject 21"]
        );
    }

    #[test]
    fn the_address_book_tells_whom_the_user_wrote_to() {
        let store = test_util::store();
        let account = test_util::account(&store, "me@example.com");
        let f = folders(
            &store,
            account,
            &[
                ("INBOX", Some(FolderRole::Inbox)),
                ("Sent", Some(FolderRole::Sent)),
                ("Junk", Some(FolderRole::Junk)),
                ("Trash", Some(FolderRole::Trash)),
                ("Drafts", Some(FolderRole::Drafts)),
            ],
        );
        let to = |email: &str| {
            vec![Address {
                name: None,
                email: email.into(),
            }]
        };
        let mail = |uid: u32, from: &str, recipient: &str| NewMessage {
            from: to(from),
            to: to(recipient),
            ..message(uid, Some(uid.into()), Flags::empty())
        };
        for (folder, message) in [
            ("INBOX", mail(1, "news@example.com", "me@example.com")),
            ("Sent", mail(2, "Me@Example.com", "bob@example.com")),
            ("Junk", mail(3, "junk@example.com", "me@example.com")),
            ("Trash", mail(4, "trash@example.com", "me@example.com")),
            ("Drafts", mail(5, "me@example.com", "half@example.co")),
        ] {
            store
                .write(|db| db.messages().upsert(account, f[folder], &[message]))
                .unwrap();
        }
        let book = |limit| {
            store
                .read(|db| db.messages().address_book(limit))
                .unwrap()
                .into_iter()
                .map(|(a, written_to)| (a.email, written_to))
                .collect::<Vec<_>>()
        };
        let sent = [
            ("Me@Example.com".to_owned(), false),
            ("bob@example.com".to_owned(), true),
        ];
        let received = [
            ("news@example.com".to_owned(), false),
            ("me@example.com".to_owned(), false),
        ];
        assert_eq!(book(1), sent);
        assert_eq!(book(10), [sent, received].concat());

        // On Gmail, Drafts is a label of messages in All Mail.
        let gmail = test_util::account(&store, "me@gmail.com");
        let remote = [
            ("All Mail", FolderRole::All, FolderKind::Location),
            ("Gmail Drafts", FolderRole::Drafts, FolderKind::Label),
        ]
        .map(|(name, role, kind)| RemoteFolder {
            remote_name: name.into(),
            name: name.into(),
            delimiter: None,
            role: Some(role),
            kind,
            selectable: true,
            inferiors: true,
        });
        store
            .write(|db| {
                db.reconcile_folders(gmail, &remote)?;
                let all_mail = db.folders().list(gmail)?;
                let all_mail = all_mail.iter().find(|f| f.name == "All Mail").unwrap().id;
                let draft = NewMessage {
                    from: to("me@gmail.com"),
                    to: to("half@example.co"),
                    ..labelled(
                        20,
                        Flags::empty(),
                        vec![GmailLabel::System(FolderRole::Drafts)],
                    )
                };
                db.messages().upsert(gmail, all_mail, &[draft])
            })
            .unwrap();
        assert_eq!(book(10).len(), 4);
    }

    #[test]
    fn flagged_and_archived_messages_are_listed_and_counted_wherever_they_are() {
        let store = test_util::store();
        let standard = test_util::account(&store, "b@example.com");
        let o = folders(
            &store,
            standard,
            &[
                ("INBOX", Some(FolderRole::Inbox)),
                ("Kept", None),
                ("Trash", Some(FolderRole::Trash)),
                ("Flagged", Some(FolderRole::Flagged)),
            ],
        );
        let (gmail, g) = gmail(&store);
        store
            .write(|db| db.accounts().set_mode(gmail, AccountMode::Gmail))
            .unwrap();
        let put = |account, folder: FolderId, messages: &[NewMessage]| {
            store
                .write(|db| db.messages().upsert(account, folder, messages))
                .unwrap();
        };
        let (unread, read, flagged) = (Flags::empty(), Flags::SEEN, Flags::FLAGGED);
        put(
            standard,
            o["INBOX"],
            &[
                message(1, Some(100), flagged),
                message(2, Some(200), unread),
                message(3, Some(300), read | flagged),
            ],
        );
        put(standard, o["Kept"], &[message(4, Some(200), flagged)]);
        for folder in ["Trash", "Flagged"] {
            put(standard, o[folder], &[message(5, Some(500), flagged)]);
        }
        let inbox = || vec![GmailLabel::System(FolderRole::Inbox)];
        put(
            gmail,
            g["[Gmail]/All Mail"],
            &[
                labelled(20, unread | flagged, inbox()),
                labelled(21, unread, vec![]),
                labelled(22, read, vec![user("Work")]),
                labelled(23, read | flagged, vec![]),
                labelled(24, read, [inbox(), vec![user("Work")]].concat()),
            ],
        );
        put(
            gmail,
            g["[Gmail]/Trash"],
            &[labelled(40, unread | flagged, vec![])],
        );

        let all_mail = store
            .read(|db| db.folders().get(g["[Gmail]/All Mail"]))
            .unwrap()
            .unwrap();
        // Lists by pages of one, which must match a single page of everything.
        let listed = |part, flags| -> Vec<String> {
            let page = |limit, after| {
                let query = ListQuery {
                    limit,
                    after,
                    filter: ListFilter::new(flags),
                    by_conversation: false,
                };
                store
                    .read(|db| db.messages().list_part(part, &query))
                    .unwrap()
            };
            let mut paged = Vec::new();
            while let [next] = &page(1, paged.last().map(MessageSummary::cursor))[..] {
                paged.push(next.clone());
            }
            assert_eq!(paged, page(50, None), "{part:?} {flags:?}");
            let uid = |m: MessageSummary| m.subject.unwrap().replace("subject ", "");
            paged.into_iter().map(uid).collect()
        };
        let archived = UnifiedPart::Archived(&all_mail);
        let (mine, starred) = (UnifiedPart::Flagged(standard), UnifiedPart::Flagged(gmail));
        #[rustfmt::skip]
        let cases: [(_, _, &[&str]); 7] = [
            (mine, FlagFilter::All, &["3", "4", "1"]),
            (mine, FlagFilter::Unread, &["4", "1"]),
            (starred, FlagFilter::All, &["23", "20"]),
            (archived, FlagFilter::All, &["23", "22", "21"]),
            (archived, FlagFilter::Read, &["23", "22"]),
            (archived, FlagFilter::Unread, &["21"]),
            (archived, FlagFilter::Flagged, &["23"]),
        ];
        for (part, flags, expected) in cases {
            assert_eq!(listed(part, flags), expected, "{part:?} {flags:?}");
        }
        let count = |part| store.read(|db| db.messages().count_unread(part)).unwrap();
        assert_eq!([count(mine), count(starred), count(archived)], [2, 1, 1]);
    }

    #[test]
    fn search_filters_by_account_and_folder() {
        let (store, account, folder) = setup();
        let other = test_util::account(&store, "b@example.com");
        let other_folder = inbox(&store, other).id;
        store
            .write(|db| {
                db.messages()
                    .upsert(account, folder.id, &[message(1, Some(1), Flags::empty())])?;
                db.messages()
                    .upsert(other, other_folder, &[message(7, Some(2), Flags::empty())])
            })
            .unwrap();

        let run = |account: Option<AccountId>, folder| {
            let mut q = SearchQuery::new("alice");
            q.accounts = account.map(|a| vec![a]);
            q.folder = folder;
            store
                .read(|db| db.messages().search(&q))
                .unwrap()
                .into_iter()
                .map(|m| m.subject.unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(run(None, None), ["subject 7", "subject 1"]);
        assert_eq!(run(Some(account), None), ["subject 1"]);
        assert_eq!(run(None, Some(other_folder)), ["subject 7"]);
        assert!(run(Some(account), Some(other_folder)).is_empty());

        let within = |accounts: Vec<AccountId>| {
            let mut q = SearchQuery::new("alice");
            q.accounts = Some(accounts);
            store.read(|db| db.messages().search(&q)).unwrap().len()
        };
        assert_eq!(within(vec![other]), 1);
        assert_eq!(within(vec![account, other]), 2);
        // Empty account slice matches nothing, not everything.
        assert_eq!(within(Vec::new()), 0);
    }

    #[test]
    fn summaries_of_the_messages_that_exist() {
        let (store, account, folder) = setup();
        store
            .write(|db| {
                db.messages()
                    .upsert(account, folder.id, &[message(1, None, Flags::empty())])
            })
            .unwrap();
        let id = store
            .read(|db| db.messages().list(folder.id, &ListQuery::new(1)))
            .unwrap()[0]
            .id;
        let found = store
            .read(|db| db.messages().summaries(&[id, MessageId(999)]))
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].id, found[0].account_id), (id, account));
    }

    #[test]
    fn search_finds_each_message_once_where_it_is() {
        let store = test_util::store();
        // Dovecot virtual `\All` and `\Flagged` mirror messages from other folders.
        let standard = test_util::account(&store, "b@example.com");
        let o = folders(
            &store,
            standard,
            &[
                ("INBOX", Some(FolderRole::Inbox)),
                ("Kept", None),
                ("All", Some(FolderRole::All)),
                ("Flagged", Some(FolderRole::Flagged)),
            ],
        );
        let (gmail, g) = gmail(&store);
        store
            .write(|db| db.accounts().set_mode(gmail, AccountMode::Gmail))
            .unwrap();
        let put = |account, folder: FolderId, messages: &[NewMessage]| {
            store
                .write(|db| db.messages().upsert(account, folder, messages))
                .unwrap();
        };
        for folder in ["INBOX", "Kept", "All", "Flagged"] {
            put(standard, o[folder], &[copy(10, Some("same"))]);
        }
        let work = || vec![user("Work")];
        put(
            gmail,
            g["[Gmail]/All Mail"],
            &[
                labelled(20, Flags::empty(), work()),
                labelled(30, Flags::FLAGGED, vec![]),
            ],
        );
        put(
            gmail,
            g["[Gmail]/Trash"],
            &[labelled(40, Flags::FLAGGED, work())],
        );

        let names: HashMap<FolderId, &str> = g
            .iter()
            .map(|(&name, &id)| (id, name))
            .chain(o.iter().map(|(name, &id)| (id, name.as_str())))
            .collect();
        // Collect all `(subject, folder_name)` pairs across pages of `limit`.
        let run = |account, folder, limit| {
            let mut found = Vec::new();
            let mut after = None;
            loop {
                let mut q = SearchQuery::new("alice");
                (q.accounts, q.folder, q.page.limit, q.page.after) =
                    (Some(vec![account]), folder, limit, after);
                let page = store.read(|db| db.messages().search(&q)).unwrap();
                let Some(last) = page.last() else {
                    return found;
                };
                after = Some(last.cursor());
                found.extend(
                    page.iter()
                        .map(|m| (m.subject.clone().unwrap(), names[&m.folder_id])),
                );
            }
        };
        let s = |uid: u32, folder| (format!("subject {uid}"), folder);
        // Separate mailbox copies stay separate, while virtual gathering folders are excluded
        // unless targeted explicitly.
        let both = [s(10, "Kept"), s(10, "INBOX")];
        assert_eq!(run(standard, None, 50), both);
        assert_eq!(run(standard, None, 1), both);
        assert_eq!(run(standard, Some(o["All"]), 50), [s(10, "All")]);
        // On Gmail, `All Mail` holds locations while labels and `Starred` search within `All Mail`.
        let all_mail = "[Gmail]/All Mail";
        let everything = [s(40, "[Gmail]/Trash"), s(30, all_mail), s(20, all_mail)];
        assert_eq!(run(gmail, None, 50), everything);
        assert_eq!(run(gmail, None, 1), everything);
        assert_eq!(run(gmail, Some(g["Work"]), 50), [s(20, all_mail)]);
        assert_eq!(
            run(gmail, Some(g["[Gmail]/Starred"]), 50),
            [s(30, all_mail)]
        );
    }

    #[test]
    fn what_the_server_found_is_searched_where_search_looks() {
        let store = test_util::store();
        let standard = test_util::account(&store, "b@example.com");
        let o = folders(
            &store,
            standard,
            &[
                ("INBOX", Some(FolderRole::Inbox)),
                ("Kept", None),
                ("All", Some(FolderRole::All)),
                ("Flagged", Some(FolderRole::Flagged)),
            ],
        );
        let (gmail, g) = gmail(&store);
        store
            .write(|db| {
                db.accounts().set_mode(gmail, AccountMode::Gmail)?;
                let messages = db.messages();
                messages.upsert(standard, o["INBOX"], &[copy(10, None), copy(11, None)])?;
                messages.upsert(standard, o["Kept"], &[copy(12, None)])?;
                messages.upsert(standard, o["All"], &[copy(13, None)])?;
                messages.upsert(
                    gmail,
                    g["[Gmail]/All Mail"],
                    &[labelled(20, Flags::empty(), vec![user("Work")])],
                )?;
                messages.upsert(
                    gmail,
                    g["[Gmail]/Trash"],
                    &[labelled(21, Flags::empty(), vec![])],
                )?;
                messages.upsert(
                    gmail,
                    g["[Gmail]/Spam"],
                    &[labelled(22, Flags::empty(), vec![])],
                )
            })
            .unwrap();
        let id = |folder, uid| test_util::message_id(&store, folder, uid);
        let (ten, eleven, twelve) = (id(o["INBOX"], 10), id(o["INBOX"], 11), id(o["Kept"], 12));
        let twenty = id(g["[Gmail]/All Mail"], 20);

        // `without_body` excludes messages with bodies, other `UIDVALIDITY`s, and missing UIDs.
        store
            .write(|db| db.messages().store_body(eleven, &body()))
            .unwrap();
        let without_body = |folder, uidvalidity, uids: &[u32], limit| {
            store
                .read(|db| db.messages().without_body(folder, uidvalidity, uids, limit))
                .unwrap()
        };
        assert_eq!(without_body(o["INBOX"], 1, &[10, 11, 99], 9), [ten]);
        assert!(without_body(o["INBOX"], 2, &[10], 9).is_empty());
        assert!(without_body(o["Kept"], 1, &[10], 9).is_empty());
        // `limit` counts only un-downloaded messages; newer downloaded messages do not consume it.
        assert_eq!(without_body(o["INBOX"], 1, &[10, 11], 1), [ten]);

        // `found_on_server` matches any text within the requested account and folder scope.
        let run = |account: Option<AccountId>, folder, found: Vec<MessageId>| {
            let mut q = SearchQuery::new("pelican");
            (q.accounts, q.folder, q.found_on_server) = (account.map(|a| vec![a]), folder, found);
            let found = store.read(|db| db.messages().search(&q)).unwrap();
            found.into_iter().map(|m| m.id).collect::<Vec<_>>()
        };
        let all = vec![ten, twelve, twenty];
        assert!(run(None, None, Vec::new()).is_empty());
        assert_eq!(run(None, None, all.clone()), [twenty, twelve, ten]);
        assert_eq!(run(Some(standard), None, all.clone()), [twelve, ten]);
        assert_eq!(run(None, Some(o["Kept"]), all.clone()), [twelve]);
        assert_eq!(run(None, Some(g["Work"]), all.clone()), [twenty]);
        assert!(run(None, Some(o["All"]), all).is_empty());

        // Server search covers searchable locations per account.
        let searched = |account: Option<AccountId>, folder| {
            let found = store
                .read(|db| {
                    db.folders()
                        .searched_on_server(account.as_ref().map(std::slice::from_ref), folder)
                })
                .unwrap();
            found
                .into_iter()
                .map(|(account, states)| {
                    let names = states.into_iter().map(|s| s.remote_name).collect();
                    (account, names)
                })
                .collect::<Vec<(AccountId, Vec<String>)>>()
        };
        let names = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let locations = names(&["[Gmail]/All Mail", "[Gmail]/Trash", "[Gmail]/Spam"]);
        assert_eq!(
            searched(None, None),
            [
                (standard, names(&["INBOX", "Kept"])),
                (gmail, locations.clone())
            ]
        );
        assert_eq!(searched(Some(gmail), None), [(gmail, locations)]);
        assert_eq!(
            searched(None, Some(o["All"])),
            [(standard, names(&["All"]))]
        );
        assert_eq!(
            searched(Some(standard), Some(o["Kept"])),
            [(standard, names(&["Kept"]))]
        );
        assert!(searched(Some(gmail), Some(o["Kept"])).is_empty());
        let trash = names(&["[Gmail]/Trash"]);
        assert_eq!(searched(None, Some(g["[Gmail]/Trash"])), [(gmail, trash)]);
        let all_mail = names(&["[Gmail]/All Mail"]);
        assert_eq!(searched(None, Some(g["Work"])), [(gmail, all_mail.clone())]);
        assert_eq!(
            searched(None, Some(g["[Gmail]/Starred"])),
            [(gmail, all_mail)]
        );
        // Skip locations whose bodies are all downloaded; local search covers everything.
        store
            .write(|db| db.messages().store_body(ten, &body()).map(drop))
            .unwrap();
        assert_eq!(
            searched(Some(standard), None),
            [(standard, names(&["Kept"]))]
        );
        // Skip unsynced folders because UIDs cannot map back yet.
        store
            .write(|db| {
                db.conn.execute(
                    "UPDATE folders SET uidvalidity = NULL WHERE id = ?1",
                    [o["Kept"].0],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(searched(Some(standard), None).is_empty());
    }

    /// Verifies via `EXPLAIN QUERY PLAN` that every list query uses its expected index and
    /// only the `also` branch (`RIGHT` of `UNION ALL`) uses a `TEMP B-TREE` sort.
    #[test]
    fn pages_seek_in_their_index() {
        let store = test_util::store();
        store
            .read(|db| {
                for (page, index, sparse) in [
                    (&*LIST_LABEL, "message_labels_list", false),
                    (&*LIST_STARRED, "messages_flagged", false),
                    (&*LIST_FOLDER, "messages_folder_date", false),
                    (&*UNREAD_IN_FOLDER, "messages_unread", true),
                    (&*UNREAD_IN_LABEL, "messages_unread", true),
                    (&*FLAGGED_IN_FOLDER, "messages_flagged", true),
                    (&*FLAGGED_IN_LABEL, "messages_flagged", true),
                    (&*LIST_FLAGGED, "messages_flagged", false),
                    (&*LIST_ARCHIVED, "messages_folder_date", false),
                    (&*UNREAD_ARCHIVED, "messages_unread", true),
                    (&*FLAGGED_ARCHIVED, "messages_flagged", true),
                ] {
                    let (rows, heads) = (&page.messages, &page.conversations);
                    for sql in [&rows.same_date, &rows.older, &heads.same_date, &heads.older] {
                        let mut stmt = db.conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
                        for i in 1..=stmt.parameter_count() {
                            stmt.raw_bind_parameter(i, 1)?;
                        }
                        let mut rows = stmt.raw_query();
                        // `(id, parent, detail)`: `also` rows belong to the `RIGHT` branch of `UNION ALL`.
                        let mut plan: Vec<(i64, i64, String)> = Vec::new();
                        while let Some(row) = rows.next()? {
                            plan.push((row.get(0)?, row.get(1)?, row.get(3)?));
                        }
                        let also = plan.iter().find(|(_, _, d)| d == "RIGHT").map(|r| r.0);
                        let text: Vec<&str> = plan.iter().map(|(_, _, d)| d.as_str()).collect();
                        let text = text.join("\n");
                        assert_eq!(also.is_some(), sparse, "{sql}\n{text}");
                        // Main branch reads from the expected index (or primary key for `Starred`).
                        assert!(
                            plan.iter()
                                .any(|(_, parent, d)| Some(*parent) != also && d.contains(index)),
                            "{sql}\n{text}"
                        );
                        for (_, parent, detail) in &plan {
                            assert!(!detail.starts_with("SCAN m "), "{sql}\n{text}");
                            if Some(*parent) != also && detail.starts_with("SEARCH m ") {
                                assert!(
                                    detail.contains(index) || detail.contains("(rowid=?)"),
                                    "{sql}\n{text}"
                                );
                            }
                        }
                        for (_, parent, detail) in &plan {
                            if detail.contains("TEMP B-TREE") {
                                assert_eq!(Some(*parent), also, "{sql}\n{text}");
                            }
                            if Some(*parent) == also && detail.starts_with("SEARCH m ") {
                                assert!(detail.contains("(rowid=?)"), "{sql}\n{text}");
                            }
                        }
                    }
                }
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn new_mail_is_unread_arrivals_in_inbox() {
        let store = test_util::store();
        let account = test_util::account(&store, "a@example.com");
        let f = folders(
            &store,
            account,
            &[("INBOX", Some(FolderRole::Inbox)), ("Archive", None)],
        );
        let (inbox, archive) = (f["INBOX"], f["Archive"]);
        let added = inserted(
            &store,
            account,
            inbox,
            &[
                message(4, None, Flags::empty()),
                message(5, None, Flags::empty()),
                message(6, None, Flags::SEEN),
                message(7, None, Flags::FLAGGED),
            ],
        );
        let elsewhere = inserted(
            &store,
            account,
            archive,
            &[message(8, None, Flags::empty())],
        );
        let new = store
            .read(|db| {
                db.messages()
                    .new_mail(&[added.clone(), elsewhere].concat(), 5, inbox)
            })
            .unwrap();
        // Excludes UID 4 (below `UIDNEXT`), read UID 6, and UID 8 in `Archive`.
        assert_eq!(new, [added[1], added[3]]);
    }

    #[test]
    fn mail_still_new_is_unread_in_inbox_newest_first() {
        let store = test_util::store();
        let account = test_util::account(&store, "a@example.com");
        let f = folders(
            &store,
            account,
            &[("INBOX", Some(FolderRole::Inbox)), ("Archive", None)],
        );
        let (inbox, archive) = (f["INBOX"], f["Archive"]);
        let added = inserted(
            &store,
            account,
            inbox,
            &[
                message(4, Some(40), Flags::empty()),
                message(5, Some(50), Flags::SEEN),
                message(6, Some(60), Flags::empty()),
            ],
        );
        let elsewhere = inserted(
            &store,
            account,
            archive,
            &[message(7, Some(70), Flags::empty())],
        );
        let still_new = store
            .read(|db| {
                db.messages()
                    .unread_in_inbox(&[added.clone(), elsewhere].concat(), &[inbox])
            })
            .unwrap();
        let ids: Vec<_> = still_new.iter().map(|m| m.id).collect();
        assert_eq!(ids, [added[2], added[0]]);
    }

    #[test]
    fn new_mail_on_gmail_is_in_all_mail_with_the_inbox_label() {
        let store = test_util::store();
        let (account, f) = gmail(&store);
        let inbox = || GmailLabel::System(FolderRole::Inbox);
        let all_mail = inserted(
            &store,
            account,
            f["[Gmail]/All Mail"],
            &[
                labelled(1, Flags::empty(), vec![inbox(), user("Work")]),
                labelled(2, Flags::empty(), vec![user("Work")]),
            ],
        );
        let spam = inserted(
            &store,
            account,
            f["[Gmail]/Spam"],
            &[labelled(3, Flags::empty(), vec![inbox()])],
        );
        let new = store
            .read(|db| {
                db.messages()
                    .new_mail(&[all_mail.clone(), spam].concat(), 1, f["INBOX"])
            })
            .unwrap();
        assert_eq!(new, [all_mail[0]]);
    }

    #[test]
    fn pinned_messages_and_blank_search_filters_match() {
        let (store, account, folder) = setup();
        let mut attached = message(1, Some(100), Flags::empty());
        attached.has_attachments = true;
        let old_read = message(2, Some(50), Flags::SEEN);
        let recent_unread = message(3, Some(500), Flags::empty());
        let added = store
            .write(|db| {
                db.messages()
                    .upsert(account, folder.id, &[attached, old_read, recent_unread])
            })
            .unwrap()
            .added;
        let (attached_id, old_id, recent_id) = (added[0], added[1], added[2]);
        let subjects = |rows: Vec<MessageSummary>| -> Vec<String> {
            rows.into_iter().map(|m| m.subject.unwrap()).collect()
        };
        // Pin two messages and list them newest first.
        let changed = store
            .write(|db| db.messages().set_pinned(&[attached_id, old_id], true, 10))
            .unwrap();
        assert_eq!(changed.len(), 2);
        let pinned = store
            .read(|db| db.messages().list_pinned(None, &ListQuery::new(10)))
            .unwrap();
        assert_eq!(subjects(pinned), ["subject 1", "subject 2"]);
        let recent = store
            .read(|db| db.messages().list_pinned(None, &ListQuery::new(10)))
            .unwrap()
            .into_iter()
            .find(|m| m.id == recent_id)
            .is_none();
        assert!(recent);
        // Unpin one and keep local pin state out of other lists.
        store
            .write(|db| db.messages().set_pinned(&[old_id], false, 11))
            .unwrap();
        assert_eq!(
            subjects(
                store
                    .read(|db| db.messages().list_pinned(None, &ListQuery::new(10)))
                    .unwrap()
            ),
            ["subject 1"]
        );
        assert!(
            store
                .read(|db| db.messages().list(folder.id, &ListQuery::new(10)))
                .unwrap()
                .into_iter()
                .all(|m| m.pinned == (m.id == attached_id))
        );

        // Blank smart-folder searches work when a flag, attachment, or date filter is set.
        let mut unread = SearchQuery::new("");
        unread.page.filter.flags = FlagFilter::Unread;
        assert_eq!(
            subjects(store.read(|db| db.messages().search(&unread)).unwrap()),
            ["subject 3", "subject 1"]
        );
        let mut with_files = SearchQuery::new("");
        with_files.has_attachments = true;
        assert_eq!(
            subjects(store.read(|db| db.messages().search(&with_files)).unwrap()),
            ["subject 1"]
        );
        let mut recent_only = SearchQuery::new("");
        recent_only.since = Some(60);
        assert_eq!(
            subjects(store.read(|db| db.messages().search(&recent_only)).unwrap()),
            ["subject 3", "subject 1"]
        );
        assert!(
            store
                .read(|db| db.messages().search(&SearchQuery::new("")))
                .unwrap()
                .is_empty()
        );
    }
}
