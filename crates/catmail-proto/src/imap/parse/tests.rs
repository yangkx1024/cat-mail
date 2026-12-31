use std::collections::HashMap;

use super::corpus::RESPONSES;
use super::fetch::SectionKind;
use super::*;
use crate::mime::{Leaf, MimeNode};

fn parse(raw: &[u8]) -> Option<Line> {
    super::parse(&Bytes::copy_from_slice(raw))
}

fn fetch(raw: &[u8]) -> Vec<Item> {
    match parse(raw) {
        Some(Line::Fetch { items, .. }) => items,
        other => panic!("not a FETCH: {other:?}"),
    }
}

fn structure(raw: &[u8]) -> MimeNode {
    let found = fetch(raw).into_iter().find_map(|item| match item {
        Item::Structure(node) => Some(*node),
        _ => None,
    });
    found.expect("a BODYSTRUCTURE")
}

fn leaf(node: MimeNode) -> Leaf {
    match node {
        MimeNode::Leaf(leaf) => leaf,
        MimeNode::Multipart { .. } => panic!("a multipart"),
    }
}

#[test]
fn reads_every_response_of_the_corpus() {
    for raw in RESPONSES {
        assert!(parse(raw).is_some(), "{:?}", String::from_utf8_lossy(raw));
    }
}

#[test]
fn text_with_and_without_its_code() {
    let Some(Line::Tagged { tag, status, text }) =
        parse(b"C3 NO [AUTHENTICATIONFAILED] Invalid credentials\r\n")
    else {
        panic!("not tagged");
    };
    assert_eq!((tag.as_str(), status), ("C3", Status::No));
    assert_eq!(text.code, Some(Code::Other("AUTHENTICATIONFAILED".into())));
    assert_eq!(text.after_code(), "Invalid credentials");
    assert_eq!(
        text.into_whole(),
        "[AUTHENTICATIONFAILED] Invalid credentials"
    );

    let Some(Line::Status { text, .. }) = parse(b"* OK [UIDNEXT 4] Predicted next UID\r\n") else {
        panic!("not a status");
    };
    assert_eq!(text.code, Some(Code::UidNext(4)));
    assert_eq!(text.after_code(), "Predicted next UID");

    let Some(Line::Status { text, .. }) = parse(b"* OK [oops\r\n") else {
        panic!("not a status");
    };
    assert_eq!((text.after_code(), &text.code), ("[oops", &None));
}

#[test]
fn codes_this_client_acts_on() {
    let code = |raw: &[u8]| match parse(raw) {
        Some(Line::Status { text, .. } | Line::Tagged { text, .. }) => text.code,
        other => panic!("not a status: {other:?}"),
    };
    assert_eq!(
        code(b"* OK [COPYUID 7 9:5,2 12:16,20] Done\r\n"),
        Some(Code::CopyUid {
            uidvalidity: 7,
            source: vec![5..=9, 2..=2],
            destination: vec![12..=16, 20..=20],
        })
    );
    assert_eq!(
        code(b"C1 OK [APPENDUID 38505 3955,3957:3958] done\r\n"),
        Some(Code::AppendUid {
            uidvalidity: 38505,
            uids: vec![3955..=3955, 3957..=3958],
        })
    );
    // IMAP4rev2 alone (RFC 9051).
    assert_eq!(
        code(b"* OK [CAPABILITY IMAP4rev2 AUTH=PLAIN] ready\r\n"),
        Some(Code::Capability(vec![
            "IMAP4rev2".into(),
            "AUTH=PLAIN".into()
        ]))
    );
    assert_eq!(
        code(b"C1 OK [MESSAGELIMIT 1000 23221] partial\r\n"),
        Some(Code::MessageLimit(Some(Limit {
            messages: 1000,
            last_uid: Some(23221),
        })))
    );
    assert_eq!(
        code(b"C1 NO [MESSAGELIMIT 500] too many\r\n"),
        Some(Code::MessageLimit(Some(Limit {
            messages: 500,
            last_uid: None,
        })))
    );
    // Zeros aren't allowed (RFC 9738); the name still says that the server stopped.
    for raw in [
        &b"C1 OK [MESSAGELIMIT 0 0] partial\r\n"[..],
        b"C1 OK [MESSAGELIMIT 1000 0] partial\r\n",
        b"C1 OK [MESSAGELIMIT] partial\r\n",
    ] {
        assert_eq!(code(raw), Some(Code::MessageLimit(None)));
    }
    assert_eq!(
        code(b"* OK [UIDVALIDITY x] ?\r\n"),
        Some(Code::Other("UIDVALIDITY".into()))
    );
    assert_eq!(
        code(b"C1 NO [BADCHARSET ()] no\r\n"),
        Some(Code::BadCharset)
    );
}

#[test]
fn capabilities_without_imap4rev1() {
    assert_eq!(
        parse(b"* CAPABILITY IMAP4rev2 AUTH=PLAIN\r\n"),
        Some(Line::Capability(vec![
            "IMAP4rev2".into(),
            "AUTH=PLAIN".into()
        ]))
    );
}

#[test]
fn a_date_of_nil_is_no_date() {
    assert_eq!(
        fetch(b"* 1 FETCH (UID 3 INTERNALDATE NIL RFC822.SIZE 5)\r\n"),
        [Item::Uid(3), Item::Size(5)]
    );
}

#[test]
fn status_attributes_of_extensions() {
    assert_eq!(
        parse(
            b"* STATUS INBOX (UIDNEXT 5 MAILBOXID (F2212ea87-6097) APPENDLIMIT NIL \
              SIZE 12345678901 UIDVALIDITY 9)\r\n"
        ),
        Some(Line::MailboxStatus {
            uidvalidity: Some(9),
            uidnext: Some(5),
        })
    );
    assert_eq!(
        parse(b"* STATUS INBOX (UIDNEXT NIL)\r\n"),
        Some(Line::MailboxStatus {
            uidvalidity: None,
            uidnext: None,
        })
    );
}

#[test]
fn list_and_search_with_extended_data() {
    assert_eq!(
        parse(b"* LIST (\\Subscribed) \"/\" \"Fruit/Peach\" (\"CHILDINFO\" (\"SUBSCRIBED\"))\r\n"),
        Some(Line::List(Listed {
            attributes: vec!["\\Subscribed".into()],
            delimiter: Some('/'),
            name: "Fruit/Peach".into(),
        }))
    );
    assert_eq!(
        parse(b"* SEARCH 2 5 6 (MODSEQ 917162500)\r\n"),
        Some(Line::Search(vec![2, 5, 6]))
    );
}

#[test]
fn kinds_this_client_does_not_read() {
    for raw in [
        &b"* NAMESPACE ((\"\" \"/\")) NIL NIL\r\n"[..],
        b"* ID (\"name\" \"x\")\r\n",
        b"* FLAGS (\\Seen)\r\n",
        b"* 3 RECENT\r\n",
        b"* LSUB () \".\" a\r\n",
        b"* XSOMETHING whatever ( it holds\r\n",
    ] {
        assert_eq!(parse(raw), Some(Line::Other));
    }
}

#[test]
fn what_does_not_follow_the_syntax_is_no_response() {
    for raw in [
        &b""[..],
        b"\r\n",
        b"* OK no line end",
        b"*\r\n",
        b"* \r\n",
        b"C1\r\n",
        b"C1 FINE\r\n",
        b"* 12 FETCH\r\n",
        b"* 12 FETCH UID 3\r\n",
        b"* 12 FETCH (UID 3\r\n",
        b"* 12 FETCH (UID 3) more\r\n",
        b"* 12 FETCH (BODY[] {5}\r\nabc)\r\n",
        b"* 12 FETCH (X-NEW (unbalanced)\r\n",
        b"* 4294967296 EXISTS\r\n",
        b"* 3 EXISTS 4\r\n",
        b"* SEARCH 1 x\r\n",
        // Only `(MODSEQ n)` may follow the numbers, and nothing may follow it.
        b"* SEARCH 1 (2 3)\r\n",
        b"* SEARCH 1 (MODSEQ 5) 2\r\n",
        b"* SEARCH 1 (MODSEQ)\r\n",
        // Results in a form this client doesn't ask for must not look like none.
        b"* ESEARCH (TAG \"C1\") UID ALL 1:3\r\n",
        b"* SEARCH 4294967296\r\n",
        b"* LIST (\\Noselect) \"/\"\r\n",
        b"* LIST \\Noselect \"/\" a\r\n",
        b"* STATUS a (UIDNEXT)\r\n",
        b"* STATUS a UIDNEXT 3\r\n",
        b"* VANISHED \r\n",
        b"* VANISHED (EARLIER) \r\n",
        b"* VANISHED 1,\r\n",
    ] {
        assert_eq!(parse(raw), None, "{:?}", String::from_utf8_lossy(raw));
    }
}

#[test]
fn a_broken_item_leaves_the_others() {
    assert_eq!(
        fetch(b"* 1 FETCH (UID 2 BODYSTRUCTURE (\"TEXT\" \"PLAIN\" oops) FLAGS (\\Seen))\r\n"),
        [Item::Uid(2), Item::Flags(vec!["\\Seen".into()])]
    );
    assert_eq!(
        fetch(b"* 1 FETCH (FLAGS NIL UID 2 RFC822.SIZE 5000000000 MODSEQ 7)\r\n"),
        [Item::Uid(2)]
    );
}

#[test]
fn items_of_extensions_are_skipped_whatever_they_nest() {
    assert_eq!(
        fetch(
            b"* 1 FETCH (UID 2 BINARY[1] ~{3}\r\n\x00\x01\x02 X-NEW ((a (b)) \"c)\" {2}\r\n))) \
              BODY (\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 1 1) FLAGS (\\Seen))\r\n"
        ),
        [Item::Uid(2), Item::Flags(vec!["\\Seen".into()])]
    );
}

#[test]
fn sections() {
    let sections: Vec<_> = fetch(
        b"* 1 FETCH (BODY[] NIL BODY[1.2] NIL BODY[1.2.MIME] NIL BODY[HEADER.FIELDS (FROM)] NIL \
          BODY[TEXT]<0> NIL BODY[1.WHAT] NIL BODY[HEADER.FIELDS (\"a]b\" {4}\r\nFROM)] NIL)\r\n",
    )
    .into_iter()
    .map(|item| match item {
        Item::Body {
            section,
            data: None,
        } => (section.to_string(), section.kind),
        other => panic!("not a body: {other:?}"),
    })
    .collect();
    assert_eq!(
        sections,
        [
            (String::new(), None),
            ("1.2".into(), None),
            ("1.2.MIME".into(), Some(SectionKind::Mime)),
            ("HEADER".into(), Some(SectionKind::Header)),
            ("TEXT".into(), Some(SectionKind::Text)),
            // Field names are strings of any form (RFC 3501 §6.4.5).
            ("HEADER".into(), Some(SectionKind::Header)),
        ]
    );
}

#[test]
fn a_section_that_is_not_one_is_skipped() {
    assert_eq!(
        fetch(
            b"* 1 FETCH (BODY[0] NIL BODY[01] NIL BODY[1.] NIL BODY[1..2] NIL BODY[.MIME] NIL \
              BODY[1MIME] NIL UID 2)\r\n"
        ),
        [Item::Uid(2)]
    );
}

#[test]
fn a_request_is_read_back_as_the_section_it_asked_for() {
    let part = Section::of("1.2".parse().unwrap());
    assert_eq!(Section::default().peek(), "BODY.PEEK[]");
    assert_eq!(part.peek(), "BODY.PEEK[1.2]");
    assert_eq!(
        Section::peek_header_fields(&["DATE", "FROM"]),
        "BODY.PEEK[HEADER.FIELDS (DATE FROM)]"
    );
    // The answer names the section without `.PEEK`.
    let answer = format!(
        "* 1 FETCH ({} NIL {} NIL {} NIL)\r\n",
        Section::default().peek(),
        part.peek(),
        Section::peek_header_fields(&["DATE", "FROM"]),
    )
    .replace(".PEEK", "");
    let sections: Vec<_> = fetch(answer.as_bytes())
        .into_iter()
        .map(|item| match item {
            Item::Body { section, .. } => section,
            other => panic!("not a body: {other:?}"),
        })
        .collect();
    assert_eq!(sections, [Section::default(), part, Section::header()]);
}

#[test]
fn a_body_is_not_copied_out_of_its_response() {
    let raw = Bytes::from(b"* 1 FETCH (UID 7 BODY[] {5}\r\nhello)\r\n".to_vec());
    let buffer = raw.as_ptr();
    let Some(Line::Fetch { items, .. }) = super::parse(&raw) else {
        panic!("not a FETCH");
    };
    drop(raw);
    let body = items.into_iter().find_map(|item| match item {
        Item::Body { data, .. } => data,
        _ => None,
    });
    // With the response gone the body owns the buffer, and a vector takes it over.
    let body = Vec::from(body.unwrap());
    assert_eq!(body, b"hello");
    assert_eq!(body.as_ptr(), buffer);
}

#[test]
fn gmail_labels_in_any_string_form() {
    assert_eq!(
        fetch(b"* 1 FETCH (UID 4 X-GM-LABELS ({5}\r\na \"b\" \"\\\\Inbox\" \\Sent Work \"x\\\"y\"))\r\n"),
        [
            Item::Uid(4),
            Item::GmailLabels(vec![
                "a \"b\"".into(),
                "\\Inbox".into(),
                "\\Sent".into(),
                "Work".into(),
                "x\"y".into(),
            ])
        ]
    );
}

#[test]
fn a_lone_backslash_in_a_quoted_string_is_kept() {
    assert_eq!(
        fetch(b"* 1 FETCH (PREVIEW \"C:\\temp \\\\ \\\"q\\\"\")\r\n"),
        [Item::Preview(Some("C:\\temp \\ \"q\"".into()))]
    );
}

#[test]
fn structure_strings_keep_their_bytes() {
    let part = leaf(structure(
        b"* 1 FETCH (BODYSTRUCTURE (\"application\" \"pdf\" (\"name\" \"\xb1\xa8\xb8\xe6.pdf\") \
          \"<id>\" NIL \"base64\" 10 NIL (\"attachment\" (\"filename\" {8}\r\n\xb1\xa8\xb8\xe6.pdf)) NIL))\r\n",
    ));
    assert_eq!(
        part,
        Leaf {
            media_type: b"application".to_vec(),
            subtype: b"pdf".to_vec(),
            params: vec![(b"name".to_vec(), b"\xb1\xa8\xb8\xe6.pdf".to_vec())],
            content_id: Some(b"<id>".to_vec()),
            encoding: b"base64".to_vec(),
            size: 10,
            disposition: Some((
                b"attachment".to_vec(),
                vec![(b"filename".to_vec(), b"\xb1\xa8\xb8\xe6.pdf".to_vec())]
            )),
        }
    );
}

#[test]
fn a_multipart_with_no_parts() {
    assert_eq!(
        structure(b"* 1 FETCH (BODYSTRUCTURE (\"MIXED\" (\"BOUNDARY\" \"abc\") NIL NIL))\r\n"),
        MimeNode::Multipart {
            subtype: b"MIXED".to_vec(),
            children: Vec::new(),
        }
    );
}

#[test]
fn an_attached_message_is_one_part_with_its_disposition() {
    let part = leaf(structure(
        b"* 1 FETCH (BODYSTRUCTURE (\"message\" \"rfc822\" NIL NIL NIL \"7BIT\" 300 \
          (NIL \"Hi )\" NIL NIL NIL NIL NIL NIL NIL NIL) \
          ((\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 3 1)(\"MIXED\") \"MIXED\") 9 NIL \
          (\"attachment\" NIL)))\r\n",
    ));
    assert_eq!(part.size, 300);
    assert_eq!(part.disposition, Some((b"attachment".to_vec(), vec![])));
}

#[test]
fn nesting_too_deep_drops_the_structure_alone() {
    let deep = |depth: usize| {
        let mut raw = b"* 1 FETCH (UID 1 BODYSTRUCTURE ".to_vec();
        raw.extend(b"(".repeat(depth));
        raw.extend(b"(\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 1 1)");
        raw.extend(b" \"MIXED\")".repeat(depth));
        raw.extend(b")\r\n");
        raw
    };
    assert_eq!(fetch(&deep(8)).len(), 2);
    assert_eq!(fetch(&deep(100_000)), [Item::Uid(1)]);
    // Nesting that never closes, in a structure and in an item this client skips.
    let mut open = b"* 1 FETCH (UID 1 BODYSTRUCTURE ".to_vec();
    open.extend(b"(".repeat(100_000));
    open.extend(b"\r\n");
    assert_eq!(parse(&open), None);
    let mut open = b"* 1 FETCH (X ".to_vec();
    open.extend(b"(".repeat(100_000));
    open.extend(b"\r\n");
    assert_eq!(parse(&open), None);
}

#[test]
fn a_bracket_inside_parentheses_does_not_end_the_code() {
    let text = b"[PERMANENTFLAGS (\\Seen OIB-Seen-[Gmail]/All \\*)] Limited";
    let (code, length) = super::code(text).unwrap();
    assert_eq!(code, Code::Other("PERMANENTFLAGS".into()));
    assert_eq!(&text[length..], b"Limited");
    // Parentheses that never close are read once, not once for each of them.
    let mut open = b"[X ".to_vec();
    open.extend(b"(".repeat(1_000_000));
    open.extend(b"] text");
    let (_, length) = super::code(&open).unwrap();
    assert_eq!(&open[length..], b"text");
}

/// Cuts every response short at each byte, and changes each byte in turn: whatever comes
/// out, the parser must return instead of panicking.
#[test]
fn damaged_responses_never_panic() {
    const SWAPS: &[u8] = b"()[]{}<>\"\\ \r\n~019NIL*+\x00\xff";
    for raw in RESPONSES {
        for end in 0..raw.len() {
            parse(&raw[..end]);
            let mut cut = raw[..end].to_vec();
            cut.extend(b"\r\n");
            parse(&cut);
        }
        let mut damaged = raw.to_vec();
        for at in 0..raw.len() {
            for &swap in SWAPS {
                damaged[at] = swap;
                parse(&damaged);
            }
            damaged.remove(at);
            parse(&damaged);
            damaged.insert(at, raw[at]);
        }
    }
}

/// 报告.pdf written in raw GBK bytes beside GBK text, as real servers hand it back in
/// `BODYSTRUCTURE` (seen 2026-12-31). The name is read from the structure alone.
#[test]
fn a_name_in_raw_bytes_as_servers_hand_it_back() {
    let responses = [
        // Dovecot and 163: the bytes, in a literal.
        (
            &b"* 1 FETCH (BODYSTRUCTURE ((\"text\" \"plain\" (\"charset\" \"gbk\") NIL NIL \"7BIT\" 7 1 NIL NIL NIL)(\"application\" \"pdf\" (\"name\" {8}\r\n\xb1\xa8\xb8\xe6.pdf) NIL NIL \"base64\" 14 NIL (\"attachment\" (\"filename\" {8}\r\n\xb1\xa8\xb8\xe6.pdf)) NIL) \"mixed\" (\"boundary\" \"b\") NIL NIL))\r\n"[..],
            "报告.pdf",
        ),
        // QQ: the bytes between quotes in one place, an encoded word of its own in the other.
        (
            &b"* 1 FETCH (BODYSTRUCTURE ((\"TEXT\" \"PLAIN\" (\"charset\" \"gbk\") NIL NIL NIL 7 1 NIL NIL NIL)(\"APPLICATION\" \"PDF\" (\"name\" \"=?utf-8?B?5oql5ZGKLnBkZg==?=\") NIL NIL \"BASE64\" 12 NIL (\"attachment\" (\"filename\" \"\xb1\xa8\xb8\xe6.pdf\")) NIL) \"MIXED\" (\"BOUNDARY\" \"b\") NIL NIL))\r\n"[..],
            "报告.pdf",
        ),
        // Gmail: an encoded word of its own, in UTF-8.
        (
            &b"* 1 FETCH (BODYSTRUCTURE ((\"TEXT\" \"PLAIN\" (\"CHARSET\" \"gbk\") NIL NIL \"7BIT\" 5 1 NIL NIL NIL)(\"APPLICATION\" \"PDF\" (\"NAME\" \"=?UTF-8?Q?=E6=8A=A5=E5=91=8A.pdf?=\") NIL NIL \"BASE64\" 12 NIL (\"ATTACHMENT\" (\"FILENAME\" \"=?UTF-8?Q?=E6=8A=A5=E5=91=8A.pdf?=\")) NIL) \"MIXED\" (\"BOUNDARY\" \"b\") NIL NIL))\r\n"[..],
            "报告.pdf",
        ),
        // Outlook: an encoded word of its own, in the text's charset.
        (
            &b"* 1 FETCH (BODYSTRUCTURE ((\"text\" \"plain\" (\"charset\" \"gbk\") NIL NIL \"7BIT\" 5 0 NIL NIL NIL NIL)(\"application\" \"pdf\" (\"name\" \"=?gb2312?B?sai45i5wZGY=?=\") NIL NIL \"base64\" 14 NIL (\"attachment\" (\"filename\" \"=?gb2312?B?sai45i5wZGY=?=\")) NIL NIL) \"mixed\" (\"boundary\" \"b\") NIL NIL) UID 18)\r\n"[..],
            "报告.pdf",
        ),
        // iCloud: each byte read as Latin-1 and sent as UTF-8. Nothing in the structure says
        // so: the name is turned back into bytes because these read as GBK.
        (
            &b"* 1 FETCH (UID 3 BODYSTRUCTURE ((\"text\" \"plain\" (\"CHARSET\" \"gbk\") NIL NIL NIL 5 1 NIL NIL NIL NIL)(\"application\" \"pdf\" (\"NAME\" \"\xc2\xb1\xc2\xa8\xc2\xb8\xc3\xa6.pdf\") NIL NIL \"base64\" 12 NIL (\"ATTACHMENT\" (\"FILENAME\" \"\xc2\xb1\xc2\xa8\xc2\xb8\xc3\xa6.pdf\")) NIL NIL) \"mixed\" (\"BOUNDARY\" \"b\") NIL NIL NIL))\r\n"[..],
            "报告.pdf",
        ),
    ];
    for (raw, read) in responses {
        let content = structure(raw).content(&HashMap::new());
        let pdf = content
            .parts
            .iter()
            .find(|p| p.mime_type == "application/pdf");
        let name = pdf.and_then(|p| p.filename.as_deref());
        assert_eq!(name, Some(read), "{:?}", String::from_utf8_lossy(raw));
    }
}
