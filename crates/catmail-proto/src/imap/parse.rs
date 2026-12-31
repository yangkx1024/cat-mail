//! Parses one complete server response, as [`Framer`](super::framing::Framer) hands it
//! over: a line with the literals it announces, ending in CRLF.
//!
//! Only what this client asks servers for is read into a value. A response of a kind it has
//! no use for (`FLAGS`, `RECENT`, `ID`, `NAMESPACE`, an extension's) is [`Line::Other`], and
//! a `FETCH` item it has no use for is left out. One of a kind it does read that doesn't
//! follow the syntax is no response at all, so that the connection can tell its caller that
//! something is missing. Where servers are known to stray from the syntax, the parser
//! follows them; the comments say which server.

#[cfg(feature = "parser-check")]
pub(crate) mod check;
#[cfg(test)]
mod corpus;
mod fetch;
mod reader;
mod structure;
#[cfg(test)]
mod tests;

use std::ops::RangeInclusive;

use bytes::Bytes;

pub(crate) use fetch::{Item, Section, SectionKind};
use reader::{Malformed, Parsed, Reader};

/// One server response.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Line {
    /// `+ …`: the server is waiting for the rest of the command.
    Continue,
    /// The end of the command with this tag.
    Tagged {
        tag: String,
        status: Status,
        text: Text,
    },
    /// `* OK …` and the other status responses without a tag.
    Status {
        status: Status,
        text: Text,
    },
    /// `* CAPABILITY …`, the names as the server wrote them.
    Capability(Vec<String>),
    Exists(u32),
    /// The message with this sequence number is gone.
    Expunge(u32),
    /// The messages with these UIDs are gone (RFC 7162).
    Vanished {
        earlier: bool,
        uids: UidSet,
    },
    Fetch {
        seq: u32,
        items: Vec<Item>,
    },
    List(Listed),
    /// `* STATUS …`, with the two counts this client asks for.
    MailboxStatus {
        uidvalidity: Option<u32>,
        uidnext: Option<u32>,
    },
    Search(Vec<u32>),
    /// A response of a kind this client doesn't read.
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Ok,
    No,
    Bad,
    PreAuth,
    Bye,
}

/// UIDs as the ranges the server listed, each with its smaller end first.
pub(crate) type UidSet = Vec<RangeInclusive<u32>>;

/// The text of a status response, and the code in brackets it may start with.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Text {
    pub code: Option<Code>,
    /// The text as the server wrote it, the code included.
    whole: String,
    /// Where the text after the code starts in `whole`.
    code_length: usize,
}

impl Text {
    /// The text with its code, which is often what says best what went wrong (`[ALERT]`,
    /// `[OVERQUOTA]`).
    pub fn into_whole(self) -> String {
        self.whole
    }

    /// The text after the code.
    pub fn after_code(&self) -> &str {
        self.whole.get(self.code_length..).unwrap_or_default()
    }
}

/// A response code (RFC 3501 §7.1).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Code {
    Capability(Vec<String>),
    UidValidity(u32),
    UidNext(u32),
    HighestModSeq(u64),
    /// Where an appended message went (RFC 4315).
    AppendUid {
        uidvalidity: u32,
        uids: UidSet,
    },
    /// Where copied or moved messages went (RFC 4315): `source` and `destination` list
    /// the same messages in the same order.
    CopyUid {
        uidvalidity: u32,
        source: UidSet,
        destination: UidSet,
    },
    BadCharset,
    /// The server stopped at its limit of messages for one command, or refused one that
    /// names more (RFC 9738). `None` when the numbers don't follow the syntax: the name
    /// alone says that it stopped.
    MessageLimit(Option<Limit>),
    /// Any other code, or one of the above with arguments that don't follow its syntax, by
    /// its upper-cased name.
    Other(String),
}

/// The numbers of a `MESSAGELIMIT` code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Limit {
    /// How many messages the server takes in one command.
    pub messages: u32,
    /// The lowest UID it got to, if it did part of the command.
    pub last_uid: Option<u32>,
}

/// A mailbox in a `LIST` response.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Listed {
    /// The name attributes with their backslash (`\Noselect`, `\Sent`).
    pub attributes: Vec<String>,
    pub delimiter: Option<char>,
    /// The name as it is on the wire (modified UTF-7 or UTF-8).
    pub name: String,
}

impl Listed {
    /// Whether the mailbox has the attribute `name`, in whatever case the server wrote it.
    pub fn has(&self, name: &str) -> bool {
        self.attributes
            .iter()
            .any(|attribute| attribute.eq_ignore_ascii_case(name))
    }
}

/// Parses `raw`, one complete response. Returns `None` for one that doesn't follow the
/// syntax.
///
/// The bodies in a `FETCH` response share `raw`'s buffer instead of copying out of it.
pub(crate) fn parse(raw: &Bytes) -> Option<Line> {
    let mut r = Reader::new(raw.strip_suffix(b"\r\n")?);
    let line = match r.peek()? {
        b'+' => Ok(Line::Continue),
        b'*' => untagged(&mut r, raw),
        _ => tagged(&mut r),
    };
    line.ok()
}

fn tagged(r: &mut Reader<'_>) -> Parsed<Line> {
    let tag = r.word()?;
    r.expect(b' ')?;
    let status = status(&keyword(r)?).ok_or(Malformed)?;
    Ok(Line::Tagged {
        tag: lossy(tag),
        status,
        text: text(r)?,
    })
}

fn untagged(r: &mut Reader<'_>, raw: &Bytes) -> Parsed<Line> {
    r.expect(b'*')?;
    r.space()?;
    if r.peek().is_some_and(|byte| byte.is_ascii_digit()) {
        return numbered(r, raw);
    }
    let keyword = keyword(r)?;
    if let Some(status) = status(&keyword) {
        let text = text(r)?;
        return Ok(Line::Status { status, text });
    }
    let line = match keyword.as_slice() {
        b"CAPABILITY" => Line::Capability(names(r.remainder())),
        b"LIST" => Line::List(listed(r)?),
        b"STATUS" => mailbox_status(r)?,
        b"SEARCH" => Line::Search(search(r)?),
        // The results of a search in the form of RFC 4731, which this client never asks
        // for. Passed over, they would look like a search that found nothing.
        b"ESEARCH" => return Err(Malformed),
        b"VANISHED" => vanished(r)?,
        _ => return Ok(Line::Other),
    };
    end(r)?;
    Ok(line)
}

/// Parses what follows `* <n> `.
fn numbered(r: &mut Reader<'_>, raw: &Bytes) -> Parsed<Line> {
    let number = r.number()?;
    r.space()?;
    let line = match keyword(r)?.as_slice() {
        b"EXISTS" => Line::Exists(number),
        b"EXPUNGE" => Line::Expunge(number),
        b"FETCH" => {
            r.space()?;
            Line::Fetch {
                seq: number,
                items: fetch::items(r, raw)?,
            }
        }
        _ => return Ok(Line::Other),
    };
    end(r)?;
    Ok(line)
}

/// Takes the response's upper-cased keyword.
fn keyword(r: &mut Reader<'_>) -> Parsed<Vec<u8>> {
    Ok(r.word()?.to_ascii_uppercase())
}

fn status(keyword: &[u8]) -> Option<Status> {
    Some(match keyword {
        b"OK" => Status::Ok,
        b"NO" => Status::No,
        b"BAD" => Status::Bad,
        b"PREAUTH" => Status::PreAuth,
        b"BYE" => Status::Bye,
        _ => return None,
    })
}

/// Checks that the response ends here. Outlook leaves spaces after a `STATUS` response,
/// other servers after `SEARCH`.
fn end(r: &mut Reader<'_>) -> Parsed<()> {
    r.spaces();
    r.is_empty().then_some(()).ok_or(Malformed)
}

/// Parses the text after a status. It may be missing with its space (RFC 7162's examples
/// end at the code).
fn text(r: &mut Reader<'_>) -> Parsed<Text> {
    if !r.is_empty() {
        r.expect(b' ')?;
    }
    let whole = lossy(r.remainder());
    let (code, code_length) = code(whole.as_bytes()).unzip();
    Ok(Text {
        code,
        whole,
        code_length: code_length.unwrap_or(0),
    })
}

/// Parses the code `text` starts with, and returns it with its length in bytes, the space
/// after it included.
fn code(text: &[u8]) -> Option<(Code, usize)> {
    let mut r = Reader::new(text);
    r.expect(b'[').ok()?;
    let mut arguments = Reader::new(r.bracketed());
    r.expect(b']').ok()?;
    r.eat(b' ');
    let name = arguments
        .take_while(|byte| byte != b' ')
        .to_ascii_uppercase();
    if name.is_empty() {
        return None;
    }
    let code = match known_code(&name, &mut arguments) {
        Ok(code) if arguments.is_empty() => code,
        _ => Code::Other(lossy(&name)),
    };
    Some((code, text.len() - r.remainder().len()))
}

/// Parses the arguments of the code called `name`: all of `r`.
fn known_code(name: &[u8], r: &mut Reader<'_>) -> Parsed<Code> {
    Ok(match name {
        // Without asking for `IMAP4rev1` among them: a server may only have IMAP4rev2.
        b"CAPABILITY" => Code::Capability(names(r.remainder())),
        b"UIDVALIDITY" => Code::UidValidity(argument(r)?),
        b"UIDNEXT" => Code::UidNext(argument(r)?),
        b"HIGHESTMODSEQ" => Code::HighestModSeq(argument(r)?),
        b"APPENDUID" => Code::AppendUid {
            uidvalidity: argument(r)?,
            uids: uid_set_argument(r)?,
        },
        b"COPYUID" => Code::CopyUid {
            uidvalidity: argument(r)?,
            source: uid_set_argument(r)?,
            destination: uid_set_argument(r)?,
        },
        b"BADCHARSET" => {
            r.remainder();
            Code::BadCharset
        }
        b"MESSAGELIMIT" => {
            // Zeros aren't allowed (RFC 9738).
            let limit = r.attempt(|r| {
                let messages = nonzero(argument(r)?)?;
                let last_uid = if r.is_empty() {
                    None
                } else {
                    Some(nonzero(argument(r)?)?)
                };
                let limit = Limit { messages, last_uid };
                r.is_empty().then_some(limit).ok_or(Malformed)
            });
            r.remainder();
            Code::MessageLimit(limit.ok())
        }
        _ => return Err(Malformed),
    })
}

fn argument<T: std::str::FromStr>(r: &mut Reader<'_>) -> Parsed<T> {
    r.expect(b' ')?;
    r.number()
}

fn uid_set_argument(r: &mut Reader<'_>) -> Parsed<UidSet> {
    r.expect(b' ')?;
    uid_set(r)
}

fn nonzero(number: u32) -> Parsed<u32> {
    (number != 0).then_some(number).ok_or(Malformed)
}

/// Parses `1,3:5,9`. A range's ends come in either order (RFC 4315 §4: `4:2` is `2:4`).
fn uid_set(r: &mut Reader<'_>) -> Parsed<UidSet> {
    let mut set = Vec::new();
    loop {
        let first: u32 = r.number()?;
        let last = if r.eat(b':') { r.number()? } else { first };
        set.push(first.min(last)..=first.max(last));
        if !r.eat(b',') {
            return Ok(set);
        }
    }
}

/// Splits a list of names separated by spaces.
fn names(list: &[u8]) -> Vec<String> {
    list.split(|&byte| byte == b' ')
        .filter(|name| !name.is_empty())
        .map(lossy)
        .collect()
}

/// Parses what follows `* LIST`.
fn listed(r: &mut Reader<'_>) -> Parsed<Listed> {
    r.space()?;
    let attributes = r.list(|r| r.word().map(lossy))?;
    r.space()?;
    let delimiter = r
        .nstring()?
        .and_then(|delimiter| lossy(&delimiter).chars().next());
    r.space()?;
    let name = lossy(&r.astring()?);
    // RFC 5258 adds a list of extended data after the name.
    r.spaces();
    if r.peek() == Some(b'(') {
        r.skip_value()?;
    }
    Ok(Listed {
        attributes,
        delimiter,
        name,
    })
}

/// Parses what follows `* STATUS`. The list is empty from mail.163.com, and holds whatever
/// attributes a server adds; one this client asks for with a value that isn't a number
/// counts as not sent.
fn mailbox_status(r: &mut Reader<'_>) -> Parsed<Line> {
    r.space()?;
    r.astring()?;
    r.space()?;
    let (mut uidvalidity, mut uidnext) = (None, None);
    r.list(|r| {
        let name = keyword(r)?;
        r.space()?;
        let mut value = *r;
        let number = value.number().ok().filter(|_| value.at_boundary());
        match (name.as_slice(), number) {
            (b"UIDVALIDITY", Some(number)) => uidvalidity = Some(number),
            (b"UIDNEXT", Some(number)) => uidnext = Some(number),
            _ => {}
        }
        r.skip_value()
    })?;
    Ok(Line::MailboxStatus {
        uidvalidity,
        uidnext,
    })
}

/// Parses what follows `* SEARCH`: numbers, and `(MODSEQ n)` after them under CONDSTORE.
fn search(r: &mut Reader<'_>) -> Parsed<Vec<u32>> {
    let mut found = Vec::new();
    loop {
        r.spaces();
        match r.peek() {
            None => return Ok(found),
            Some(b'(') => break,
            Some(_) => {
                found.push(r.number()?);
                if !r.at_boundary() {
                    return Err(Malformed);
                }
            }
        }
    }
    // Nothing else may stand in parentheses: skipped, it could hide results.
    r.expect(b'(')?;
    if !r.eat_word("MODSEQ") {
        return Err(Malformed);
    }
    r.space()?;
    r.number::<u64>()?;
    r.expect(b')')?;
    Ok(found)
}

/// Parses what follows `* VANISHED`.
fn vanished(r: &mut Reader<'_>) -> Parsed<Line> {
    r.space()?;
    let earlier = r.eat_word("(EARLIER)");
    if earlier {
        r.space()?;
    }
    Ok(Line::Vanished {
        earlier,
        uids: uid_set(r)?,
    })
}

/// Reads bytes as text. What isn't UTF-8 becomes U+FFFD.
fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}
