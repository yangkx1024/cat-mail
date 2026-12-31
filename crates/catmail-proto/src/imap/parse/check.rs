//! Compares this parser with `imap-proto`, which the connection ran on before (#598):
//! whatever `imap-proto` reads, this parser must read the same way.
//!
//! The connection calls [`agrees`] for every response when the `parser-check` feature is on,
//! as it is in tests, so each test against the fake servers and Dovecot checks the parser on
//! what it receives. This goes away with `imap-proto`.

use bytes::Bytes;
use imap_proto::{
    AttributeValue, BodyContentCommon, BodyContentSinglePart, BodyParams, BodyStructure,
    Capability, ContentEncoding, MailboxDatum, MessageSection, NameAttribute, Outcome, Response,
    ResponseCode, SectionPath, StatusAttribute,
};

use super::{Code, Item, Line, Listed, Section, SectionKind, Status, Text, lossy, names};
use crate::mime::{Leaf, MimeNode, Params};

/// Panics if this parser reads `raw` differently from `imap-proto`. Where `imap-proto` gives
/// up, this parser may go further, and nothing is compared: the result says whether it was.
pub(crate) fn agrees(raw: &Bytes) -> bool {
    // The commit of `imap-proto` we pin panics on this one.
    if raw
        .windows(16)
        .any(|window| window.eq_ignore_ascii_case(b"INTERNALDATE NIL"))
    {
        return false;
    }
    let Ok((&[], theirs)) = Response::parse(raw) else {
        return false;
    };
    let theirs = translated(raw, &theirs);
    let ours = super::parse(raw).map(folded);
    assert!(
        ours.as_ref() == Some(&theirs),
        "the parsers disagree on {:?}\n  ours: {ours:?}\n  imap-proto: {theirs:?}",
        String::from_utf8_lossy(&raw[..raw.len().min(4096)]),
    );
    true
}

/// Folds what the two parsers may differ in without it mattering: `imap-proto` upper-cases
/// the names it knows and turns bytes that aren't UTF-8 into U+FFFD. The text is compared
/// without its code.
fn folded(line: Line) -> Line {
    let text = |text: Text| {
        let code_length = match text.code {
            Some(Code::Other(_)) => super::code(text.shown.as_bytes()).map_or(0, |(_, n)| n),
            _ => 0,
        };
        Text {
            shown: text.shown.get(code_length..).unwrap_or_default().to_owned(),
            code: text.code.map(|code| match code {
                Code::Capability(names) => Code::Capability(upper(names)),
                code => code,
            }),
        }
    };
    match line {
        Line::Tagged {
            tag,
            status,
            text: t,
        } => Line::Tagged {
            tag,
            status,
            text: text(t),
        },
        Line::Status { status, text: t } => Line::Status {
            status,
            text: text(t),
        },
        Line::Capability(names) => Line::Capability(upper(names)),
        Line::List(listed) => Line::List(Listed {
            attributes: upper(listed.attributes),
            name: inbox(listed.name),
            ..listed
        }),
        Line::Fetch { seq, items } => Line::Fetch {
            seq,
            items: items
                .into_iter()
                .map(|item| match item {
                    Item::Structure(node) => Item::Structure(folded_node(node)),
                    item => item,
                })
                .collect(),
        },
        line => line,
    }
}

fn upper(names: Vec<String>) -> Vec<String> {
    names.iter().map(|name| name.to_ascii_uppercase()).collect()
}

fn inbox(name: String) -> String {
    match name.eq_ignore_ascii_case("INBOX") {
        true => "INBOX".to_owned(),
        false => name,
    }
}

fn folded_node(node: MimeNode) -> MimeNode {
    let fold = |bytes: Vec<u8>| lossy(&bytes).to_ascii_uppercase().into_bytes();
    let same = |bytes: Vec<u8>| lossy(&bytes).into_bytes();
    let params = |params: Params| -> Params {
        params
            .into_iter()
            .map(|(name, value)| (same(name), same(value)))
            .collect()
    };
    match node {
        MimeNode::Multipart { subtype, children } => MimeNode::Multipart {
            subtype: fold(subtype),
            children: children.into_iter().map(folded_node).collect(),
        },
        MimeNode::Leaf(leaf) => MimeNode::Leaf(Leaf {
            media_type: fold(leaf.media_type),
            subtype: fold(leaf.subtype),
            params: params(leaf.params),
            content_id: leaf.content_id.map(same),
            encoding: fold(leaf.encoding),
            size: leaf.size,
            disposition: leaf
                .disposition
                .map(|(kind, with)| (same(kind), params(with))),
        }),
    }
}

/// What this parser should make of a response that `imap-proto` read as `theirs`.
fn translated(raw: &[u8], theirs: &Response<'_>) -> Line {
    match theirs {
        Response::Continue(_) => Line::Continue,
        Response::Done {
            tag,
            status,
            outcome,
        } => Line::Tagged {
            tag: tag.0.clone(),
            status: status_of(status),
            text: text_of(outcome),
        },
        Response::Data { status, outcome } => Line::Status {
            status: status_of(status),
            text: text_of(outcome),
        },
        Response::Capabilities(capabilities) => Line::Capability(capabilities_of(capabilities)),
        Response::Expunge(seq) => Line::Expunge(*seq),
        Response::Vanished { earlier, uids } => Line::Vanished {
            earlier: *earlier,
            uids: uids
                .iter()
                .map(|range| *range.start().min(range.end())..=*range.start().max(range.end()))
                .collect(),
        },
        Response::Fetch(seq, items) => Line::Fetch {
            seq: *seq,
            items: items.iter().filter_map(item_of).collect(),
        },
        Response::MailboxData(MailboxDatum::Exists(exists)) => Line::Exists(*exists),
        // `imap-proto` reads `LSUB` as `LIST`. This client never sends it.
        Response::MailboxData(MailboxDatum::List(list))
            if raw
                .get(2..6)
                .is_some_and(|word| word.eq_ignore_ascii_case(b"LIST")) =>
        {
            Line::List(Listed {
                attributes: list.name_attributes.iter().map(attribute_of).collect(),
                delimiter: list.delimiter.as_ref().and_then(|d| d.chars().next()),
                name: list.name.to_string(),
            })
        }
        Response::MailboxData(MailboxDatum::Status { status, .. }) => {
            let (mut uidvalidity, mut uidnext) = (None, None);
            for attribute in status {
                match attribute {
                    StatusAttribute::UidValidity(v) => uidvalidity = Some(*v),
                    StatusAttribute::UidNext(n) => uidnext = Some(*n),
                    _ => {}
                }
            }
            Line::MailboxStatus {
                uidvalidity,
                uidnext,
            }
        }
        Response::MailboxData(MailboxDatum::Search(found)) => Line::Search(found.clone()),
        _ => Line::Other,
    }
}

fn status_of(status: &imap_proto::Status) -> Status {
    match status {
        imap_proto::Status::Ok => Status::Ok,
        imap_proto::Status::No => Status::No,
        imap_proto::Status::Bad => Status::Bad,
        imap_proto::Status::PreAuth => Status::PreAuth,
        imap_proto::Status::Bye => Status::Bye,
    }
}

fn capabilities_of(capabilities: &[Capability<'_>]) -> Vec<String> {
    capabilities
        .iter()
        .map(|capability| match capability {
            Capability::Imap4rev1 => "IMAP4REV1".to_owned(),
            Capability::Auth(mechanism) => format!("AUTH={mechanism}").to_ascii_uppercase(),
            Capability::Atom(atom) => atom.to_ascii_uppercase(),
        })
        .collect()
}

fn text_of(outcome: &Outcome<'_>) -> Text {
    let information = outcome.information.as_deref().unwrap_or_default();
    let (code, text) = match &outcome.code {
        Some(code) => (Some(code_of(code)), information),
        None => unknown_code(information),
    };
    Text {
        code,
        shown: text.to_owned(),
    }
}

fn code_of(code: &ResponseCode<'_>) -> Code {
    let other = |name: &str| Code::Other(name.to_owned());
    match code {
        ResponseCode::Capabilities(capabilities) => Code::Capability(capabilities_of(capabilities)),
        ResponseCode::UidValidity(v) => Code::UidValidity(*v),
        ResponseCode::UidNext(n) => Code::UidNext(*n),
        ResponseCode::HighestModSeq(m) => Code::HighestModSeq(*m),
        ResponseCode::AppendUid(uidvalidity, uids) => Code::AppendUid {
            uidvalidity: *uidvalidity,
            uids: uid_set_of(uids),
        },
        ResponseCode::CopyUid(uidvalidity, source, destination) => Code::CopyUid {
            uidvalidity: *uidvalidity,
            source: uid_set_of(source),
            destination: uid_set_of(destination),
        },
        ResponseCode::BadCharset(_) => Code::BadCharset,
        ResponseCode::MessageLimit { limit, last_uid } => Code::MessageLimit {
            limit: Some(*limit),
            last_uid: *last_uid,
        },
        ResponseCode::Alert => other("ALERT"),
        ResponseCode::Parse => other("PARSE"),
        ResponseCode::PermanentFlags(_) => other("PERMANENTFLAGS"),
        ResponseCode::ReadOnly => other("READ-ONLY"),
        ResponseCode::ReadWrite => other("READ-WRITE"),
        ResponseCode::TryCreate => other("TRYCREATE"),
        ResponseCode::Unseen(_) => other("UNSEEN"),
        ResponseCode::UidNotSticky => other("UIDNOTSTICKY"),
        ResponseCode::UidRequired => other("UIDREQUIRED"),
        _ => other("METADATA"),
    }
}

/// A code `imap-proto` doesn't know stays at the start of the text.
fn unknown_code(information: &str) -> (Option<Code>, &str) {
    let found = information
        .strip_prefix('[')
        .and_then(|rest| rest.split_once(']'));
    let Some((code, after)) = found else {
        return (None, information);
    };
    let (name, arguments) = code.split_once(' ').unwrap_or((code, ""));
    if name.is_empty() {
        return (None, information);
    }
    let code = match name.to_ascii_uppercase().as_str() {
        // `imap-proto` wants `IMAP4rev1` among them, a charset in `BADCHARSET ()`, and no
        // zero in `MESSAGELIMIT`.
        "CAPABILITY" => Code::Capability(upper(names(arguments.as_bytes()))),
        "BADCHARSET" => Code::BadCharset,
        "MESSAGELIMIT" => Code::MessageLimit {
            limit: None,
            last_uid: None,
        },
        name => Code::Other(name.to_owned()),
    };
    (Some(code), after.strip_prefix(' ').unwrap_or(after))
}

fn uid_set_of(set: &[imap_proto::rfc4315::UidSetMember]) -> super::UidSet {
    use imap_proto::rfc4315::UidSetMember;
    set.iter()
        .map(|member| match member {
            UidSetMember::Uid(uid) => *uid..=*uid,
            UidSetMember::UidRange(range) => range.clone(),
        })
        .collect()
}

fn attribute_of(attribute: &NameAttribute<'_>) -> String {
    let name = match attribute {
        NameAttribute::NoInferiors => "\\Noinferiors",
        NameAttribute::NoSelect => "\\Noselect",
        NameAttribute::Marked => "\\Marked",
        NameAttribute::Unmarked => "\\Unmarked",
        NameAttribute::All => "\\All",
        NameAttribute::Archive => "\\Archive",
        NameAttribute::Drafts => "\\Drafts",
        NameAttribute::Flagged => "\\Flagged",
        NameAttribute::Junk => "\\Junk",
        NameAttribute::Sent => "\\Sent",
        NameAttribute::Trash => "\\Trash",
        NameAttribute::Extension(name) => name,
        _ => "",
    };
    name.to_ascii_uppercase()
}

fn item_of(item: &AttributeValue<'_>) -> Option<Item> {
    let strings = |all: &[std::borrow::Cow<'_, str>]| all.iter().map(|s| s.to_string()).collect();
    Some(match item {
        AttributeValue::Uid(uid) => Item::Uid(*uid),
        AttributeValue::Flags(flags) => Item::Flags(strings(flags)),
        AttributeValue::InternalDate(date) => Item::InternalDate(date.to_string()),
        AttributeValue::Rfc822Size(size) => Item::Size(*size),
        AttributeValue::ModSeq(modseq) => Item::ModSeq(*modseq),
        AttributeValue::BodySection { section, data, .. } => Item::Body {
            section: section_of(section.as_ref()),
            data: data.as_ref().map(|data| Bytes::copy_from_slice(data)),
        },
        AttributeValue::BodyStructure(structure) => {
            Item::Structure(folded_node(mime_node(structure)))
        }
        AttributeValue::Preview(preview) => {
            Item::Preview(preview.as_ref().map(|preview| preview.to_string()))
        }
        AttributeValue::GmailMsgId(id) => Item::GmailMsgId(*id),
        AttributeValue::GmailThrId(id) => Item::GmailThrId(*id),
        AttributeValue::GmailLabels(labels) => Item::GmailLabels(strings(labels)),
        _ => return None,
    })
}

fn section_of(section: Option<&SectionPath>) -> Section {
    let kind = |kind: &MessageSection| match kind {
        MessageSection::Header => SectionKind::Header,
        MessageSection::Mime => SectionKind::Mime,
        MessageSection::Text => SectionKind::Text,
    };
    match section {
        None => Section::default(),
        Some(SectionPath::Full(of)) => Section {
            part: Vec::new(),
            kind: Some(kind(of)),
        },
        Some(SectionPath::Part(part, of)) => Section {
            part: part.clone(),
            kind: of.as_ref().map(kind),
        },
    }
}

fn mime_node(structure: &BodyStructure<'_>) -> MimeNode {
    match structure {
        BodyStructure::Multipart { common, bodies, .. } => MimeNode::Multipart {
            subtype: bytes(&common.ty.subtype),
            children: bodies.iter().map(mime_node).collect(),
        },
        BodyStructure::Basic { common, other, .. }
        | BodyStructure::Text { common, other, .. }
        | BodyStructure::Message { common, other, .. } => MimeNode::Leaf(leaf(common, other)),
    }
}

fn leaf(common: &BodyContentCommon<'_>, other: &BodyContentSinglePart<'_>) -> Leaf {
    Leaf {
        media_type: bytes(&common.ty.ty),
        subtype: bytes(&common.ty.subtype),
        params: pairs(&common.ty.params),
        content_id: other.id.as_deref().map(bytes),
        encoding: encoding(&other.transfer_encoding).as_bytes().to_vec(),
        size: other.octets,
        disposition: common
            .disposition
            .as_ref()
            .map(|d| (bytes(&d.ty), pairs(&d.params))),
    }
}

fn encoding<'a>(encoding: &'a ContentEncoding<'_>) -> &'a str {
    match encoding {
        ContentEncoding::SevenBit => "7BIT",
        ContentEncoding::EightBit => "8BIT",
        ContentEncoding::Binary => "BINARY",
        ContentEncoding::Base64 => "BASE64",
        ContentEncoding::QuotedPrintable => "QUOTED-PRINTABLE",
        ContentEncoding::Other(other) => other,
    }
}

fn bytes(s: &str) -> Vec<u8> {
    s.as_bytes().to_vec()
}

fn pairs(params: &BodyParams<'_>) -> Params {
    params
        .iter()
        .flatten()
        .map(|(k, v)| (bytes(k), bytes(v)))
        .collect()
}
