use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{BTreeSet, HashMap, HashSet};

use catmail_html::{cid_image_ids, sanitize_html, split_address, text_and_preheader, visible};
use catmail_types::Address;
use mail_parser::{Encoding, Message, MessageParser, MessagePart, PartKind, PartRole};

use super::{DraftRecipients, transcode_fields};

/// Maximum snippet length in Unicode scalar values.
const SNIPPET_CHARS: usize = 200;

/// Schema version for parsed message output produced by [`parse_message`] and
/// [`MimeNode::content`].
///
/// Stored alongside cached bodies so entries created by older versions are recomputed from the
/// raw message when available. Bump this version whenever a change should update stored bodies
/// (especially stricter HTML sanitization). `fingerprint_follows_content_version` fails on any
/// output change so bumping is always deliberate.
///
/// [`MimeNode::content`]: super::MimeNode::content
pub const CONTENT_VERSION: u32 = 7;

/// Extracted message content for display.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Content {
    /// Plain text; converted from HTML if the message has no text part.
    pub text: Option<String>,
    /// Sanitized HTML, if the message has an HTML part.
    pub html: Option<String>,
    /// Single-line opening summary for message lists.
    pub snippet: Option<String>,
    /// Attachments and inline parts, in MIME order.
    pub parts: Vec<Part>,
}

/// Attachment or inline media part.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Part {
    /// IMAP body section, e.g. `2` or `1.2`.
    pub section: String,
    /// `Content-Transfer-Encoding`, lower-case.
    pub transfer_encoding: Option<String>,
    /// Raw filename from the sender, for display only.
    ///
    /// May contain path separators, control characters, or reserved names; sanitize with
    /// `catmail_core::safe_filename` before using on disk.
    pub filename: Option<String>,
    /// Lower-case `type/subtype`.
    pub mime_type: String,
    /// Without angle brackets.
    pub content_id: Option<String>,
    /// `true` if embedded in the HTML body rather than offered as a downloadable file ([`is_inline`]).
    pub inline: bool,
    /// Decoded size; estimated from the encoded size when `data` is `None`.
    pub size: Option<u32>,
    /// Decoded content; `None` if it wasn't fetched.
    pub data: Option<Vec<u8>>,
}

/// Extracts [`Content`] from a raw message; returns an empty [`Content`] if parsing fails.
pub fn parse_message(raw: &[u8]) -> Content {
    match MessageParser::new().parse(raw) {
        Some(message) => extract(&message, &sections(&message), &[], &HashMap::new()),
        None => Content::default(),
    }
}

/// Editable fields and display content of a draft message stored on the server.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedDraft {
    pub from: Vec<Address>,
    pub to: DraftRecipients,
    pub cc: DraftRecipients,
    pub bcc: DraftRecipients,
    pub subject: String,
    pub in_reply_to: Vec<String>,
    pub references: Vec<String>,
    pub content: Content,
}

/// Returns the editable fields of a server-side draft, or `None` for what isn't a message.
/// No recipient is dropped: one that isn't written out yet is kept as text
/// ([`DraftRecipients::unfinished`]).
pub fn parse_draft(raw: &[u8]) -> Option<ParsedDraft> {
    let message = MessageParser::new().parse(raw)?;
    let content = extract(&message, &sections(&message), &[], &HashMap::new());
    let [to, cc, bcc] = parse_draft_recipients(raw)?;
    Some(ParsedDraft {
        // Only read to choose who it is sent as: one that isn't written out is no one.
        from: super::addresses(message.from()),
        to,
        cc,
        bcc,
        subject: message.subject().unwrap_or_default().to_owned(),
        in_reply_to: super::id_list(message.in_reply_to()),
        references: super::id_list(message.references()),
        content,
    })
}

/// Returns the `To`, `Cc` and `Bcc` of a server-side draft as [`parse_draft`] reads
/// them, from its header alone.
pub fn parse_draft_recipients(raw: &[u8]) -> Option<[DraftRecipients; 3]> {
    let message = MessageParser::new().parse_headers(raw)?;
    Some([
        super::draft_addresses(message.all_to()),
        super::draft_addresses(message.all_cc()),
        super::draft_addresses(message.all_bcc()),
    ])
}

/// Decodes `base64` or `quoted-printable` transfer encodings, returning other encodings verbatim.
///
/// Matches `mail-parser` whole-message behavior by decoding malformed input leniently per RFC 2045:
/// bytes outside the base64 alphabet are skipped, and invalid quoted-printable escapes remain literal.
pub fn decode_transfer(encoding: Option<&str>, data: &[u8]) -> Vec<u8> {
    let encoding = match encoding.map(str::trim) {
        Some(e) if e.eq_ignore_ascii_case("base64") => Encoding::Base64,
        Some(e) if e.eq_ignore_ascii_case("quoted-printable") => Encoding::QuotedPrintable,
        _ => return data.to_vec(),
    };
    encoding.decode(data).into_owned()
}

/// Extracts display content from a parsed `message` using its IMAP `sections` map ([`sections`]).
///
/// Decodes each part's transfer encoding while leaving text bytes in their original charset. Parts
/// whose IDs appear in `also_listed` are included in `parts` even if they belong to the body. Uses
/// raw MIME headers from `headers` by section (from `BODY[<section>.MIME]`) when available,
/// falling back to the headers inside `message`.
pub(super) fn extract(
    message: &Message<'_>,
    sections: &HashMap<u32, String>,
    also_listed: &[u32],
    headers: &HashMap<String, Vec<u8>>,
) -> Content {
    let root = message.root();
    let has_html = root
        .html_body()
        .any(|part| matches!(part.kind(), PartKind::Html));
    let html = has_html
        .then(|| joined(root.html_bodies(), "<br>"))
        .flatten()
        .map(|html| sanitize_html(&html));
    let (text, preheader) = text(message, html.as_deref());
    let snippet = snippet(text.as_deref().unwrap_or_default(), preheader.as_deref());
    let text_charsets = text_charsets(message);
    // Part IDs follow MIME order; use a set instead of `contains` because messages can have thousands of parts.
    let listed: BTreeSet<u32> = root
        .parts()
        .filter(is_listed)
        .map(|part| part.id())
        .chain(also_listed.iter().copied())
        .collect();
    let mut parts: Vec<Part> = listed
        .into_iter()
        .filter_map(|id| {
            let part = message.part(id)?;
            let section = sections.get(&id)?;
            let header = headers
                .get(section)
                .map_or_else(|| part.raw_headers(), Vec::as_slice);
            let data = part.decoded().into_owned();
            let content_id = part.content_id().map(str::trim).filter(|id| !id.is_empty());
            let mime_type = part
                .content_type()
                .map(|ct| match ct.subtype() {
                    Some(sub) => format!("{}/{sub}", ct.ctype()),
                    None => ct.ctype().to_owned(),
                })
                .unwrap_or_else(|| "text/plain".into())
                .to_ascii_lowercase();
            Some(Part {
                section: section.clone(),
                transfer_encoding: part
                    .content_transfer_encoding()
                    .map(|e| e.trim().to_ascii_lowercase()),
                filename: filename(&part, header, &text_charsets),
                // Updated below once HTML CIDs are known.
                inline: false,
                mime_type,
                content_id: content_id.map(String::from),
                size: Some(data.len() as u32),
                data: Some(data),
            })
        })
        .collect();
    // Most messages have no candidate inline parts, so skip reparsing HTML for CIDs.
    if let Some(html) = &html
        && parts
            .iter()
            .any(|p| p.content_id.is_some() && may_be_image(&p.mime_type))
    {
        let images = cid_image_ids(html);
        for part in &mut parts {
            part.inline = is_inline(part.content_id.as_deref(), &part.mime_type, &images);
        }
    }

    Content {
        snippet,
        text,
        html,
        parts,
    }
}

/// Returns whether `part` belongs in [`Content::parts`].
///
/// Includes explicit attachments and media parts (`MediaBody`) shown within the body.
/// `mail-parser` excludes media embedded in `multipart/mixed` bodies per RFC 8621, so listing
/// them here lets [`is_inline`] mark them inline when referenced by HTML or expose them as files
/// otherwise.
fn is_listed(part: &MessagePart<'_>) -> bool {
    part.is_attachment() || part.role() == PartRole::MediaBody
}

/// Extracts the part's filename, recovering raw 8-bit names using charset hints.
///
/// `mail-parser` replaces non-UTF-8 raw bytes with U+FFFD, so when that occurs we reparse
/// `header` using the part's charset or the message's `text_charsets` (see [`transcode_fields`]).
fn filename(part: &MessagePart<'_>, header: &[u8], text_charsets: &[&str]) -> Option<String> {
    fn name_of<'a>(part: &'a MessagePart<'_>) -> Option<&'a str> {
        part.attachment_name()
            .map(str::trim)
            .filter(|n| !n.is_empty())
    }
    let name = name_of(part)?;
    if name.contains(char::REPLACEMENT_CHARACTER) {
        let own = part.content_type().and_then(|ct| ct.attribute("charset"));
        let hints: Vec<&str> = own
            .into_iter()
            .chain(text_charsets.iter().copied())
            .collect();
        if let Cow::Owned(fields) = transcode_fields(header, &hints)
            && let Some(message) = MessageParser::new().parse_headers(&fields)
            && let Some(found) = name_of(&message.root_part())
        {
            return Some(found.to_owned());
        }
    }
    Some(name.to_owned())
}

/// Collects `text/*` part charsets in MIME order, matching [`MimeNode::text_charsets`].
///
/// [`MimeNode::text_charsets`]: super::MimeNode::text_charsets
fn text_charsets<'a>(message: &'a Message<'_>) -> Vec<&'a str> {
    message
        .root()
        .parts()
        .filter_map(|part| {
            let content_type = part.content_type()?;
            content_type
                .ctype()
                .eq_ignore_ascii_case("text")
                .then(|| content_type.attribute("charset"))?
        })
        .collect()
}

/// Extracts the message's plain text and, when converted from HTML, its HTML preheader.
///
/// HTML parts are converted after sanitization ([`catmail_html::text`]) so `<title>` and hidden
/// elements do not leak into the reader text. Plain-text parts are kept verbatim unless they
/// consist mainly of markup hidden from the rendered HTML ([`is_markup`]), in which case we fall
/// back to text derived from sanitized `html` (losing only plain-text layout).
fn text(message: &Message<'_>, html: Option<&str>) -> (Option<String>, Option<String>) {
    let of_html = |html: &str| {
        let (text, preheader) = text_and_preheader(html);
        (Some(text).filter(|text| !text.trim().is_empty()), preheader)
    };
    let root = message.root();
    // Common case: HTML parts make up the entire body and are already sanitized.
    if root
        .text_body()
        .map(|part| part.id())
        .eq(root.html_body().map(|part| part.id()))
        && root
            .text_body()
            .all(|part| matches!(part.kind(), PartKind::Html))
    {
        return html.map_or((None, None), of_html);
    }
    let text = joined(
        root.text_body().filter_map(|part| match part.kind() {
            PartKind::Text => part.text(),
            PartKind::Html => Some(Cow::Owned(catmail_html::text(&sanitize_html(
                &part.text()?,
            )))),
            _ => None,
        }),
        "\n",
    );
    let (text, html) = match (text, html) {
        (Some(text), Some(html)) => (text, html),
        (text, _) => return (text, None),
    };
    // Convert HTML lazily only if the plain-text part starts with enough markup to check.
    let shown = OnceCell::new();
    if is_markup(&text, || {
        let (shown, _) = shown.get_or_init(|| of_html(html));
        shown.as_deref().unwrap_or_default()
    })
        // If HTML contains only images and no text, keep the plain-text part even if it has markup.
        && let Some((Some(shown), preheader)) = shown.into_inner()
    {
        return (Some(shown), preheader);
    }
    (Some(text), None)
}

/// Number of leading non-whitespace characters in a text part inspected by [`is_markup`].
const MARKUP_LEAD: usize = 1000;

/// Returns whether a plain-text part is actually raw HTML or CSS markup rather than prose.
///
/// Checks if at least half of the first [`MARKUP_LEAD`] non-whitespace characters belong to tags,
/// CSS comments, or brace blocks absent from the rendered HTML text (`shown`). Inspects only the
/// start of the text (which message lists and readers show first). Messages that genuinely discuss
/// code or markup also display those tokens in `shown`, so they are not flagged.
fn is_markup<'s>(text: &str, shown: impl FnOnce() -> &'s str) -> bool {
    let mut lead = Vec::new();
    let mut total = 0;
    for word in text.split_whitespace() {
        if total >= MARKUP_LEAD {
            break;
        }
        total += word.chars().count();
        lead.push((word.as_ptr().addr() - text.as_ptr().addr(), word));
    }
    let limit = lead.last().map_or(0, |&(at, word)| at + word.len());
    let mut spans = markup_spans(text, limit).into_iter().peekable();
    let marked: Vec<&str> = lead
        .into_iter()
        .filter(|&(at, _)| {
            while spans.next_if(|&(_, end)| end <= at).is_some() {}
            spans.peek().is_some_and(|&(start, _)| start <= at)
        })
        .map(|(_, word)| word)
        .collect();
    let in_markup: usize = marked.iter().map(|word| word.chars().count()).sum();
    // Too little markup to exceed the threshold; fast-path out before converting HTML.
    if marked.is_empty() || in_markup * 2 < total {
        return false;
    }
    let shown: HashSet<&str> = shown().split_whitespace().collect();
    let hidden: usize = marked
        .iter()
        .filter(|word| !shown.contains(**word))
        .map(|word| word.chars().count())
        .sum();
    hidden * 2 >= total
}

/// Returns sorted byte ranges in `text` (starting before `limit`) that look like markup: HTML tags
/// (`<p>`, `</td>`, `<!doctype …>`, excluding `<https://…>`), `/* … */` comments, and braced
/// blocks. Runs in linear time on untrusted input.
fn markup_spans(text: &str, limit: usize) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let (mut i, mut depth, mut block) = (0, 0, 0);
    // Stop scanning for `*/` once an unclosed `/*` reaches the end.
    let mut comments_end = true;
    while i < bytes.len() && (i < limit || depth > 0) {
        if depth == 0 {
            let rest = &bytes[i..];
            // Both branches start at an ASCII byte, which is guaranteed to be a char boundary.
            let end = if comments_end && rest.starts_with(b"/*") {
                let end = text[i + 2..].find("*/").map(|end| i + 2 + end + 2);
                comments_end = end.is_some();
                end
            } else if is_tag_start(rest) {
                // Stop at the next `<` so each byte is scanned at most once.
                rest[1..]
                    .iter()
                    .position(|&b| matches!(b, b'<' | b'>'))
                    .filter(|&end| rest[1 + end] == b'>')
                    .map(|end| i + 1 + end + 1)
            } else {
                None
            };
            if let Some(end) = end {
                spans.push((i, end));
                i = end;
                continue;
            }
        }
        match bytes[i] {
            b'{' => {
                if depth == 0 {
                    block = i;
                }
                depth += 1;
            }
            b'}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    spans.push((block, i + 1));
                }
            }
            _ => {}
        }
        i += 1;
    }
    spans
}

/// Returns whether `rest` begins with an HTML tag opener (`<!`, `<name`, or `</name` followed
/// by whitespace, `/`, or `>`).
fn is_tag_start(rest: &[u8]) -> bool {
    let Some(rest) = rest.strip_prefix(b"<") else {
        return false;
    };
    if rest.starts_with(b"!") {
        return true;
    }
    let name = rest.strip_prefix(b"/").unwrap_or(rest);
    let len = name
        .iter()
        .take_while(|b| b.is_ascii_alphanumeric() || **b == b'-')
        .count();
    name.first().is_some_and(u8::is_ascii_alphabetic)
        && name
            .get(len)
            .is_some_and(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'>'))
}

fn joined<S: AsRef<str>>(pieces: impl Iterator<Item = S>, separator: &str) -> Option<String> {
    let pieces: Vec<S> = pieces.filter(|p| !p.as_ref().trim().is_empty()).collect();
    let pieces: Vec<&str> = pieces.iter().map(AsRef::as_ref).collect();
    (!pieces.is_empty()).then(|| pieces.join(separator))
}

/// Re-sanitizes HTML stored under an older [`CONTENT_VERSION`] when the raw message is unavailable
/// (sanitization is idempotent) and returns its referenced `cid:` image IDs ([`is_inline`]).
pub fn sanitized_html(html: &str) -> (String, HashSet<String>) {
    let html = sanitize_html(html);
    let images = cid_image_ids(&html);
    (html, images)
}

/// Returns whether a part should be rendered inline inside the HTML body rather than listed as a
/// file attachment.
///
/// Returns `true` only when an `<img>` in the HTML references the part's Content-ID (`images`,
/// from [`catmail_html::cid_image_ids`]) and the part has an image-compatible MIME type. Every
/// other part remains a downloadable attachment—even if referenced by a `cid:` link or plain
/// text—so no file becomes unreachable.
pub fn is_inline(content_id: Option<&str>, mime_type: &str, images: &HashSet<String>) -> bool {
    content_id.is_some_and(|id| images.contains(id)) && may_be_image(mime_type)
}

/// Returns whether `mime_type` can be displayed as an image, including `application/octet-stream`
/// (which some senders use for images; readers sniff the actual image format via
/// `catmail_html::sniff_image`).
fn may_be_image(mime_type: &str) -> bool {
    mime_type.starts_with("image/") || mime_type == "application/octet-stream"
}

/// Assigns IMAP section numbers (RFC 3501 §6.4.5) to all parts of `message`.
///
/// Children of a multipart container are numbered `1..=n` beneath the container's section;
/// single-part messages use section `1`. Embedded `message/rfc822` parts count as a single leaf.
pub(super) fn sections(message: &Message<'_>) -> HashMap<u32, String> {
    // Embedded message parts have no numbered children in our map.
    fn number(part: MessagePart<'_>, section: String, out: &mut HashMap<u32, String>) {
        for (i, child) in part.children().enumerate() {
            number(child, format!("{section}.{}", i + 1), out);
        }
        out.insert(part.id(), section);
    }
    let mut out = HashMap::new();
    let root = message.root_part();
    if root.is_multipart() {
        for (i, child) in root.children().enumerate() {
            number(child, (i + 1).to_string(), &mut out);
        }
    } else {
        out.insert(root.id(), "1".into());
    }
    out
}

/// Builds a single-line snippet for message lists from `text` and an optional HTML `preheader`.
///
/// Prepends `preheader` when present and not already duplicated at the start of `text`, matching
/// other mail clients. Strips quoted lines (`> …`), angle-bracketed link URLs (`<https://…>`),
/// and zero-width invisible characters ([`visible`]), collapses whitespace, and truncates on a
/// character boundary (preferring word boundaries when the next word does not fit).
fn snippet(text: &str, preheader: Option<&str>) -> Option<String> {
    let lead = preheader
        .map(|p| snippet_words(p).collect::<Vec<_>>())
        .filter(|lead| {
            !snippet_words(text)
                .take(lead.len())
                .eq(lead.iter().cloned())
        })
        .unwrap_or_default();
    let mut out = String::new();
    let mut chars = 0;
    for word in lead.into_iter().chain(snippet_words(text)) {
        if chars > 0 {
            // Add a space only if at least one character of the next word fits.
            if chars + 1 >= SNIPPET_CHARS {
                break;
            }
            out.push(' ');
            chars += 1;
        }
        for c in word.chars() {
            if chars >= SNIPPET_CHARS {
                return Some(out);
            }
            out.push(c);
            chars += 1;
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Normalizes a server-generated `PREVIEW` string (RFC 8970) using the same rules as local
/// snippets.
///
/// Strips zero-width characters left after preheaders, plain-text link URLs, and quoted-only
/// fallback previews (such as `>text` returned by Dovecot).
pub fn preview_snippet(preview: &str) -> Option<String> {
    snippet(preview, None)
}

/// Yields displayable words from `text` line by line for [`snippet`].
fn snippet_words(text: &str) -> impl Iterator<Item = String> {
    text.lines()
        .filter(|line| !line.trim_start().starts_with('>'))
        .flat_map(|line| {
            let line = visible(&without_addresses(line));
            line.split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
}

/// Strips angle-bracketed URLs that follow link text (`text <https://…>`), as produced by HTML
/// conversion and many plain-text senders.
fn without_addresses(line: &str) -> Cow<'_, str> {
    if !line.contains('<') {
        return Cow::Borrowed(line);
    }
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find('<') {
        let inside = &rest[at + 1..];
        // Stop at the next `<` so each byte is scanned at most once (addresses cannot contain `<`).
        match inside.find(|c: char| c == '>' || c == '<' || c.is_whitespace()) {
            Some(end)
                if inside[end..].starts_with('>') && split_address(&inside[..end]).is_some() =>
            {
                out.push_str(rest[..at].trim_end());
                rest = &inside[end + 1..];
            }
            _ => {
                out.push_str(&rest[..=at]);
                rest = inside;
            }
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_of_angle_brackets_is_read_once() {
        // Quadratic behavior would execute ~10^12 steps and hang the test.
        let line = format!("{}>", "<".repeat(1 << 20));
        assert_eq!(without_addresses(&line), line);
        assert_eq!(
            without_addresses("see <<https://example.com/a> now"),
            "see < now"
        );
    }

    const MIXED: &[u8] = b"From: a@example.com\r\n\
        Subject: =?UTF-8?B?5oql5ZGK?=\r\n\
        MIME-Version: 1.0\r\n\
        Content-Type: multipart/mixed; boundary=\"outer\"\r\n\
        \r\n\
        --outer\r\n\
        Content-Type: multipart/alternative; boundary=\"alt\"\r\n\
        \r\n\
        --alt\r\n\
        Content-Type: text/plain; charset=gbk\r\n\
        Content-Transfer-Encoding: base64\r\n\
        \r\n\
        x+uy6crV\r\n\
        --alt\r\n\
        Content-Type: text/html; charset=utf-8\r\n\
        \r\n\
        <p onclick=\"evil()\">\xe8\xaf\xb7\xe6\x9f\xa5\xe6\x94\xb6<script>alert(1)</script></p>\r\n\
        --alt--\r\n\
        \r\n\
        --outer\r\n\
        Content-Type: application/pdf; name=\"=?UTF-8?B?5oql5ZGKLnBkZg==?=\"\r\n\
        Content-Disposition: attachment\r\n\
        Content-Transfer-Encoding: base64\r\n\
        \r\n\
        JVBERi0xLjQK\r\n\
        --outer\r\n\
        Content-Type: text/plain; charset=gbk; name=notes.txt\r\n\
        Content-Disposition: attachment; filename*=utf-8''%E7%AC%94%E8%AE%B0.txt\r\n\
        \r\n\
        \xb1\xca\xbc\xc7\r\n\
        --outer--\r\n";

    #[test]
    fn a_draft_keeps_the_recipients_of_a_repeated_field() {
        let draft = parse_draft(
            b"From: a@example.com\r\nTo: one@example.com\r\nTo: two@example.com\r\n\
              Cc: three@example.com\r\nCc: four@example.com\r\n\r\nHi\r\n",
        )
        .expect("a draft");
        let emails = |list: &[Address]| list.iter().map(|a| a.email.clone()).collect::<Vec<_>>();
        assert_eq!(
            emails(&draft.to.addresses),
            ["one@example.com", "two@example.com"]
        );
        assert_eq!(
            emails(&draft.cc.addresses),
            ["three@example.com", "four@example.com"]
        );
    }

    #[test]
    fn a_recipient_that_isnt_written_out_yet_is_kept_as_text() {
        let draft = parse_draft(
            b"To: one@example.com, bob <\r\nTo: Carol Jones\r\nCc: =?utf-8?B?5byg5LiJ?=\r\n\
              Bcc: <>\r\n\r\nHi\r\n",
        )
        .expect("a draft");
        assert_eq!(draft.to.addresses.len(), 1);
        assert_eq!(draft.to.addresses[0].email, "one@example.com");
        assert_eq!(draft.to.unfinished, ["bob", "Carol Jones"]);
        assert_eq!(draft.cc.unfinished, ["张三"]);
        // Nothing was written there.
        assert_eq!(draft.bcc, DraftRecipients::default());
    }

    #[test]
    fn extracts_text_html_and_attachments() {
        let content = parse_message(MIXED);
        // "请查收" encoded in GBK and base64.
        assert_eq!(content.text.as_deref(), Some("请查收"));
        assert_eq!(content.snippet.as_deref(), Some("请查收"));
        let html = content.html.unwrap();
        assert!(html.contains("请查收"), "{html}");
        assert!(
            !html.contains("script") && !html.contains("onclick"),
            "{html}"
        );

        let parts: Vec<_> = content
            .parts
            .iter()
            .map(|p| {
                (
                    p.section.as_str(),
                    p.filename.as_deref(),
                    p.mime_type.as_str(),
                    p.inline,
                    p.data.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            parts,
            [
                (
                    "2",
                    Some("报告.pdf"),
                    "application/pdf",
                    false,
                    Some(&b"%PDF-1.4\n"[..])
                ),
                // Raw part bytes remain in GBK rather than being transcoded.
                (
                    "3",
                    Some("笔记.txt"),
                    "text/plain",
                    false,
                    Some(&b"\xb1\xca\xbc\xc7"[..])
                ),
            ]
        );
        assert_eq!(
            content.parts[0].transfer_encoding.as_deref(),
            Some("base64")
        );
        assert_eq!(content.parts[0].size, Some(9));
    }

    /// Builds a message whose text uses `charset` and whose attachments have raw GBK filenames
    /// in both `Content-Type` and `Content-Disposition`.
    fn raw_gbk_names(charset: &str) -> Vec<u8> {
        let mut raw = format!(
            "Content-Type: multipart/mixed; boundary=m\r\n\r\n\
            --m\r\n\
            Content-Type: text/plain; charset={charset}\r\n\r\n\
            hi\r\n\
            --m\r\n"
        )
        .into_bytes();
        // "报告" and "淺记" in GBK; the second byte of "淺" is a backslash.
        raw.extend_from_slice(
            b"Content-Type: application/pdf; name=\"\xb1\xa8\xb8\xe6.pdf\"\r\n\
            Content-Transfer-Encoding: base64\r\n\r\n\
            JVBERi0xLjQK\r\n\
            --m\r\n\
            Content-Type: text/plain; charset=us-ascii\r\n\
            Content-Disposition: attachment; filename=\"\x9c\\\xbc\xc7.txt\"\r\n\r\n\
            note\r\n\
            --m--\r\n",
        );
        raw
    }

    fn filenames(content: &Content) -> Vec<Option<&str>> {
        content
            .parts
            .iter()
            .map(|p| p.filename.as_deref())
            .collect()
    }

    #[test]
    fn names_in_raw_bytes_are_read_in_the_charset_of_the_text() {
        let content = parse_message(&raw_gbk_names("gb2312"));
        assert_eq!(filenames(&content), [Some("报告.pdf"), Some("淺记.txt")]);

        // Without a matching charset hint, invalid UTF-8 bytes remain U+FFFD.
        let content = parse_message(&raw_gbk_names("utf-8"));
        let names = filenames(&content);
        assert_eq!(names.len(), 2);
        assert!(
            names
                .iter()
                .all(|n| n.unwrap().contains(char::REPLACEMENT_CHARACTER)),
            "{names:?}"
        );
    }

    #[test]
    fn a_part_names_itself_in_its_own_charset_first() {
        let raw = b"Content-Type: multipart/mixed; boundary=m\r\n\r\n\
            --m\r\n\
            Content-Type: text/plain; charset=iso-8859-1\r\n\r\n\
            hi\r\n\
            --m\r\n\
            Content-Type: text/plain; charset=gbk; name=\"\xb1\xa8\xb8\xe6.txt\"\r\n\
            Content-Disposition: attachment\r\n\r\n\
            report\r\n\
            --m--\r\n";
        assert_eq!(filenames(&parse_message(raw)), [Some("报告.txt")]);
    }

    #[test]
    fn a_part_in_ascii_defers_to_the_text() {
        // ANSI_X3.4-1968 is ASCII, though WHATWG labels it as windows-1252, which would misread the GBK bytes.
        let raw = b"Content-Type: multipart/mixed; boundary=m\r\n\r\n\
            --m\r\n\
            Content-Type: text/plain; charset=gbk\r\n\r\n\
            hi\r\n\
            --m\r\n\
            Content-Type: text/plain; charset=ansi_x3.4-1968\r\n\
            Content-Disposition: attachment; filename=\"\xb1\xa8\xb8\xe6.txt\"\r\n\r\n\
            report\r\n\
            --m--\r\n";
        assert_eq!(filenames(&parse_message(raw)), [Some("报告.txt")]);
    }

    #[test]
    fn a_name_valid_in_utf8_is_left_alone() {
        // Preserve an intentional U+FFFD from the sender alongside bytes valid in UTF-8.
        let raw = "Content-Type: multipart/mixed; boundary=m\r\n\r\n\
            --m\r\n\
            Content-Type: text/plain; charset=iso-8859-1\r\n\r\n\
            hi\r\n\
            --m\r\n\
            Content-Type: application/pdf; name=\"\u{FFFD}é.pdf\"\r\n\
            Content-Transfer-Encoding: base64\r\n\r\n\
            JVBERi0xLjQK\r\n\
            --m--\r\n";
        assert_eq!(
            filenames(&parse_message(raw.as_bytes())),
            [Some("\u{FFFD}é.pdf")]
        );
    }

    #[test]
    fn related_images_are_inline_with_content_ids() {
        let raw = b"Content-Type: multipart/related; boundary=r\r\n\r\n\
            --r\r\n\
            Content-Type: text/html\r\n\r\n\
            <img src=\"cid:logo@x\"> hi\r\n\
            --r\r\n\
            Content-Type: image/png\r\n\
            Content-ID: <logo@x>\r\n\
            Content-Transfer-Encoding: base64\r\n\r\n\
            iVBORw0KGgo=\r\n\
            --r--\r\n";
        let content = parse_message(raw);
        assert!(content.html.unwrap().contains("src=\"cid:logo@x\""));
        assert_eq!(content.text.as_deref().map(str::trim), Some("hi"));
        let png = &content.parts[0];
        assert_eq!(
            (png.section.as_str(), png.content_id.as_deref(), png.inline),
            ("2", Some("logo@x"), true)
        );
        assert_eq!(png.data.as_deref(), Some(&b"\x89PNG\r\n\x1a\n"[..]));
    }

    /// Media placed between body parts in `multipart/mixed` is still listed and marked inline
    /// when referenced by HTML, even though RFC 8621 excludes it from attachments.
    #[test]
    fn media_shown_in_both_bodies_are_listed() {
        let raw = b"Content-Type: multipart/mixed; boundary=m\r\n\r\n\
            --m\r\n\
            Content-Type: text/html\r\n\r\n\
            <p>Look: <img src=\"cid:pic@x\"></p>\r\n\
            --m\r\n\
            Content-Type: image/png\r\n\
            Content-ID: <pic@x>\r\n\
            Content-Disposition: inline\r\n\
            Content-Transfer-Encoding: base64\r\n\r\n\
            iVBORw0KGgo=\r\n\
            --m\r\n\
            Content-Type: text/html\r\n\r\n\
            <p>Bye</p>\r\n\
            --m--\r\n";
        let content = parse_message(raw);
        let parts: Vec<_> = content
            .parts
            .iter()
            .map(|p| (p.section.as_str(), p.mime_type.as_str(), p.inline))
            .collect();
        assert_eq!(parts, [("2", "image/png", true)]);
        assert_eq!(
            content.parts[0].data.as_deref(),
            Some(&b"\x89PNG\r\n\x1a\n"[..])
        );

        // Without HTML, an inline image is exposed as a file attachment.
        let raw = b"Content-Type: multipart/mixed; boundary=m\r\n\r\n\
            --m\r\n\
            Content-Type: text/plain\r\n\r\n\
            Before.\r\n\
            --m\r\n\
            Content-Type: image/jpeg; name=photo.jpg\r\n\
            Content-Disposition: inline; filename=photo.jpg\r\n\r\n\
            JPEG\r\n\
            --m\r\n\
            Content-Type: text/plain\r\n\r\n\
            After.\r\n\
            --m--\r\n";
        let content = parse_message(raw);
        assert_eq!(content.text.as_deref(), Some("Before.\nAfter."));
        let parts: Vec<_> = content
            .parts
            .iter()
            .map(|p| (p.section.as_str(), p.filename.as_deref(), p.inline))
            .collect();
        assert_eq!(parts, [("2", Some("photo.jpg"), false)]);
    }

    #[test]
    fn single_part_and_attached_messages() {
        let plain = parse_message(b"Subject: hi\r\n\r\nJust text.\r\n> quoted\r\nmore\r\n");
        assert_eq!(plain.html, None);
        assert!(plain.parts.is_empty());
        assert_eq!(plain.snippet.as_deref(), Some("Just text. more"));

        let raw = b"Content-Type: multipart/mixed; boundary=m\r\n\r\n\
            --m\r\n\
            Content-Type: text/plain\r\n\r\n\
            See below.\r\n\
            --m\r\n\
            Content-Type: message/rfc822\r\n\r\n\
            Subject: inner\r\n\
            Content-Type: multipart/mixed; boundary=n\r\n\r\n\
            --n\r\n\
            Content-Type: text/plain\r\n\r\n\
            inner text\r\n\
            --n--\r\n\
            --m\r\n\
            Content-Type: application/zip; name=a.zip\r\n\r\n\
            ZIP\r\n\
            --m--\r\n";
        let content = parse_message(raw);
        assert_eq!(content.text.as_deref().map(str::trim), Some("See below."));
        let sections: Vec<_> = content
            .parts
            .iter()
            .map(|p| (p.section.as_str(), p.mime_type.as_str()))
            .collect();
        assert_eq!(
            sections,
            [("2", "message/rfc822"), ("3", "application/zip")]
        );
        let inner = content.parts[0].data.as_deref().unwrap();
        assert!(inner.starts_with(b"Subject: inner\r\n"));
        assert!(inner.ends_with(b"--n--"));
    }

    /// Text part containing the HTML stylesheet before the prose (observed in Shopify order confirmations).
    const STYLE_AS_TEXT: &[u8] = b"Subject: Order confirmed\r\n\
        Content-Type: multipart/alternative; boundary=a\r\n\r\n\
        --a\r\n\
        Content-Type: text/plain; charset=utf-8\r\n\r\n\
        96\r\n\r\n\
        /* What it does: Remove spaces around the email design\r\n\
        added by some email clients. */\r\n\
        html, body { Margin: 0 auto !important; padding: 0 !important; height: 100% !important; }\r\n\
        table, td { mso-table-lspace: 0pt !important; mso-table-rspace: 0pt !important; }\r\n\
        @media screen and (max-width: 600px) { .email-container { width: 100% !important; } }\r\n\
        \r\n\
        Thank you for your purchase. Order #1234 is confirmed.\r\n\
        --a\r\n\
        Content-Type: text/html; charset=utf-8\r\n\r\n\
        <html><head><title>Order</title><style>td{padding:0}</style></head><body>\
        <p>Thank you for your purchase.</p><p>Order #1234 is confirmed.</p></body></html>\r\n\
        --a--\r\n";

    #[test]
    fn a_text_part_of_markup_gives_way_to_the_html() {
        let content = parse_message(STYLE_AS_TEXT);
        let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let expected = "Thank you for your purchase. Order #1234 is confirmed.";
        assert_eq!(
            content.text.as_deref().map(words).as_deref(),
            Some(expected)
        );
        assert_eq!(content.snippet.as_deref(), Some(expected));

        // Plain-text part containing raw HTML source.
        let raw = alternative(
            "<!doctype html>\r\n<html>\r\n<head>\r\n<meta charset=\"utf-8\">\r\n\
            <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\r\n</head>\r\n\
            <body>\r\n<table cellpadding=\"0\" cellspacing=\"0\" width=\"100%\" role=\"presentation\">\r\n\
            <tr><td>Happy birthday!</td></tr>\r\n</table>\r\n</body>\r\n</html>",
            "<table cellpadding=\"0\"><tr><td>Happy birthday!</td></tr></table>",
        );
        let content = parse_message(&raw);
        assert_eq!(
            content.text.as_deref().map(str::trim),
            Some("Happy birthday!")
        );

        // Keep the text part when the HTML contains only an image and no text.
        let text = "/* What it does: Remove spaces around the email design. */\r\n\
            html, body { Margin: 0 auto !important; padding: 0 !important; }\r\n\
            table, td { mso-table-lspace: 0pt !important; mso-table-rspace: 0pt !important; }\r\n\
            Order #1234 is confirmed.";
        let raw = alternative(text, "<img src=\"https://example.com/order.png\">");
        assert_eq!(parse_message(&raw).text.as_deref(), Some(text));
    }

    fn alternative(text: &str, html: &str) -> Vec<u8> {
        format!(
            "Content-Type: multipart/alternative; boundary=a\r\n\r\n\
            --a\r\nContent-Type: text/plain\r\n\r\n{text}\r\n\
            --a\r\nContent-Type: text/html\r\n\r\n{html}\r\n\
            --a--\r\n"
        )
        .into_bytes()
    }

    #[test]
    fn a_text_part_about_markup_is_kept() {
        // Plain-text part discussing CSS rules that also appear in the HTML, plus angle-bracketed links.
        let text = "Try these rules:\r\n\r\n\
            .button { color: red !important; background: white; }\r\n\
            .link { text-decoration: none !important; }\r\n\r\n\
            From <https://example.com/css>, <a@example.com>.";
        let html = "<p>Try these rules:</p><pre>.button { color: red !important; background: white; }\n\
            .link { text-decoration: none !important; }</pre>\
            <p>From https://example.com/css, a@example.com.</p>";
        let content = parse_message(&alternative(text, html));
        assert_eq!(content.text.as_deref(), Some(text));

        // Keep the text part when unshown markup is below the threshold.
        let raw = alternative(
            "Your code is 4721. It expires in ten minutes; if you didn't ask for it,\r\n\
            you can ignore this message. <b>Don't share it.</b>",
            "<p>Your code is <b>4721</b>.</p>",
        );
        let text = parse_message(&raw).text.unwrap();
        assert!(text.starts_with("Your code is 4721. It expires"), "{text}");
    }

    #[test]
    fn html_text_leaves_out_style_sheets_and_the_title() {
        // `mail-parser`'s built-in HTML-to-text converter only skips `<style>` tags without attributes.
        let raw = b"Content-Type: text/html; charset=utf-8\r\n\r\n\
            <html><head><title>Newsletter</title></head><body>\
            <style type=\"text/css\">div.preheader { display: none !important; }</style>\
            <p>Your parcel has arrived.</p></body></html>\r\n";
        let content = parse_message(raw);
        assert_eq!(
            content.text.as_deref().map(str::trim),
            Some("Your parcel has arrived.")
        );
        assert_eq!(content.snippet.as_deref(), Some("Your parcel has arrived."));

        // When a plain-text part sits alongside HTML, convert each part independently.
        let raw = b"Content-Type: multipart/mixed; boundary=m\r\n\r\n\
            --m\r\n\
            Content-Type: text/plain\r\n\r\n\
            Hello\r\n\
            --m\r\n\
            Content-Type: text/html\r\n\r\n\
            <style media=\"screen\">p { margin: 0 }</style><p>World</p>\r\n\
            --m--\r\n";
        let text = parse_message(raw).text.unwrap();
        assert_eq!(
            text.split_whitespace().collect::<Vec<_>>(),
            ["Hello", "World"]
        );
    }

    /// Marketing email with a hidden preheader followed by zero-width spacer characters.
    const PREHEADER: &[u8] = b"Subject: Sale\r\n\
        Content-Type: text/html; charset=utf-8\r\n\r\n\
        <html><head><style>.pre { display: none; max-height: 0 }</style></head><body>\
        <div class=\"pre\">Up to 50% off this week</div>\
        <div style=\"display:none\">&zwnj;&#847; &zwnj;&#847; &zwnj;&#847; &#8203;</div>\
        <p>Dear reader,</p><p>Our <a href=\"https://shop.example/sale\">sale</a> starts.</p>\
        </body></html>\r\n";

    #[test]
    fn snippet_starts_with_the_html_preheader() {
        let content = parse_message(PREHEADER);
        assert_eq!(
            content.text.as_deref(),
            Some("Dear reader,\n\nOur sale <https://shop.example/sale> starts.\n")
        );
        assert_eq!(
            content.snippet.as_deref(),
            Some("Up to 50% off this week Dear reader, Our sale starts.")
        );

        // Unsubstituted template placeholders are omitted.
        let raw = b"Content-Type: text/html\r\n\r\n\
            <span style=\"display:none\">*|MC_PREVIEW_TEXT|*</span><p>Hello</p>\r\n";
        assert_eq!(parse_message(raw).snippet.as_deref(), Some("Hello"));

        // A dedicated plain-text part uses no HTML preheader.
        let raw = b"Content-Type: multipart/alternative; boundary=a\r\n\r\n\
            --a\r\n\
            Content-Type: text/plain\r\n\r\n\
            Hello\r\n\
            --a\r\n\
            Content-Type: text/html\r\n\r\n\
            <span style=\"display:none\">Preview</span><p>Hello</p>\r\n\
            --a--\r\n";
        assert_eq!(parse_message(raw).snippet.as_deref(), Some("Hello"));
    }

    #[test]
    fn snippet_leaves_out_what_takes_no_room_or_is_not_read() {
        assert_eq!(
            snippet(
                "Read <https://x.example/a?b>. \u{200c}\u{34f} \u{feff}\n\
                 1 <2> <mailto:a@b.example> <a@b.example> <https:// x>",
                None
            )
            .as_deref(),
            Some("Read. 1 <2> <a@b.example> <https:// x>")
        );
        // Words consisting solely of zero-width fillers are omitted.
        assert_eq!(
            snippet("Hi \u{200d} \u{200d} there", None).as_deref(),
            Some("Hi there")
        );
        // Deduplicate a preheader that already appears at the start of `text`.
        assert_eq!(
            snippet("Hello there\nmore", Some("Hello  there")).as_deref(),
            Some("Hello there more")
        );
        assert_eq!(snippet("", Some("\u{200c} Only")).as_deref(), Some("Only"));
    }

    #[test]
    fn preview_snippet_says_what_the_local_one_does() {
        // Matches Dovecot 2.4 PREVIEW output for the same message once zero-width fillers are removed.
        let preview = "Up to 50% off this week\u{200c}\u{34f}\u{200c}\u{34f} \
                       Dear reader, Our sale starts.";
        assert_eq!(preview_snippet(preview), parse_message(PREHEADER).snippet);
        assert_eq!(
            preview_snippet("Hello Bob, the meeting moved. <https://example.com/x>").as_deref(),
            Some("Hello Bob, the meeting moved.")
        );
        // Drop quoted-only fallback text (returned by Dovecot when no body text exists) and empty previews.
        assert_eq!(preview_snippet(">only quoted text"), None);
        assert_eq!(preview_snippet(""), None);
    }

    #[test]
    fn markup_spans_are_tags_comments_and_blocks() {
        fn spans(text: &str) -> Vec<&str> {
            let spans = markup_spans(text, text.len()).into_iter();
            spans.map(|(start, end)| &text[start..end]).collect()
        }
        assert_eq!(
            spans("a <p class=\"x\">b</p> <https://x.y> 1 < 2 > 0 /* c */ s { t { u } } v"),
            ["<p class=\"x\">", "</p>", "/* c */", "{ t { u } }"]
        );
        // Unclosed comments produce no span, allowing subsequent markup to be scanned.
        assert_eq!(spans("/* open <a <b> é { x"), ["<b>"]);
    }

    #[test]
    fn decodes_transfer_encodings_leniently() {
        assert_eq!(
            decode_transfer(Some("BASE64"), b"aGVs\r\nbG8=\r\n"),
            b"hello"
        );
        assert_eq!(
            decode_transfer(Some("quoted-printable"), b"caf=C3=A9=\r\n!"),
            "café!".as_bytes()
        );
        assert_eq!(decode_transfer(Some("7bit"), b"as is"), b"as is");
        assert_eq!(decode_transfer(Some("x-unknown"), b"as is"), b"as is");
        assert_eq!(decode_transfer(None, b"as is"), b"as is");
    }

    const MALFORMED_QP: &[u8] = b"Content-Type: text/plain; charset=utf-8\r\n\
        Content-Transfer-Encoding: quoted-printable\r\n\r\n\
        1+1==2 caf=C3=A9\r\n";

    /// Lenient decoding per RFC 2045 prevents a single bad escape or stray byte from leaving a
    /// whole part undecoded.
    #[test]
    fn decodes_malformed_transfer_encodings_as_far_as_they_go() {
        assert_eq!(decode_transfer(Some("base64"), b"aGVs!bG8=\r\n"), b"hello");
        assert_eq!(
            decode_transfer(Some("quoted-printable"), b"1+1==2 caf=C3=A9 =ZZ"),
            "1+1==2 caf\u{e9} =ZZ".as_bytes()
        );
        let content = parse_message(MALFORMED_QP);
        assert_eq!(
            content.text.as_deref().map(str::trim),
            Some("1+1==2 caf\u{e9}")
        );
    }

    #[test]
    fn inline_means_referenced_by_its_complete_content_id() {
        let raw = b"Content-Type: multipart/related; boundary=r\r\n\r\n\
            --r\r\n\
            Content-Type: text/html\r\n\r\n\
            <img src=\"cid:logo-long\"><img src='CID:a%40b'>\r\n\
            --r\r\n\
            Content-Type: image/png\r\n\
            Content-ID: <logo>\r\n\r\n\
            x\r\n\
            --r\r\n\
            Content-Type: image/png\r\n\
            Content-ID: <logo-long>\r\n\r\n\
            y\r\n\
            --r\r\n\
            Content-Type: image/png\r\n\
            Content-ID: <a@b>\r\n\r\n\
            z\r\n\
            --r--\r\n";
        let inline: Vec<_> = parse_message(raw)
            .parts
            .iter()
            .map(|p| (p.content_id.clone().unwrap(), p.inline))
            .collect();
        assert_eq!(
            inline,
            [
                ("logo".to_owned(), false),
                ("logo-long".to_owned(), true),
                ("a@b".to_owned(), true), // RFC 2392: case-insensitive scheme, %-encoded
            ]
        );
    }

    #[test]
    fn inline_means_shown_as_an_image() {
        let raw = b"Content-Type: multipart/related; boundary=r\r\n\r\n\
            --r\r\n\
            Content-Type: text/html\r\n\r\n\
            <a href=\"cid:report@x\">report</a> see cid:note@x\r\n\
            <img src=\"cid:photo@x\"><img src=\"cid:clip@x\">\r\n\
            --r\r\n\
            Content-Type: application/pdf; name=report.pdf\r\n\
            Content-ID: <report@x>\r\n\r\n\
            %PDF\r\n\
            --r\r\n\
            Content-Type: text/plain; name=note.txt\r\n\
            Content-ID: <note@x>\r\n\r\n\
            note\r\n\
            --r\r\n\
            Content-Type: application/octet-stream; name=photo.png\r\n\
            Content-ID: <photo@x>\r\n\r\n\
            png\r\n\
            --r\r\n\
            Content-Type: video/mp4; name=clip.mp4\r\n\
            Content-ID: <clip@x>\r\n\r\n\
            mp4\r\n\
            --r--\r\n";
        let inline: Vec<_> = parse_message(raw)
            .parts
            .iter()
            .map(|p| (p.content_id.clone().unwrap(), p.inline))
            .collect();
        assert_eq!(
            inline,
            [
                ("report@x".to_owned(), false), // Link target: offered as an attachment so users can open it.
                ("note@x".to_owned(), false),   // Plain text, not a URL.
                ("photo@x".to_owned(), true),   // Image labeled as octet-stream.
                ("clip@x".to_owned(), false),   // Video cannot be displayed inline as an image.
            ]
        );
        assert!(may_be_image("image/svg+xml"));
        assert!(!may_be_image("application/pdf"));
    }

    #[test]
    fn snippet_stops_at_the_limit_between_words() {
        let text = format!("{} b c d", "a".repeat(SNIPPET_CHARS));
        assert_eq!(snippet(&text, None).unwrap(), "a".repeat(SNIPPET_CHARS));
        let text = format!("{} {}", "a".repeat(SNIPPET_CHARS - 1), "bcd ".repeat(100));
        assert_eq!(snippet(&text, None).unwrap(), "a".repeat(SNIPPET_CHARS - 1));
        let text = format!("{} {}", "a".repeat(SNIPPET_CHARS - 2), "bcd ".repeat(100));
        assert_eq!(
            snippet(&text, None).unwrap(),
            format!("{} b", "a".repeat(SNIPPET_CHARS - 2))
        );
    }

    #[test]
    fn snippet_is_cut_at_char_boundary() {
        let long = "字".repeat(300);
        let s = snippet(&long, None).unwrap();
        assert_eq!(s.chars().count(), SNIPPET_CHARS);
        assert_eq!(snippet("  \n> only quoted\n", None), None);
    }

    /// Styles that make the page height depend on the viewport height.
    const VIEWPORT_HEIGHT: &[u8] = b"Subject: Re: Lunch\r\n\
        Content-Type: text/html; charset=utf-8\r\n\r\n\
        <style>.a{min-height:100vh;color:red}@media (max-height:500px){.a{height:900px}}</style>\
        <div class=\"a\" style=\"min-height:100vh;color:blue\">Noon?</div>\r\n";

    /// Sample HTML newsletter exercising the sanitizer.
    const HTML_ONLY: &[u8] = b"From: news@example.com\r\n\
        Subject: Offers\r\n\
        MIME-Version: 1.0\r\n\
        Content-Type: multipart/related; boundary=\"rel\"\r\n\
        \r\n\
        --rel\r\n\
        Content-Type: text/html; charset=utf-8\r\n\
        \r\n\
        <html><head><style>body{color:#333;background:url(https://t.example/a.png)}\
        @media (max-width:600px){td{display:block}}@import url(x.css);\
        .a:has(b){color:red}p{color:var(--c)}</style>\
        <style media=\"print\">p{color:black}</style></head>\
        <body bgcolor=\"#ffffff\" onload=\"x()\"><table width=\"600\"><tr>\
        <td style=\"color:red;background-image:url(x);mso-line-height-rule:exactly\">\
        <font color=\"blue\">Hi</font> <a href=\"javascript:alert(1)\">x</a> \
        <a href=\"java\tscript:alert(1)\">y</a> <a href=\"https://example.com/?a=1\">z</a>\
        <img src=\"cid:logo@x\"><img src=\"data:image/png;base64,iVBORw0KGgo=\">\
        <img src=\"https://example.com/p.gif\"><script>alert(1)</script>\
        <form><input name=\"q\"></form><iframe src=\"https://example.com\"></iframe>\
        <svg><style>p{}</style></svg></td></tr></table></body></html>\r\n\
        --rel\r\n\
        Content-Type: image/png\r\n\
        Content-ID: <logo@x>\r\n\
        Content-Transfer-Encoding: base64\r\n\
        \r\n\
        iVBORw0KGgo=\r\n\
        --rel--\r\n";

    const PLAIN: &[u8] = b"From: a@example.com\r\n\
        Subject: Plain\r\n\
        Content-Type: text/plain; charset=iso-8859-1\r\n\
        Content-Transfer-Encoding: quoted-printable\r\n\
        \r\n\
        Gr=FC=DFe aus Z=FCrich,\r\n\
        bis bald.\r\n";

    /// FNV-1a hash (stable across Rust versions, unlike `DefaultHasher`).
    ///
    /// Distinguishes `None` from any byte slice.
    fn fnv(hash: &mut u64, bytes: Option<&[u8]>) {
        for &b in bytes.unwrap_or(b"\0none").iter().chain(&[0xff]) {
            *hash ^= u64::from(b);
            *hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }

    /// Pins parsed output over a test corpus so changes force an explicit [`CONTENT_VERSION`]
    /// decision.
    #[test]
    fn fingerprint_follows_content_version() {
        let mut hash = 0xcbf2_9ce4_8422_2325;
        for raw in [
            MIXED,
            &raw_gbk_names("gbk"),
            HTML_ONLY,
            PLAIN,
            STYLE_AS_TEXT,
            MALFORMED_QP,
            PREHEADER,
            VIEWPORT_HEIGHT,
        ] {
            let content = parse_message(raw);
            let h = &mut hash;
            fnv(h, content.text.as_deref().map(str::as_bytes));
            fnv(h, content.html.as_deref().map(str::as_bytes));
            fnv(h, content.snippet.as_deref().map(str::as_bytes));
            for part in &content.parts {
                fnv(h, Some(part.section.as_bytes()));
                fnv(h, part.transfer_encoding.as_deref().map(str::as_bytes));
                fnv(h, part.filename.as_deref().map(str::as_bytes));
                fnv(h, Some(part.mime_type.as_bytes()));
                fnv(h, part.content_id.as_deref().map(str::as_bytes));
                fnv(h, Some(&[u8::from(part.inline)]));
                fnv(h, part.size.map(u32::to_le_bytes).as_ref().map(|b| &b[..]));
                fnv(h, part.data.as_deref());
            }
        }
        // Output changed. Bump CONTENT_VERSION if stored bodies should update (always required
        // for stricter sanitization), and record the new fingerprint here.
        assert_eq!(
            (CONTENT_VERSION, format!("{hash:016x}")),
            (7, "00fb6b7220f5b64d".to_owned()),
        );
    }
}
