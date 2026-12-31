//! The items of a `FETCH` response.

use std::borrow::Cow;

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
    /// `BODY[<section>]`; `data` is `None` for `NIL`.
    Body {
        section: Section,
        data: Option<Vec<u8>>,
    },
    /// `BODYSTRUCTURE`.
    Structure(MimeNode),
    /// `PREVIEW` (RFC 8970); `None` when the server has none ready.
    Preview(Option<String>),
    GmailMsgId(u64),
    GmailThrId(u64),
    GmailLabels(Vec<String>),
}

/// What a `BODY[…]` item holds: `[]` is the whole message, `[1.2]` a part, `[1.2.MIME]` a
/// part's own header.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Section {
    pub part: Vec<u32>,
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
    /// Parses what is between the brackets.
    fn parse(section: &[u8]) -> Parsed<Self> {
        let mut r = Reader::new(section);
        let mut part = Vec::new();
        while r.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            part.push(r.number()?);
            if !r.eat(b'.') {
                break;
            }
        }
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

/// The items whose name takes a section in brackets, which may hold spaces
/// (`BODY[HEADER.FIELDS (FROM)]`). In any other name a bracket is one more byte.
const SECTIONED: [&[u8]; 3] = [b"BODY", b"BINARY", b"BINARY.SIZE"];

/// Parses the parenthesized list of items.
///
/// An item this client doesn't ask for is skipped. So is one it does ask for whose value
/// doesn't follow the syntax (`FLAGS NIL`, a broken `BODYSTRUCTURE`): the caller, which
/// knows what it asked for, sees that it is missing, and the other items are still good.
pub(super) fn items(r: &mut Reader<'_>) -> Parsed<Vec<Item>> {
    r.expect(b'(')?;
    let mut items = Vec::new();
    loop {
        r.spaces();
        if r.eat(b')') {
            return Ok(items);
        }
        let start = *r;
        let name = r.take_while(|byte| !matches!(byte, b' ' | b'[' | b'(' | b')' | b'\r' | b'\n'));
        let sectioned = SECTIONED
            .iter()
            .any(|known| name.eq_ignore_ascii_case(known));
        let (name, section) = if sectioned && r.eat(b'[') {
            let section = r.take_while(|byte| !matches!(byte, b']' | b'\r' | b'\n'));
            r.expect(b']')?;
            (name, Some(section))
        } else {
            *r = start;
            (r.word()?, None)
        };
        let name = lossy(name).to_ascii_uppercase();
        // Where a partial fetch starts. This client asks for none.
        if r.eat(b'<') {
            r.number::<u64>()?;
            r.expect(b'>')?;
        }
        r.space()?;
        let mut value = *r;
        match item(&name, section, &mut value) {
            Ok(item) if value.at_boundary() => {
                *r = value;
                items.extend(item);
            }
            _ => {
                r.skip_value()?;
                if !r.at_boundary() {
                    return Err(Malformed);
                }
            }
        }
    }
}

/// Parses the value of the item called `name`. `Ok(None)` is a value that says nothing.
fn item(name: &str, section: Option<&[u8]>, r: &mut Reader<'_>) -> Parsed<Option<Item>> {
    Ok(Some(match (name, section) {
        ("BODY", Some(section)) => Item::Body {
            section: Section::parse(section)?,
            data: r.nstring()?.map(Cow::into_owned),
        },
        (_, Some(_)) => return Err(Malformed),
        ("BODYSTRUCTURE", _) => Item::Structure(structure::body(r)?),
        ("UID", _) => Item::Uid(r.number()?),
        ("FLAGS", _) => Item::Flags(r.list(|r| r.word().map(lossy))?),
        // `NIL` isn't in the syntax; a server that sends it has no date.
        ("INTERNALDATE", _) => match r.nstring()? {
            Some(date) => Item::InternalDate(lossy(&date)),
            None => return Ok(None),
        },
        ("RFC822.SIZE", _) => Item::Size(r.number()?),
        ("MODSEQ", _) => {
            r.expect(b'(')?;
            let modseq = r.number()?;
            r.expect(b')')?;
            Item::ModSeq(modseq)
        }
        ("PREVIEW", _) => Item::Preview(r.nstring()?.map(|preview| lossy(&preview))),
        ("X-GM-MSGID", _) => Item::GmailMsgId(r.number()?),
        ("X-GM-THRID", _) => Item::GmailThrId(r.number()?),
        ("X-GM-LABELS", _) => Item::GmailLabels(r.list(|r| Ok(lossy(&r.astring()?)))?),
        _ => return Err(Malformed),
    }))
}
