//! Text search strategies across IMAP servers ([`TextSearch`]), including detection for servers
//! that ignore search text.

use catmail_types::{SearchField, SearchTerm};

use super::super::command::Command;
use super::{Result, Session};

/// Strategy [`Session::uid_search_text`] uses to search text on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextSearch {
    /// Standard IMAP keys (`TEXT`, `FROM`, `TO`/`CC`, `SUBJECT`) with non-ASCII text in literals.
    Keys,
    /// Gmail raw search (`X-GM-RAW`), matching Gmail's web search syntax.
    GmRaw,
    /// QQ Mail workaround: ignores `TEXT` (matching every message) and misparses literal `{n}`
    /// sizes as text, so searches `BODY`, `SUBJECT`, `FROM`, `TO`, and `CC` with `OR` and quoted
    /// 8-bit strings instead.
    QqMail,
    /// Coremail supports only `Message-ID` search and returns empty results without error for text.
    Unsupported,
}

impl TextSearch {
    /// Selects the strategy from the greeting: QQ Mail sends `QQMail XMIMAP4Server ready` (or
    /// `QQMail IMAP4Server` for business accounts), and Coremail (NetEase 163/126/yeah.net)
    /// sends `Coremail System IMap Server Ready`.
    pub(super) fn of_greeting(greeting: &str) -> Self {
        if greeting.starts_with("QQMail ") {
            Self::QqMail
        } else if greeting.starts_with("Coremail ") {
            Self::Unsupported
        } else {
            Self::Keys
        }
    }
}

impl Session {
    pub fn text_search(&self) -> TextSearch {
        match self.is_gmail() {
            true => TextSearch::GmRaw,
            false => self.greeted,
        }
    }

    /// Searches the selected mailbox for messages matching all `terms` and returns ascending UIDs.
    ///
    /// Matches substrings according to the server's [`TextSearch`] mode; returns an empty list when
    /// `terms` is empty. Non-ASCII queries send `CHARSET UTF-8` ([`needs_charset`]), which servers
    /// limited to US-ASCII reject with [`Error::BadCharset`](crate::imap::Error::BadCharset) or
    /// `NO`. Returns `None` if the server does not support text search. If every message matches,
    /// call [`heeds_text`](Self::heeds_text) to check whether the server ignored the query.
    pub async fn uid_search_text(&mut self, terms: &[SearchTerm]) -> Result<Option<Vec<u32>>> {
        self.search_text(terms).await
    }

    /// Checks whether `uids` returned by [`uid_search_text`](Self::uid_search_text) reflect the
    /// actual `terms`.
    ///
    /// When a search matches every message, the server may have ignored the search text (as QQ
    /// Mail ignores `TEXT`). Probes with a random nonexistent string using the same syntax
    /// (avoiding `NOT`, which QQ Mail also ignores) and caches the result per connection; sends no
    /// command otherwise.
    pub async fn heeds_text(&mut self, terms: &[SearchTerm], uids: &[u32]) -> Result<bool> {
        let everything = !uids.is_empty() && uids.len() >= self.selected_exists()? as usize;
        if !everything {
            return Ok(true);
        }
        match self.heeds_text {
            Some(heeds) => Ok(heeds),
            None => Ok(!self.ignores_text(terms).await?),
        }
    }

    /// Returns UIDs matching `terms`, or `None` if the server does not support or ignores text
    /// search.
    async fn search_text(&mut self, terms: &[SearchTerm]) -> Result<Option<Vec<u32>>> {
        let syntax = self.text_search();
        if syntax == TextSearch::Unsupported || self.heeds_text == Some(false) {
            return Ok(None);
        }
        if terms.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let search = search_text_command(terms, syntax, needs_charset(terms))?;
        self.uid_search(search).await.map(Some)
    }

    /// Probes with a random string absent from all messages and caches whether the server heeds it.
    async fn ignores_text(&mut self, terms: &[SearchTerm]) -> Result<bool> {
        let charset = needs_charset(terms);
        let nowhere = uuid::Uuid::new_v4().simple().to_string();
        let control: Vec<SearchTerm> = terms
            .iter()
            .map(|t| SearchTerm {
                field: t.field,
                text: nowhere.clone(),
            })
            .collect();
        let control = search_text_command(&control, self.text_search(), charset)?;
        let heeds = self.uid_search(control).await?.is_empty();
        self.heeds_text = Some(heeds);
        Ok(!heeds)
    }
}

/// Returns `true` if any term contains non-ASCII text, requiring `CHARSET UTF-8` (otherwise IMAP
/// defaults to US-ASCII, and ASCII-only servers reject UTF-8 with
/// [`Error::BadCharset`](crate::imap::Error::BadCharset)).
pub fn needs_charset(terms: &[SearchTerm]) -> bool {
    terms.iter().any(|t| !t.text.is_ascii())
}

/// Builds a `UID SEARCH` command for `terms` (with `CHARSET UTF-8` when `charset` is `true`).
///
/// Terms are ANDed in standard IMAP and in Gmail `X-GM-RAW` (quoting is safe because `SearchTerm`
/// text never contains `"`).
fn search_text_command(terms: &[SearchTerm], syntax: TextSearch, charset: bool) -> Result<Command> {
    let mut search = Command::new("UID SEARCH");
    // Always send CHARSET UTF-8 for non-ASCII terms: falling back to US-ASCII causes servers like
    // Exchange to return zero matches instead of an error, making negated rule conditions look
    // absent from uncached messages.
    if charset {
        search = search.raw("CHARSET UTF-8");
    }
    if syntax == TextSearch::GmRaw {
        let query: Vec<String> = terms
            .iter()
            .map(|t| match t.field {
                SearchField::Anywhere => format!("\"{}\"", t.text),
                SearchField::From => format!("from:\"{}\"", t.text),
                SearchField::To => format!("{{to:\"{0}\" cc:\"{0}\"}}", t.text),
                SearchField::Subject => format!("subject:\"{}\"", t.text),
            })
            .collect();
        return search.raw("X-GM-RAW").string(query.join(" ").as_bytes());
    }
    let qq = syntax == TextSearch::QqMail;
    let key = |search: Command, name: &str, text: &[u8]| match qq {
        true => search.raw(name).quoted_8bit(text),
        false => search.raw(name).string(text),
    };
    for term in terms {
        let t = term.text.as_bytes();
        search = match term.field {
            // Match the same fields that local search covers.
            SearchField::Anywhere if qq => {
                let search = key(search.raw("OR"), "BODY", t)?;
                let search = key(search.raw("OR"), "SUBJECT", t)?;
                let search = key(search.raw("OR"), "FROM", t)?;
                key(key(search.raw("OR"), "TO", t)?, "CC", t)?
            }
            SearchField::Anywhere => key(search, "TEXT", t)?,
            SearchField::From => key(search, "FROM", t)?,
            SearchField::To => key(key(search.raw("OR"), "TO", t)?, "CC", t)?,
            SearchField::Subject => key(search, "SUBJECT", t)?,
        };
    }
    Ok(search)
}

#[cfg(test)]
mod tests {
    use super::super::super::command::Literals;
    use super::*;

    fn search_wire(input: &str, syntax: TextSearch) -> String {
        let charset = !input.is_ascii();
        let command = search_text_command(&SearchTerm::parse(input), syntax, charset).unwrap();
        let chunks = command.encode("C1", Literals::NonSynchronizing);
        String::from_utf8_lossy(&chunks.concat().concat()).into_owned()
    }

    #[test]
    fn searches_text_with_a_key_per_term() {
        let query = r#"report from:alice to:bob subject:"q 3""#;
        assert_eq!(
            search_wire(query, TextSearch::Keys),
            "C1 UID SEARCH TEXT \"report\" FROM \"alice\" OR TO \"bob\" CC \"bob\" \
             SUBJECT \"q 3\"\r\n"
        );
        // Non-ASCII terms require CHARSET UTF-8 and a literal.
        assert_eq!(
            search_wire("季度", TextSearch::Keys),
            "C1 UID SEARCH CHARSET UTF-8 TEXT {6+}\r\n季度\r\n"
        );
    }

    #[test]
    fn searches_qq_mail_without_text_or_literals() {
        assert_eq!(
            search_wire("季度 from:alice", TextSearch::QqMail),
            "C1 UID SEARCH CHARSET UTF-8 OR BODY \"季度\" OR SUBJECT \"季度\" OR FROM \"季度\" \
             OR TO \"季度\" CC \"季度\" FROM \"alice\"\r\n"
        );
    }

    #[test]
    fn searches_gmail_in_its_own_syntax() {
        assert_eq!(
            search_wire(r#"report from:alice to:bob subject:"q 3""#, TextSearch::GmRaw),
            r#"C1 UID SEARCH X-GM-RAW "\"report\" from:\"alice\" {to:\"bob\" cc:\"bob\"} subject:\"q 3\"""#
                .to_owned()
                + "\r\n"
        );
        assert_eq!(
            search_wire("季度", TextSearch::GmRaw),
            "C1 UID SEARCH CHARSET UTF-8 X-GM-RAW {8+}\r\n\"季度\"\r\n"
        );
    }

    #[test]
    fn knows_servers_by_their_greeting() {
        let of = TextSearch::of_greeting;
        assert_eq!(of("QQMail XMIMAP4Server ready"), TextSearch::QqMail);
        assert_eq!(of("QQMail IMAP4Server ready"), TextSearch::QqMail);
        assert_eq!(
            of("Coremail System IMap Server Ready(163com[10774b26])"),
            TextSearch::Unsupported
        );
        assert_eq!(of("Dovecot ready."), TextSearch::Keys);
    }
}
