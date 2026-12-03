//! Searching the selected mailbox for text, each server as it understands it
//! ([`TextSearch`]), and telling a server that ignores the text from one that finds it.

use catmail_types::{SearchField, SearchTerm};

use super::super::command::Command;
use super::{Result, Session, uid_set};

/// How [`Session::uid_search_text`] asks a server for text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextSearch {
    /// A key per term: `TEXT`, `FROM`, `TO` or `CC`, `SUBJECT`; non-ASCII text in literals.
    Keys,
    /// Gmail's own search (X-GM-RAW), as its web interface does.
    GmRaw,
    /// QQ Mail ignores `TEXT` (it matches every message) and takes a literal's `{n}` for
    /// the text: `BODY`, `SUBJECT`, `FROM`, `TO`, `CC` ORed instead, non-ASCII text quoted.
    QqMail,
    /// Coremail matches no text at all but a Message-ID (an empty result, no error).
    Unsupported,
}

impl TextSearch {
    /// QQ Mail greets with `QQMail XMIMAP4Server ready` (its business mail with `QQMail
    /// IMAP4Server`), Coremail (NetEase's 163, 126, yeah.net and others) with `Coremail
    /// System IMap Server Ready`.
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

    /// UIDs of messages in the selected mailbox that match every one of `terms`,
    /// ascending, as the server matches them (see [`TextSearch`]): a substring of the
    /// whole message or of the field, on most servers; without terms, nothing matches.
    /// Non-ASCII text goes with `CHARSET UTF-8`, which not every server takes: one that
    /// doesn't refuses the command (`BADCHARSET`, or a plain NO). `None` if the server is
    /// known not to search text. Every message matching may also mean it ignored the
    /// text: what it found is its answer once [`heeds_text`](Self::heeds_text) says so.
    pub async fn uid_search_text(&mut self, terms: &[SearchTerm]) -> Result<Option<Vec<u32>>> {
        self.search_text(terms, None).await
    }

    /// Of `uids` in the selected mailbox, those matching every one of `terms`, as
    /// [`uid_search_text`](Self::uid_search_text) finds them, ascending. `None` if the
    /// server doesn't search text: known not to, or found to ignore it (as
    /// [`heeds_text`](Self::heeds_text) finds out, here among `uids`).
    pub async fn uid_search_text_in(
        &mut self,
        uids: &[u32],
        terms: &[SearchTerm],
    ) -> Result<Option<Vec<u32>>> {
        let Some(set) = uid_set(uids) else {
            return Ok(Some(Vec::new()));
        };
        let Some(mut found) = self.search_text(terms, Some(&set)).await? else {
            return Ok(None);
        };
        found.retain(|uid| uids.contains(uid));
        // Every one of them found may be a server ignoring the text.
        if !found.is_empty()
            && found.len() == uids.len()
            && self.heeds_text.is_none()
            && self.ignores_text(terms, Some(&set)).await?
        {
            return Ok(None);
        }
        Ok(Some(found))
    }

    /// Whether `uids`, what [`uid_search_text`](Self::uid_search_text) found for
    /// `terms`, are the server's answer to them. Every message matching may be true, or a
    /// server ignoring the text, as QQ Mail ignores TEXT: then it is asked the same way
    /// for text no message has, which one heeding the text finds nowhere. (Not with the
    /// terms negated: QQ Mail ignores NOT too.) Asked once per connection; otherwise no
    /// command is sent.
    pub async fn heeds_text(&mut self, terms: &[SearchTerm], uids: &[u32]) -> Result<bool> {
        let everything = !uids.is_empty() && uids.len() >= self.selected_exists()? as usize;
        if !everything {
            return Ok(true);
        }
        match self.heeds_text {
            Some(heeds) => Ok(heeds),
            None => Ok(!self.ignores_text(terms, None).await?),
        }
    }

    /// The UIDs matching `terms`, among the UIDs `within` (a set) if given; `None` if the
    /// server is known not to search text, or found to ignore it.
    async fn search_text(
        &mut self,
        terms: &[SearchTerm],
        within: Option<&str>,
    ) -> Result<Option<Vec<u32>>> {
        let syntax = self.text_search();
        if syntax == TextSearch::Unsupported || self.heeds_text == Some(false) {
            return Ok(None);
        }
        if terms.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let charset = terms.iter().any(|t| !t.text.is_ascii());
        let search = search_text_command(terms, syntax, charset, within)?;
        self.uid_search(search).await.map(Some)
    }

    /// Asks the same way as `terms` for text no message has: a server that heeds the
    /// text finds nothing. Remembered for the connection, either way.
    async fn ignores_text(&mut self, terms: &[SearchTerm], within: Option<&str>) -> Result<bool> {
        let charset = terms.iter().any(|t| !t.text.is_ascii());
        let nowhere = uuid::Uuid::new_v4().simple().to_string();
        let control: Vec<SearchTerm> = terms
            .iter()
            .map(|t| SearchTerm {
                field: t.field,
                text: nowhere.clone(),
            })
            .collect();
        let control = search_text_command(&control, self.text_search(), charset, within)?;
        let heeds = self.uid_search(control).await?.is_empty();
        self.heeds_text = Some(heeds);
        Ok(!heeds)
    }
}

/// `UID SEARCH` for `terms`, with `CHARSET UTF-8` if `charset`, among the UIDs `within`
/// (a set) if given: one key per term, which IMAP ANDs; on Gmail, one X-GM-RAW query, in
/// which the terms are ANDed too. A term's text never holds a `"` (it opens and closes
/// phrases), so quoting it is safe in Gmail's syntax.
fn search_text_command(
    terms: &[SearchTerm],
    syntax: TextSearch,
    charset: bool,
    within: Option<&str>,
) -> Result<Command> {
    let mut search = Command::new("UID SEARCH");
    if charset {
        search = search.raw("CHARSET UTF-8");
    }
    if let Some(set) = within {
        search = search.raw("UID").raw(set);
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
            // The fields local search covers.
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
        let command =
            search_text_command(&SearchTerm::parse(input), syntax, charset, None).unwrap();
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
        // Non-ASCII text needs a charset, and a literal to carry it.
        assert_eq!(
            search_wire("季度", TextSearch::Keys),
            "C1 UID SEARCH CHARSET UTF-8 TEXT {6+}\r\n季度\r\n"
        );
    }

    #[test]
    fn searches_text_among_some_uids() {
        let terms = SearchTerm::parse("季度 from:alice");
        for (syntax, wire) in [
            (
                TextSearch::Keys,
                "C1 UID SEARCH CHARSET UTF-8 UID 3:5,9 TEXT {6+}\r\n季度 FROM \"alice\"\r\n",
            ),
            (
                TextSearch::GmRaw,
                "C1 UID SEARCH CHARSET UTF-8 UID 3:5,9 X-GM-RAW {21+}\r\n\"季度\" from:\"alice\"\r\n",
            ),
        ] {
            let command = search_text_command(&terms, syntax, true, Some("3:5,9")).unwrap();
            let chunks = command.encode("C1", Literals::NonSynchronizing);
            assert_eq!(String::from_utf8_lossy(&chunks.concat().concat()), wire);
        }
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
