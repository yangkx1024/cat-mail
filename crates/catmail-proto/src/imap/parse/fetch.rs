//! The items of a `FETCH` response.

use std::borrow::Cow;
use std::fmt;

use bytes::Bytes;
use catmail_types::PartPath;

use super::reader::{Malformed, Parsed, Reader};
use super::{lossy, structure};
use crate::mime::MimeNode;

/// One item of a `FETCH` response that this client asks for.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Item {
    Uid(u32),
    Flags(Vec<String>),
    /// The date as the server wrote it (`17-Jul-1996 02:44:25 -0700`).
    InternalDate(String),
    /// `RFC822.SIZE`.
    Size(u32),
    ModSeq(u64),
    /// `BODY[<section>]`; `data` is `None` for `NIL`. A literal isn't copied: `data` shares
    /// the buffer of the response it came in, and keeps all of it alive.
    Body {
        section: Section,
        data: Option<Bytes>,
    },
    /// `BODYSTRUCTURE`. Boxed: the flags of a whole mailbox come as items without one.
    Structure(Box<MimeNode>),
    /// `PREVIEW` (RFC 8970); `None` when the server has none ready.
    Preview(Option<String>),
    GmailMsgId(u64),
    GmailThrId(u64),
    GmailLabels(Vec<String>),
}

/// What a `BODY[…]` item holds: `[]` is the whole message, `[1.2]` a part, `[1.2.MIME]` a
/// part's own header.
///
/// A request and its answer are the same value: [`peek`](Self::peek) writes the item that
/// asks for a section, and the parser reads the section of the answer back into one.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Section {
    pub part: PartPath,
    pub kind: Option<SectionKind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SectionKind {
    /// `HEADER`, or the fields of it that `HEADER.FIELDS` names.
    Header,
    Mime,
    Text,
}

impl Section {
    /// The content of `part`, without the part's own header.
    pub fn of(part: PartPath) -> Self {
        Self { part, kind: None }
    }

    /// The header of the message, or the fields of it that were asked for.
    pub fn header() -> Self {
        Self {
            part: PartPath::default(),
            kind: Some(SectionKind::Header),
        }
    }

    /// The `FETCH` item that asks for this section and leaves `\Seen` alone.
    pub fn peek(&self) -> String {
        format!("BODY.PEEK[{self}]")
    }

    /// The `FETCH` item that asks for `fields` of the message's header and leaves `\Seen`
    /// alone. The answer's section is [`header`](Self::header).
    pub fn peek_header_fields(fields: &[&str]) -> String {
        format!(
            "BODY.PEEK[{}.FIELDS ({})]",
            Self::header(),
            fields.join(" ")
        )
    }

    /// Parses what is between the brackets.
    fn parse(section: &[u8]) -> Parsed<Self> {
        let mut r = Reader::new(section);
        let part = match r.take_while(|byte| byte.is_ascii_digit() || byte == b'.') {
            b"" => PartPath::default(),
            part if r.is_empty() => part_path(part)?,
            // `1.2.MIME`: the last dot belongs to neither.
            part => part_path(part.strip_suffix(b".").ok_or(Malformed)?)?,
        };
        let kind = if r.is_empty() {
            None
        } else if r.eat_word("HEADER") {
            // `.FIELDS (…)` and `.FIELDS.NOT (…)` may follow.
            r.remainder();
            Some(SectionKind::Header)
        } else if r.eat_word("MIME") {
            Some(SectionKind::Mime)
        } else if r.eat_word("TEXT") {
            Some(SectionKind::Text)
        } else {
            return Err(Malformed);
        };
        r.is_empty().then_some(Self { part, kind }).ok_or(Malformed)
    }
}

/// What goes between the brackets. A header's field names aren't kept, so `HEADER` stands
/// for `HEADER.FIELDS (…)` too.
impl fmt::Display for Section {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.kind {
            None => return self.part.fmt(f),
            Some(SectionKind::Header) => "HEADER",
            Some(SectionKind::Mime) => "MIME",
            Some(SectionKind::Text) => "TEXT",
        };
        if !self.part.as_str().is_empty() {
            write!(f, "{}.", self.part)?;
        }
        f.write_str(kind)
    }
}

fn part_path(part: &[u8]) -> Parsed<PartPath> {
    std::str::from_utf8(part)
        .ok()
        .and_then(|part| part.parse().ok())
        .ok_or(Malformed)
}

/// Parses the parenthesized list of items.
///
/// An item this client doesn't ask for is skipped. So is one it does ask for whose value
/// doesn't follow the syntax (`FLAGS NIL`, a broken `BODYSTRUCTURE`): the caller, which
/// knows what it asked for, sees that it is missing, and the other items are still good.
pub(super) fn items(r: &mut Reader<'_>, raw: &Bytes) -> Parsed<Vec<Item>> {
    let items = r.list(|r| {
        let name = r
            .take_while(|byte| !matches!(byte, b' ' | b'[' | b'(' | b')' | b'\r' | b'\n'))
            .to_ascii_uppercase();
        if name.is_empty() {
            return Err(Malformed);
        }
        // A section may hold spaces: `BODY[HEADER.FIELDS (FROM)]`.
        let section = match r.eat(b'[') {
            true => {
                let section = r.bracketed();
                r.expect(b']')?;
                Some(section)
            }
            false => None,
        };
        // Where a partial fetch starts. This client asks for none.
        if r.eat(b'<') {
            r.number::<u64>()?;
            r.expect(b'>')?;
        }
        r.space()?;
        let parsed = r.attempt(|r| {
            let item = item(&name, section, r, raw)?;
            r.at_boundary().then_some(item).ok_or(Malformed)
        });
        match parsed {
            Ok(item) => Ok(item),
            Err(Malformed) => r.skip_value().map(|()| None),
        }
    })?;
    Ok(items.into_iter().flatten().collect())
}

/// Parses the value of the item called `name`. `Ok(None)` is a value that says nothing.
fn item(
    name: &[u8],
    section: Option<&[u8]>,
    r: &mut Reader<'_>,
    raw: &Bytes,
) -> Parsed<Option<Item>> {
    Ok(Some(match (name, section) {
        (b"BODY", Some(section)) => Item::Body {
            section: Section::parse(section)?,
            data: r.nstring()?.map(|data| match data {
                Cow::Borrowed(data) => raw.slice_ref(data),
                Cow::Owned(data) => data.into(),
            }),
        },
        (_, Some(_)) => return Err(Malformed),
        (b"BODYSTRUCTURE", _) => Item::Structure(Box::new(structure::body(r)?)),
        (b"UID", _) => Item::Uid(r.number()?),
        (b"FLAGS", _) => Item::Flags(r.list(|r| r.word().map(lossy))?),
        // `NIL` isn't in the syntax; a server that sends it has no date.
        (b"INTERNALDATE", _) => match r.nstring()? {
            Some(date) => Item::InternalDate(lossy(&date)),
            None => return Ok(None),
        },
        (b"RFC822.SIZE", _) => Item::Size(r.number()?),
        (b"MODSEQ", _) => {
            r.expect(b'(')?;
            let modseq = r.number()?;
            r.expect(b')')?;
            Item::ModSeq(modseq)
        }
        (b"PREVIEW", _) => Item::Preview(r.nstring()?.map(|preview| lossy(&preview))),
        (b"X-GM-MSGID", _) => Item::GmailMsgId(r.number()?),
        (b"X-GM-THRID", _) => Item::GmailThrId(r.number()?),
        (b"X-GM-LABELS", _) => Item::GmailLabels(r.list(|r| Ok(lossy(&r.astring()?)))?),
        _ => return Err(Malformed),
    }))
}
