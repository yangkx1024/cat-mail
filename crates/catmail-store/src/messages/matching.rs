//! Which messages a rule's criteria take: arriving mail as sync stores it, and the
//! messages in INBOX for a preview of a rule or to apply it to them.
//!
//! Criteria are searches, matched like [`Messages::search`]: the same index, the same
//! segmenting of CJK text. Words to have or not to have may be in a body that isn't
//! downloaded; the server finds those ([`WordsFound`]), as it does for a search.

use catmail_types::{FolderId, MessageId, RuleCriteria, SearchField, SearchTerm};
use rusqlite::ToSql;

use super::lists::{IN_INBOX, NEWEST_FIRST};
use super::{Messages, fts};
use crate::Result;
use crate::columns::to_json;

/// The messages a rule is matched against.
#[derive(Debug, Clone, Copy)]
pub enum Candidates<'a> {
    /// These, wherever they are.
    Ids(&'a [MessageId]),
    /// Those in the account's INBOX, this folder (on Gmail a label).
    Inbox(FolderId),
}

/// What servers found for a rule's words in messages whose bodies the index lacks: those
/// having all of `has_words`, and those having one of `not_words` at least.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WordsFound {
    pub has: Vec<MessageId>,
    /// `None` if no server answered for every one of them: a message whose body isn't
    /// downloaded may then have one, and isn't taken. A rule acting for want of an answer
    /// could move what it was told to leave alone.
    pub not: Option<Vec<MessageId>>,
}

impl Messages<'_> {
    /// Those of `candidates` that `criteria` takes, newest first. A message has the words
    /// to have if the index finds them in it or the server did (`found`); it has one not
    /// to have the same way.
    pub fn matching(
        &self,
        candidates: Candidates<'_>,
        criteria: &RuleCriteria,
        found: &WordsFound,
    ) -> Result<Vec<MessageId>> {
        if criteria.is_empty() {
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
        // Whether the index finds the expression in `param` in the message. Arriving
        // mail is a few messages: each is looked up in the index by its row, rather than
        // every message in it having a common word listed (milliseconds for each
        // condition of each rule, in sync's transaction). INBOX is most of a mailbox:
        // that list once is cheaper.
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
        if let Some(has) = fts::all_of(&SearchTerm::parse(&criteria.has_words)) {
            clauses.push(format!(
                "({} OR m.id IN (SELECT value FROM json_each(:has_found)))",
                indexed(":has")
            ));
            values.push((":has", Box::new(has)));
            values.push((":has_found", Box::new(to_json(&found.has))));
        }
        if let Some(not) = fts::any_of(&SearchTerm::parse(&criteria.not_words)) {
            clauses.push(format!("NOT {}", indexed(":not")));
            values.push((":not", Box::new(not)));
            match &found.not {
                Some(found) => {
                    clauses.push("m.id NOT IN (SELECT value FROM json_each(:not_found))".into());
                    values.push((":not_found", Box::new(to_json(found))));
                }
                None => clauses.push("m.body_state = 'full'".into()),
            }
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
}

/// The index expression for the fields of `criteria` that only headers hold: one of the
/// senders and of the recipients listed, and every word of the subject. `None` if none
/// is filled in.
fn fields_expression(criteria: &RuleCriteria) -> Option<String> {
    let in_field = |text: &str, field: SearchField| -> Vec<SearchTerm> {
        SearchTerm::parse(text)
            .into_iter()
            .map(|t| SearchTerm { field, ..t })
            .collect()
    };
    let one_of = |list: &str, field: SearchField| -> Option<String> {
        let alternatives: Vec<String> = RuleCriteria::alternatives(list)
            .filter_map(|alt| fts::all_of(&in_field(alt, field)))
            .map(|expr| format!("({expr})"))
            .collect();
        (!alternatives.is_empty()).then(|| alternatives.join(" OR "))
    };
    let groups: Vec<String> = [
        one_of(&criteria.from, SearchField::From),
        one_of(&criteria.to, SearchField::To),
        fts::all_of(&in_field(&criteria.subject, SearchField::Subject)),
    ]
    .into_iter()
    .flatten()
    .map(|expr| format!("({expr})"))
    .collect();
    (!groups.is_empty()).then(|| groups.join(" AND "))
}
