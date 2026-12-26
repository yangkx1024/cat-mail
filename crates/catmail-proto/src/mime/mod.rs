//! MIME helpers built on `mail-parser`: summary headers, message content extraction (plain
//! text, sanitized HTML, attachments) from raw messages or `BODYSTRUCTURE` plus fetched parts,
//! outgoing message building via `mail-builder`, and HTML sanitization via `catmail-html`.

mod build;
mod content;
mod structure;

use std::borrow::Cow;

use catmail_types::Address;
use encoding_rs::{Encoding, UTF_8};
use mail_parser::{AddressList, MessageParser, TextList};

pub use build::{InvalidHeader, Outgoing, OutgoingAttachment, build_message};
pub use content::{
    CONTENT_VERSION, Content, ParsedDraft, Part, decode_transfer, is_inline, parse_draft,
    parse_draft_recipients, parse_message, preview_snippet, sanitized_html,
};
pub use structure::{Leaf, MimeNode, Params};

/// Header fields requested by the sync engine for message lists (`HEADER.FIELDS`).
pub const SUMMARY_HEADER_FIELDS: &[&str] = &[
    "DATE",
    "FROM",
    "TO",
    "CC",
    "SUBJECT",
    "MESSAGE-ID",
    "IN-REPLY-TO",
    "REFERENCES",
    "REPLY-TO",
];

/// Decoded summary headers.
///
/// RFC 2047 encoded words and legacy charsets (`GBK`, `Big5`, `ISO-2022-JP`, etc.) are decoded to
/// UTF-8, along with raw 8-bit fields whose charset matches `hints`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Headers {
    pub subject: Option<String>,
    pub from: Vec<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub reply_to: Vec<Address>,
    /// `Date` header as Unix seconds.
    pub date: Option<i64>,
    /// Without angle brackets.
    pub message_id: Option<String>,
    pub in_reply_to: Vec<String>,
    pub references: Vec<String>,
}

/// Parses a header block (or full message, ignoring the body) into [`Headers`].
///
/// Never fails: unparseable fields remain empty. Raw 8-bit fields are decoded using the first
/// matching charset in `hints` (typically the message's text-part charsets).
pub fn parse_headers(raw: &[u8], hints: &[&str]) -> Headers {
    summary_headers(&transcode_fields(raw, hints))
}

fn summary_headers(raw: &[u8]) -> Headers {
    let Some(msg) = MessageParser::new().parse_headers(raw) else {
        return Headers::default();
    };
    Headers {
        // `mail-parser` 1.0 returns empty `Subject` headers as `Some("")`; normalize to `None` to
        // match prior rows.
        subject: msg.subject().filter(|s| !s.is_empty()).map(String::from),
        from: addresses(msg.from()),
        to: addresses(msg.to()),
        cc: addresses(msg.cc()),
        reply_to: addresses(msg.reply_to()),
        date: msg.date().map(|d| d.to_timestamp()),
        message_id: msg
            .message_id()
            .filter(|id| fits_in_angle_brackets(id))
            .map(String::from),
        in_reply_to: id_list(msg.in_reply_to()),
        references: id_list(msg.references()),
    }
}

/// The display name of a parsed mailbox, if one is written.
fn name<'a>(mailbox: &'a mail_parser::Mailbox<'_>) -> Option<&'a str> {
    mailbox.name().map(str::trim).filter(|n| !n.is_empty())
}

/// Converts a parsed mailbox to the crate's address pair, if it has an address.
fn address(mailbox: mail_parser::Mailbox<'_>) -> Option<Address> {
    Some(Address {
        name: name(&mailbox).map(String::from),
        email: mailbox.address()?.trim().to_owned(),
    })
}

/// Converts a parsed address list to the crate's address pairs.
pub(super) fn addresses(value: Option<AddressList<'_>>) -> Vec<Address> {
    value
        .into_iter()
        .flat_map(|a| a.mailboxes())
        .filter_map(address)
        .collect()
}

/// The recipients of one field of a draft another client wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DraftRecipients {
    pub addresses: Vec<Address>,
    /// What stands where an address isn't written yet (the `bob` of `To: bob` or
    /// `To: bob <`), as text: a draft is saved while it is being typed.
    pub unfinished: Vec<String>,
}

/// Converts a draft's parsed address list without dropping a recipient: a mailbox that has
/// no address yet is kept as the text written for it.
///
/// `fields` is every field of one name (`all_to`, not `to`, which reads the last one only):
/// a draft that repeats a field keeps the recipients of each.
pub(super) fn draft_addresses<'a>(
    fields: impl IntoIterator<Item = AddressList<'a>>,
) -> DraftRecipients {
    let mut recipients = DraftRecipients::default();
    for mailbox in fields.into_iter().flat_map(|a| a.mailboxes()) {
        let written = name(&mailbox).map(String::from);
        match address(mailbox).filter(|a| !a.email.is_empty()) {
            Some(address) => recipients.addresses.push(address),
            None => recipients.unfinished.extend(written),
        }
    }
    recipients
}

/// Decodes raw 8-bit non-UTF-8 header fields in `raw` using the first matching charset in `hints`.
///
/// Some clients write local encodings (such as GBK) instead of RFC 2047 or RFC 2231, which
/// `mail-parser` turns into U+FFFD. Converting each field before header parsing avoids
/// misinterpreting GBK bytes that match `\` or `"`. Borrows `raw` if no field changed.
pub(crate) fn transcode_fields<'a>(raw: &'a [u8], hints: &[&str]) -> Cow<'a, [u8]> {
    if std::str::from_utf8(raw).is_ok() {
        return Cow::Borrowed(raw);
    }
    let encodings = legacy_encodings(hints);
    if encodings.is_empty() {
        return Cow::Borrowed(raw);
    }
    let Some(message) = MessageParser::new().parse_headers(raw) else {
        return Cow::Borrowed(raw);
    };
    let mut fields = String::new();
    let mut converted = false;
    for header in message.headers() {
        let Some(field) = raw.get(header.offset_field() as usize..header.offset_end() as usize)
        else {
            return Cow::Borrowed(raw);
        };
        if let Ok(field) = std::str::from_utf8(field) {
            fields.push_str(field);
        } else if let Some(field) = encodings
            .iter()
            .find_map(|e| e.decode_without_bom_handling_and_without_replacement(field))
        {
            fields.push_str(&field);
            converted = true;
        } else {
            fields.push_str(&String::from_utf8_lossy(field));
        }
    }
    fields.push_str("\r\n");
    if converted {
        Cow::Owned(fields.into_bytes())
    } else {
        Cow::Borrowed(raw)
    }
}

/// Resolves `labels` into unique ASCII-compatible non-UTF-8 encodings for decoding raw 8-bit
/// headers.
///
/// Excludes UTF-8 (already valid), encodings that alter ASCII bytes such as UTF-16 or ISO-2022-JP
/// (which corrupt header names, colons, and line endings), and US-ASCII labels (which WHATWG maps
/// to windows-1252).
fn legacy_encodings(labels: &[&str]) -> Vec<&'static Encoding> {
    let mut encodings: Vec<&'static Encoding> = Vec::new();
    for label in labels {
        let ascii = ["us-ascii", "ascii", "ansi_x3.4-1968"]
            .iter()
            .any(|known| label.trim().eq_ignore_ascii_case(known));
        if let Some(encoding) = Encoding::for_label(label.as_bytes())
            && encoding.is_ascii_compatible()
            && encoding != UTF_8
            && !ascii
            && !encodings.contains(&encoding)
        {
            encodings.push(encoding);
        }
    }
    encodings
}

pub(super) fn id_list(value: Option<TextList<'_>>) -> Vec<String> {
    value
        .into_iter()
        .flat_map(|ids| ids.iter())
        .filter(|id| fits_in_angle_brackets(id))
        .map(String::from)
        .collect()
}

/// Returns `true` if `s` contains only visible ASCII characters other than `<` and `>`.
///
/// `mail-parser` preserves control characters in `Message-ID`s, and a bare CR would become a line
/// break that injects headers or SMTP/IMAP commands.
pub(crate) fn fits_in_angle_brackets(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'<' | b'>'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_encoded_words_and_addresses() {
        let raw = b"From: =?UTF-8?B?5byg5LiJ?= <zhang@example.com>\r\n\
            To: a@example.com, \"B\" <b@example.com>\r\n\
            Cc: Team: c@example.com, d@example.com;\r\n\
            Subject: =?UTF-8?B?5L2g5aW9?= world\r\n\
            Date: Sat, 17 Oct 2026 09:30:00 +0800\r\n\
            Message-ID: <abc@example.com>\r\n\
            In-Reply-To: <parent@example.com>\r\n\
            References: <root@example.com>\r\n <parent@example.com>\r\n\
            Reply-To: list@example.com\r\n\
            \r\n";
        let h = parse_headers(raw, &[]);
        assert_eq!(h.subject.as_deref(), Some("你好 world"));
        assert_eq!(
            h.from,
            vec![Address {
                name: Some("张三".into()),
                email: "zhang@example.com".into()
            }]
        );
        let emails = |v: &[Address]| v.iter().map(|a| a.email.clone()).collect::<Vec<_>>();
        assert_eq!(emails(&h.to), ["a@example.com", "b@example.com"]);
        assert_eq!(emails(&h.cc), ["c@example.com", "d@example.com"]);
        assert_eq!(emails(&h.reply_to), ["list@example.com"]);
        assert_eq!(h.date, Some(1_792_200_600));
        assert_eq!(h.message_id.as_deref(), Some("abc@example.com"));
        assert_eq!(h.in_reply_to, ["parent@example.com"]);
        assert_eq!(h.references, ["root@example.com", "parent@example.com"]);
    }

    #[test]
    fn drops_message_ids_that_could_break_a_line() {
        let h = parse_headers(
            b"Message-ID: <evil\rX-Injected: yes@x>\r\n\
              References: <ok@x> <r1\rX-R: 1@x>\r\n\r\n",
            &[],
        );
        assert_eq!(h.message_id, None);
        assert_eq!(h.references, ["ok@x"]);
    }

    #[test]
    fn decodes_legacy_charsets() {
        // "测试" in GBK, both RFC 2047 encoded and as raw 8-bit bytes.
        let mut raw = b"Subject: =?GBK?B?suLK1A==?=\r\nFrom: ".to_vec();
        raw.extend_from_slice(&[0xb2, 0xe2, 0xca, 0xd4]);
        raw.extend_from_slice(b" <t@example.com>\r\n\r\n");
        let h = parse_headers(&raw, &["gbk"]);
        assert_eq!(h.subject.as_deref(), Some("测试"));
        assert_eq!(h.from[0].name.as_deref(), Some("测试"));
        assert_eq!(h.from[0].email, "t@example.com");

        // Without a charset hint, raw 8-bit bytes become U+FFFD.
        let h = parse_headers(&raw, &[]);
        assert_eq!(h.subject.as_deref(), Some("测试"));
        assert!(h.from[0].name.as_deref().unwrap().contains('\u{FFFD}'));
    }

    #[test]
    fn reads_each_raw_field_in_the_first_charset_that_fits() {
        // "张三" in GBK; its last byte is invalid Shift_JIS. The UTF-8 field stays untouched.
        let mut raw = b"From: \"\xd5\xc5\xc8\xfd\" <z@example.com>\r\n".to_vec();
        raw.extend_from_slice("To: 李四 <l@example.com>\r\n\r\n".as_bytes());
        let h = parse_headers(&raw, &["shift_jis", "gbk"]);
        assert_eq!(h.from[0].name.as_deref(), Some("张三"));
        assert_eq!(h.to[0].name.as_deref(), Some("李四"));

        // "乗" in GBK ends with a backslash, which must not escape the closing quote.
        let h = parse_headers(b"Cc: \"\x81\x5c\" <c@example.com>\r\n\r\n", &["gbk"]);
        assert_eq!(h.cc[0].name.as_deref(), Some("乗"));
        assert_eq!(h.cc[0].email, "c@example.com");
    }

    #[test]
    fn hints_that_would_change_ascii_are_not_used() {
        let raw = b"Subject: caf\xe9s\r\nTo: a@example.com\r\n\r\n";
        // UTF-16 would misinterpret the entire even-length field, including its name and CRLF.
        let h = parse_headers(raw, &["utf-16le", "iso-8859-1"]);
        assert_eq!(h.subject.as_deref(), Some("cafés"));
        assert_eq!(h.to[0].email, "a@example.com");
        let h = parse_headers(raw, &["utf-16be", "iso-2022-jp"]);
        assert!(h.subject.unwrap().contains('\u{FFFD}'));
        assert_eq!(h.to[0].email, "a@example.com");
    }

    #[test]
    fn hints_skip_utf8_ascii_unknown_and_repeats() {
        let names = |labels: &[&str]| -> Vec<&str> {
            legacy_encodings(labels).iter().map(|e| e.name()).collect()
        };
        assert_eq!(
            names(&[
                "UTF-8",
                "unicode-1-1-utf-8",
                "gbk",
                "us-ascii",
                "ANSI_X3.4-1968"
            ]),
            ["GBK"]
        );
        assert_eq!(
            names(&["gb2312", "GBK", "x-unknown", "big5"]),
            ["GBK", "Big5"]
        );
    }

    #[test]
    fn tolerates_garbage() {
        assert_eq!(parse_headers(b"", &[]), Headers::default());
        let h = parse_headers(b"Date: yesterday\r\nFrom: nobody\r\n\r\n", &[]);
        assert_eq!(h.date, None);
    }
}
