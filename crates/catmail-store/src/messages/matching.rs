//! Rule criteria matching for arriving mail during sync and for previewing or applying
//! rules in `INBOX`.
//!
//! Reuses the same FTS5 index and CJK segmentation as [`Messages::search`]. When rules
//! match body words on messages without downloaded bodies, the caller queries the server
//! first and passes the results in [`WordsFound`].

use catmail_types::{FolderId, MessageId, RuleCriteria, SearchField, SearchTerm};
use rusqlite::ToSql;

use super::lists::{IN_INBOX, NEWEST_FIRST};
use super::{Messages, fts};
use crate::Result;
use crate::columns::to_json;

/// Message set against which a rule is evaluated.
#[derive(Debug, Clone, Copy)]
pub enum Candidates<'a> {
    /// Evaluate these specific message IDs wherever they live.
    Ids(&'a [MessageId]),
    /// Evaluate all messages in `INBOX` (a label on Gmail).
    Inbox(FolderId),
}

/// Server search results for body words on un-downloaded messages: messages containing
/// all `has_words`, messages containing any `not_words`, and messages checked (`asked`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WordsFound {
    pub has: Vec<MessageId>,
    pub not: Vec<MessageId>,
    /// Messages checked by a server for every word in `not_words`. Messages without a local
    /// body and absent from `asked` (no server response, or moved locally) might contain a
    /// forbidden word and are excluded so missing data never triggers a rule.
    pub asked: Vec<MessageId>,
}

impl Messages<'_> {
    /// Returns `candidates` matching `criteria`, newest first. Matches `has_words` and `not_words`
    /// using both the local FTS index and server results in `found`.
    pub fn matching(
        &self,
        candidates: Candidates<'_>,
        criteria: &RuleCriteria,
        found: &WordsFound,
    ) -> Result<Vec<MessageId>> {
        // Reject criteria with no searchable terms so empty expressions do not match everything.
        // Past this check, every active field produces a non-empty SQL clause.
        if criteria.check().is_err() {
            return Ok(Vec::new());
        }
        let mut clauses = Vec::new();
        let mut values: Vec<(&str, Box<dyn ToSql>)> = Vec::new();
        match candidates {
            Candidates::Ids(ids) => {
                clauses.push("m.id IN (SELECT value FROM json_each(:ids))".to_owned());
                values.push((":ids", Box::new(to_json(ids))));
            }
            Candidates::Inbox(inbox) => {
                clauses.push(IN_INBOX.to_owned());
                values.push((":inboxes", Box::new(to_json(&[inbox]))));
            }
        }
        // Choose the FTS lookup strategy by candidate shape: for a few arrivals, probe FTS per
        // row ID (`EXISTS`) instead of scanning every row matching a common word during sync;
        // for an entire `INBOX`, materialize the FTS match set once.
        let indexed = |param: &str| match candidates {
            Candidates::Ids(_) => format!(
                "EXISTS (SELECT 1 FROM messages_fts
                         WHERE messages_fts MATCH {param} AND rowid = m.id)"
            ),
            Candidates::Inbox(_) => {
                format!("m.id IN (SELECT rowid FROM messages_fts WHERE messages_fts MATCH {param})")
            }
        };
        if let Some(fields) = fields_expression(criteria) {
            clauses.push(indexed(":fields"));
            values.push((":fields", Box::new(fields)));
        }
        let (has, not) = (
            SearchTerm::parse(&criteria.has_words),
            SearchTerm::parse(&criteria.not_words),
        );
        if let Some(has) = fts::all_of(&has) {
            clauses.push(format!(
                "({} OR m.id IN (SELECT value FROM json_each(:has_found)))",
                indexed(":has")
            ));
            values.push((":has", Box::new(has)));
            values.push((":has_found", Box::new(to_json(&found.has))));
        }
        if let Some(not) = fts::any_of(&not) {
            clauses.push(format!("NOT {}", indexed(":not")));
            clauses.push(
                "m.id NOT IN (SELECT value FROM json_each(:not_found))
                 AND (m.body_state = 'full' OR m.id IN (SELECT value FROM json_each(:asked)))"
                    .into(),
            );
            values.push((":not", Box::new(not)));
            values.push((":not_found", Box::new(to_json(&found.not))));
            values.push((":asked", Box::new(to_json(&found.asked))));
        }
        if criteria.has_attachment {
            clauses.push("m.has_attachments".to_owned());
        }
        if let Some(larger) = criteria.larger_than {
            clauses.push("m.size > :larger".to_owned());
            values.push((
                ":larger",
                Box::new(i64::try_from(larger).unwrap_or(i64::MAX)),
            ));
        }
        if let Some(smaller) = criteria.smaller_than {
            clauses.push("m.size < :smaller".to_owned());
            values.push((
                ":smaller",
                Box::new(i64::try_from(smaller).unwrap_or(i64::MAX)),
            ));
        }
        let sql = format!(
            "SELECT m.id FROM messages m WHERE {} ORDER BY {NEWEST_FIRST}",
            clauses.join(" AND ")
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let params: Vec<(&str, &dyn ToSql)> = values.iter().map(|(k, v)| (*k, &**v)).collect();
        let rows = stmt.query_map(params.as_slice(), |r| Ok(MessageId(r.get(0)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Returns the subset of `ids` currently in `inbox` (a label on Gmail).
    pub fn in_inbox(&self, ids: &[MessageId], inbox: FolderId) -> Result<Vec<MessageId>> {
        let sql = format!(
            "SELECT m.id FROM messages m
             WHERE m.id IN (SELECT value FROM json_each(:ids)) AND {IN_INBOX}"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let params = rusqlite::named_params! {
            ":ids": to_json(ids),
            ":inboxes": to_json(&[inbox]),
        };
        let rows = stmt.query_map(params, |r| Ok(MessageId(r.get(0)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Returns messages in `inbox` without downloaded bodies that a server search on `folder`
    /// (at `uidvalidity`) can cover (messages with a server UID here, excluding local moves).
    /// Read before searching so messages stored during the search are not assumed searched.
    pub fn searched_in(
        &self,
        folder: FolderId,
        uidvalidity: u32,
        inbox: FolderId,
    ) -> Result<Vec<MessageId>> {
        let sql = format!(
            "SELECT m.id FROM messages m JOIN folders f ON f.id = m.folder_id
             WHERE m.folder_id = :folder AND f.uidvalidity = :uidvalidity
               AND m.uid IS NOT NULL AND m.body_state = 'headers' AND {IN_INBOX}"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let params = rusqlite::named_params! {
            ":folder": folder.0,
            ":uidvalidity": uidvalidity,
            ":inboxes": to_json(&[inbox]),
        };
        let rows = stmt.query_map(params, |r| Ok(MessageId(r.get(0)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

/// Builds the FTS5 expression for header-only criteria (`from`, `to`, `subject`), or `None`
/// if all are empty. Every non-empty field produces an expression after
/// [`RuleCriteria::check`].
fn fields_expression(criteria: &RuleCriteria) -> Option<String> {
    let in_field = |text: &str, field: SearchField| -> Option<String> {
        let terms: Vec<SearchTerm> = SearchTerm::parse(text)
            .into_iter()
            .map(|t| SearchTerm { field, ..t })
            .collect();
        fts::all_of(&terms)
    };
    let one_of = |list: &str, field: SearchField| -> Option<String> {
        let alternatives: Vec<String> = RuleCriteria::alternatives(list)
            .filter_map(|alt| in_field(alt, field))
            .map(|expr| format!("({expr})"))
            .collect();
        (!alternatives.is_empty()).then(|| alternatives.join(" OR "))
    };
    let subject = in_field(&criteria.subject, SearchField::Subject);
    let groups: Vec<String> = [
        one_of(&criteria.from, SearchField::From),
        one_of(&criteria.to, SearchField::To),
        subject,
    ]
    .into_iter()
    .flatten()
    .map(|expr| format!("({expr})"))
    .collect();
    (!groups.is_empty()).then(|| groups.join(" AND "))
}
