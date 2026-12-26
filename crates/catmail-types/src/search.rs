use serde::{Deserialize, Serialize};

use crate::{AccountId, Flags, FolderId, MessageCursor, MessageId};

/// Full-text search across subjects, addresses, and downloaded bodies.
///
/// Every term in `text` must match. A term is a word or `"quoted phrase"`, optionally
/// prefixed with `from:`, `to:` (includes Cc), or `subject:`. CJK text matches as a
/// substring; other words match whole words case- and diacritic-insensitively.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchQuery {
    pub text: String,
    /// Accounts to search; `None` searches all accounts, and an empty list searches none.
    pub accounts: Option<Vec<AccountId>>,
    pub folder: Option<FolderId>,
    /// Pagination cursor and flag filter for results.
    #[serde(flatten)]
    pub page: ListQuery,
    /// IDs of un-downloaded messages matched by server search
    /// (`MailClient::search_server`), included if they match the account and folder.
    #[serde(default)]
    pub found_on_server: Vec<MessageId>,
    /// Only list messages with attachments when `true` (used by smart folders).
    #[serde(default)]
    pub has_attachments: bool,
    /// Only list messages dated at or after this Unix timestamp (used by smart folders).
    #[serde(default)]
    pub since: Option<i64>,
}

impl SearchQuery {
    /// Searches for the first 50 matches regardless of flags.
    pub fn new(text: impl Into<String>) -> Self {
        Self::paged(text, ListQuery::new(50))
    }

    pub fn paged(text: impl Into<String>, page: ListQuery) -> Self {
        Self {
            text: text.into(),
            accounts: None,
            folder: None,
            page,
            found_on_server: Vec::new(),
            has_attachments: false,
            since: None,
        }
    }
}

/// Page request for message lists or search results, ordered newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListQuery {
    pub limit: u32,
    /// Cursor returning results strictly after this message.
    pub after: Option<MessageCursor>,
    #[serde(default)]
    pub filter: ListFilter,
    /// One row for each conversation instead of each message: the newest message of it
    /// that the list holds and the filter lets through, carrying the others the list
    /// holds ([`MessageSummary::others`](crate::MessageSummary)). Pages follow these
    /// rows. A search lists messages whatever this says.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_conversation: bool,
}

impl ListQuery {
    /// Requests the first `limit` messages regardless of flags.
    pub fn new(limit: u32) -> Self {
        Self {
            limit,
            after: None,
            filter: ListFilter::default(),
            by_conversation: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FlagFilter {
    #[default]
    All,
    Read,
    Unread,
    Flagged,
    Unflagged,
}

impl FlagFilter {
    /// Returns `(mask, expected)` bitmasks so matching messages satisfy
    /// `flags & mask == expected`.
    pub const fn mask(self) -> (Flags, Flags) {
        match self {
            FlagFilter::All => (Flags::empty(), Flags::empty()),
            FlagFilter::Read => (Flags::SEEN, Flags::SEEN),
            FlagFilter::Unread => (Flags::SEEN, Flags::empty()),
            FlagFilter::Flagged => (Flags::FLAGGED, Flags::FLAGGED),
            FlagFilter::Unflagged => (Flags::FLAGGED, Flags::empty()),
        }
    }
}

/// Flag filter for message lists and search results.
///
/// Matches messages accepted by `flags`, plus any IDs in `also` regardless of their
/// current flags so items remain visible in a filtered view (for example, after marking
/// read in Unread) until the user leaves it. In a list read by conversation they also
/// stay the rows of their conversations: no other message of one becomes its row.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListFilter {
    #[serde(default)]
    pub flags: FlagFilter,
    #[serde(default)]
    pub also: Vec<MessageId>,
}

impl ListFilter {
    pub fn new(flags: FlagFilter) -> Self {
        Self {
            flags,
            also: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchTerm {
    pub field: SearchField,
    /// Raw term text without quotes or field prefix; always contains at least one
    /// letter or digit.
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchField {
    /// Subject, addresses, and body.
    Anywhere,
    From,
    /// To and Cc.
    To,
    Subject,
}

impl SearchTerm {
    /// Splits `input` into search terms: whitespace-separated words or `"quoted phrases"`,
    /// optionally prefixed with `from:`, `to:`, or `subject:`.
    ///
    /// Drops terms with no alphanumeric characters. Control characters act as word
    /// separators outside quotes and become spaces inside phrases to prevent NUL bytes
    /// or line breaks from breaking FTS5 queries or IMAP commands.
    pub fn parse(input: &str) -> Vec<Self> {
        let mut terms = Vec::new();
        let mut chars = input.chars().peekable();
        loop {
            while chars
                .next_if(|c| c.is_whitespace() || c.is_control())
                .is_some()
            {}
            if chars.peek().is_none() {
                return terms;
            }
            let mut word = String::new();
            let mut quoted = false;
            while let Some(&c) = chars.peek() {
                if c == '"' {
                    quoted = !quoted;
                } else if (c.is_whitespace() || c.is_control()) && !quoted {
                    break;
                } else if c.is_control() {
                    word.push(' ');
                } else {
                    word.push(c);
                }
                chars.next();
            }
            let prefixed = PREFIXES.iter().find_map(|(prefix, field)| {
                let head = word.get(..prefix.len())?;
                head.eq_ignore_ascii_case(prefix)
                    .then(|| (*field, word[prefix.len()..].to_owned()))
            });
            let (field, text) = prefixed.unwrap_or((SearchField::Anywhere, word));
            if text.chars().any(char::is_alphanumeric) {
                terms.push(Self { field, text });
            }
        }
    }
}

const PREFIXES: [(&str, SearchField); 3] = [
    ("from:", SearchField::From),
    ("to:", SearchField::To),
    ("subject:", SearchField::Subject),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn term(field: SearchField, text: &str) -> SearchTerm {
        SearchTerm {
            field,
            text: text.into(),
        }
    }

    #[test]
    fn a_search_keeps_its_page_beside_its_text() {
        let mut query = SearchQuery::paged("lunch", ListQuery::new(10));
        query.page.filter = ListFilter::new(FlagFilter::Unread);
        let json = serde_json::to_value(&query).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "text": "lunch", "accounts": null, "folder": null, "limit": 10, "after": null,
                "filter": {"flags": "unread", "also": []}, "found_on_server": [],
                "has_attachments": false, "since": null,
            })
        );
        assert_eq!(serde_json::from_value::<SearchQuery>(json).unwrap(), query);
        // Legacy payload without `filter` deserializes with the default filter.
        let old = serde_json::json!({"text": "lunch", "accounts": null, "folder": null, "limit": 10, "after": null});
        assert_eq!(
            serde_json::from_value::<SearchQuery>(old).unwrap(),
            SearchQuery::paged("lunch", ListQuery::new(10))
        );
    }

    #[test]
    fn parses_words_phrases_and_fields() {
        use SearchField::*;
        assert_eq!(SearchTerm::parse("  "), []);
        assert_eq!(
            SearchTerm::parse(r#"From:alice "quarterly report" 季度报告 subject:"a b""#),
            [
                term(From, "alice"),
                term(Anywhere, "quarterly report"),
                term(Anywhere, "季度报告"),
                term(Subject, "a b"),
            ]
        );
        assert_eq!(
            SearchTerm::parse("hel\0lo \"a\0b\""),
            [
                term(Anywhere, "hel"),
                term(Anywhere, "lo"),
                term(Anywhere, "a b")
            ]
        );
        assert_eq!(SearchTerm::parse("*** from:() to:季"), [term(To, "季")]);
    }
}
