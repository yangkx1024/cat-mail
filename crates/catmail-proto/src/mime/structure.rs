use std::collections::HashMap;

use encoding_rs::Encoding;
use mail_parser::{Message, MessageParser};

use super::content::{Content, extract, sections};
use super::legacy_encodings;

/// Message MIME tree derived from IMAP `BODYSTRUCTURE`.
///
/// Raw byte strings preserve server values; parameter values may still be RFC 2047 or RFC 2231
/// encoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MimeNode {
    Multipart {
        subtype: Vec<u8>,
        children: Vec<MimeNode>,
    },
    /// Single leaf part. Embedded `message/rfc822` parts are single leaves; their inner parts are
    /// not expanded.
    Leaf(Leaf),
}

/// MIME parameters (`charset`, `name`, etc.) as `(name, value)` byte pairs.
pub type Params = Vec<(Vec<u8>, Vec<u8>)>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Leaf {
    pub media_type: Vec<u8>,
    pub subtype: Vec<u8>,
    pub params: Params,
    pub content_id: Option<Vec<u8>>,
    pub encoding: Vec<u8>,
    /// Transfer-encoded size in octets.
    pub size: u32,
    /// `Content-Disposition` type and parameters.
    pub disposition: Option<(Vec<u8>, Params)>,
}

impl Leaf {
    fn is(&self, media_type: &str, subtype: &str) -> bool {
        self.media_type.eq_ignore_ascii_case(media_type.as_bytes())
            && self.subtype.eq_ignore_ascii_case(subtype.as_bytes())
    }

    /// Iterates over `Content-Type` parameters followed by `Content-Disposition` parameters.
    fn all_params(&self) -> impl Iterator<Item = &(Vec<u8>, Vec<u8>)> {
        let disposition = self.disposition.iter().flat_map(|(_, params)| params);
        self.params.iter().chain(disposition)
    }

    /// The charsets a file name of this part in raw bytes may be in: its own, then those of
    /// the message's text, as [`extract`] reads such a name.
    fn name_encodings(&self, text_charsets: &[&str]) -> Vec<&'static Encoding> {
        let own = self
            .params
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case(b"charset"))
            .filter_map(|(_, value)| std::str::from_utf8(value).ok());
        let hints: Vec<&str> = own.chain(text_charsets.iter().copied()).collect();
        legacy_encodings(&hints)
    }

    /// Estimates decoded byte size (base64 carries ~57 bytes per 78-octet line).
    fn estimated_size(&self) -> u32 {
        if self.encoding.eq_ignore_ascii_case(b"base64") {
            (u64::from(self.size) * 57 / 78) as u32
        } else {
            self.size
        }
    }
}

impl MimeNode {
    /// Returns `true` if `BODYSTRUCTURE` indicates any attachment (for message lists before
    /// downloading the body): an `attachment` disposition, an embedded `message/rfc822`, or a
    /// named non-text part without an `inline` disposition.
    pub fn has_attachments(&self) -> bool {
        self.leaves().values().any(|leaf| {
            match leaf
                .disposition
                .as_ref()
                .map(|(kind, _)| kind.to_ascii_lowercase())
            {
                Some(kind) if kind == b"attachment" => return true,
                Some(kind) if kind == b"inline" => return false,
                _ => {}
            }
            if leaf.is("message", "rfc822") {
                return true;
            }
            let named = leaf.all_params().any(|(name, _)| {
                name.eq_ignore_ascii_case(b"name") || name.eq_ignore_ascii_case(b"filename")
            });
            named && !leaf.media_type.eq_ignore_ascii_case(b"text")
        })
    }

    /// Returns IMAP section numbers for body parts up to `max_size` octets each.
    ///
    /// Evaluates the skeleton message before fetching parts so selection matches
    /// [`content`](Self::content).
    pub fn text_sections(&self, max_size: u32) -> Vec<String> {
        let raw = self.stand_in(&HashMap::new());
        let Some(message) = MessageParser::new().parse(&raw) else {
            return Vec::new();
        };
        let leaves = self.leaves();
        let mut wanted: Vec<String> = body_text(&message, &sections(&message), &leaves)
            .into_iter()
            .filter(|(_, _, leaf)| leaf.size <= max_size)
            .map(|(_, section, _)| section)
            .collect();
        wanted.sort();
        wanted.dedup();
        wanted
    }

    /// Extracts [`Content`] from `BODYSTRUCTURE` and transfer-encoded `fetched` parts by section.
    ///
    /// Unfetched parts have `data: None`; oversized text parts omitted from `fetched` appear in
    /// `parts` so callers can download them separately.
    ///
    /// Builds a stand-in RFC 5322 message containing the fetched parts and empty placeholders for
    /// unfetched ones, then runs the standard parser so both fetch paths use identical logic.
    pub fn content(&self, fetched: &HashMap<String, Vec<u8>>) -> Content {
        let raw = self.stand_in(fetched);
        let Some(message) = MessageParser::new().parse(&raw) else {
            return Content::default();
        };
        let leaves = self.leaves();
        let sections = sections(&message);
        let unfetched: Vec<u32> = body_text(&message, &sections, &leaves)
            .into_iter()
            .filter(|(_, section, _)| !fetched.contains_key(section))
            .map(|(id, _, _)| id)
            .collect();
        let mut content = extract(&message, &sections, &unfetched);
        for part in &mut content.parts {
            let Some(leaf) = leaves.get(&part.section) else {
                // Stand-in structure did not align with the parser output; treat this part as unfetched.
                part.data = None;
                continue;
            };
            part.transfer_encoding =
                Some(String::from_utf8_lossy(&leaf.encoding).to_ascii_lowercase())
                    .filter(|e| !e.is_empty());
            if !fetched.contains_key(&part.section) {
                part.data = None;
                part.size = Some(leaf.estimated_size());
            }
        }
        content
    }

    fn stand_in(&self, fetched: &HashMap<String, Vec<u8>>) -> Vec<u8> {
        let mut raw = Vec::new();
        let mut to = StandIn {
            out: &mut raw,
            fetched,
            boundary: boundary(fetched),
            counter: 0,
            text_charsets: self.text_charsets(),
        };
        match self {
            MimeNode::Multipart { .. } => {
                to.out.extend_from_slice(b"MIME-Version: 1.0\r\n");
                self.write(&mut to, "");
            }
            MimeNode::Leaf(_) => self.write(&mut to, "1"),
        }
        raw
    }

    /// Returns `text/*` part charsets in MIME order as hints for raw 8-bit header decoding (see
    /// [`parse_headers`](super::parse_headers)).
    pub(crate) fn text_charsets(&self) -> Vec<&str> {
        let charsets = self
            .leaves_in_order()
            .into_iter()
            .filter(|(_, leaf)| leaf.media_type.eq_ignore_ascii_case(b"text"))
            .flat_map(|(_, leaf)| &leaf.params)
            .filter(|(name, _)| name.eq_ignore_ascii_case(b"charset"))
            .filter_map(|(_, value)| std::str::from_utf8(value).ok());
        charsets.collect()
    }

    /// Maps section numbers to leaves; a top-level single part uses section `1`.
    fn leaves(&self) -> HashMap<String, &Leaf> {
        self.leaves_in_order().into_iter().collect()
    }

    fn leaves_in_order(&self) -> Vec<(String, &Leaf)> {
        fn walk<'a>(node: &'a MimeNode, section: String, out: &mut Vec<(String, &'a Leaf)>) {
            match node {
                MimeNode::Leaf(leaf) => out.push((section, leaf)),
                MimeNode::Multipart { children, .. } => {
                    for (i, child) in children.iter().enumerate() {
                        walk(child, child_section(&section, i), out);
                    }
                }
            }
        }
        let mut out = Vec::new();
        match self {
            MimeNode::Leaf(leaf) => out.push(("1".to_owned(), leaf)),
            MimeNode::Multipart { .. } => walk(self, String::new(), &mut out),
        }
        out
    }

    fn write(&self, to: &mut StandIn<'_>, section: &str) {
        match self {
            MimeNode::Multipart { subtype, children } => {
                to.counter += 1;
                let boundary_here = format!("{}-{}", to.boundary, to.counter);
                let out = &mut *to.out;
                out.extend_from_slice(b"Content-Type: multipart/");
                out.extend_from_slice(&token(subtype, b"mixed"));
                out.extend_from_slice(format!("; boundary=\"{boundary_here}\"\r\n\r\n").as_bytes());
                for (i, child) in children.iter().enumerate() {
                    to.out
                        .extend_from_slice(format!("--{boundary_here}\r\n").as_bytes());
                    child.write(to, &child_section(section, i));
                    to.out.extend_from_slice(b"\r\n");
                }
                to.out
                    .extend_from_slice(format!("--{boundary_here}--\r\n").as_bytes());
            }
            MimeNode::Leaf(leaf) => {
                let encodings = leaf.name_encodings(&to.text_charsets);
                let fetched = to.fetched;
                let out = &mut *to.out;
                // Keep leaf parts non-multipart; emitting `multipart/*` with a server boundary
                // could swallow following parts and shift section numbers.
                let mut media_type = token(&leaf.media_type, b"application");
                if media_type.eq_ignore_ascii_case(b"multipart") {
                    media_type = b"application".to_vec();
                }
                out.extend_from_slice(b"Content-Type: ");
                out.extend_from_slice(&media_type);
                out.push(b'/');
                out.extend_from_slice(&token(&leaf.subtype, b"octet-stream"));
                let params: Params = leaf
                    .params
                    .iter()
                    .filter(|(name, _)| !name.eq_ignore_ascii_case(b"boundary"))
                    .cloned()
                    .collect();
                write_params(out, &params, &encodings);
                out.extend_from_slice(b"\r\n");
                let body = fetched.get(section);
                // Emit unfetched parts as empty base64 so `mail-parser` never parses them as embedded messages.
                out.extend_from_slice(b"Content-Transfer-Encoding: ");
                match body {
                    Some(_) => out.extend_from_slice(&token(&leaf.encoding, b"7bit")),
                    None => out.extend_from_slice(b"base64"),
                }
                out.extend_from_slice(b"\r\n");
                if let Some(id) = &leaf.content_id {
                    out.extend_from_slice(b"Content-ID: ");
                    out.extend_from_slice(&single_line(id));
                    out.extend_from_slice(b"\r\n");
                }
                if let Some((kind, params)) = &leaf.disposition {
                    out.extend_from_slice(b"Content-Disposition: ");
                    out.extend_from_slice(&token(kind, b"attachment"));
                    write_params(out, params, &encodings);
                    out.extend_from_slice(b"\r\n");
                }
                out.extend_from_slice(b"\r\n");
                if let Some(body) = body {
                    out.extend_from_slice(body);
                }
            }
        }
    }
}

/// Returns `(part_id, section, leaf)` for plain-text and HTML body parts in `message` (parts may
/// repeat). `sections` maps part IDs in `message` to IMAP sections.
fn body_text<'a>(
    message: &Message<'_>,
    sections: &HashMap<u32, String>,
    leaves: &HashMap<String, &'a Leaf>,
) -> Vec<(u32, String, &'a Leaf)> {
    let root = message.root();
    root.text_body()
        .chain(root.html_body())
        .filter_map(|part| {
            let id = part.id();
            let section = sections.get(&id)?;
            let leaf = *leaves.get(section)?;
            (leaf.is("text", "plain") || leaf.is("text", "html"))
                .then(|| (id, section.clone(), leaf))
        })
        .collect()
}

/// Chooses a multipart boundary absent from all `fetched` bodies by appending one more `_` than
/// the longest existing run after `BASE`.
fn boundary(fetched: &HashMap<String, Vec<u8>>) -> String {
    const BASE: &str = "=_catmail_skeleton";
    let longest = fetched
        .values()
        .flat_map(|body| {
            body.windows(BASE.len())
                .enumerate()
                .filter(|(_, w)| *w == BASE.as_bytes())
                .map(|(at, _)| {
                    let after = &body[at + BASE.len()..];
                    after.iter().take_while(|b| **b == b'_').count()
                })
        })
        .max();
    match longest {
        Some(run) => format!("{BASE}{}", "_".repeat(run + 1)),
        None => BASE.to_owned(),
    }
}

/// The stand-in message being written, and what writing it needs to know.
struct StandIn<'a> {
    out: &'a mut Vec<u8>,
    fetched: &'a HashMap<String, Vec<u8>>,
    boundary: String,
    /// How many multiparts were written: each gets a boundary of its own.
    counter: usize,
    /// The structure's [`MimeNode::text_charsets`].
    text_charsets: Vec<&'a str>,
}

/// Appends MIME parameters as `; name="value"`, keeping RFC 2231 extended parameters
/// (`name*=utf-8''…`) unquoted. A file name the server sent as Latin-1 is written in the bytes
/// it was made from, when one of `name_encodings` reads them ([`bytes_read_as_latin1`]).
fn write_params(
    out: &mut Vec<u8>,
    params: &[(Vec<u8>, Vec<u8>)],
    name_encodings: &[&'static Encoding],
) {
    for (name, value) in params {
        let name = token(name, b"");
        if name.is_empty() {
            continue;
        }
        out.extend_from_slice(b"; ");
        out.extend_from_slice(&name);
        out.push(b'=');
        let names_a_file =
            name.eq_ignore_ascii_case(b"name") || name.eq_ignore_ascii_case(b"filename");
        let restored = names_a_file
            .then(|| bytes_read_as_latin1(value, name_encodings))
            .flatten();
        let value = single_line(restored.as_deref().unwrap_or(value));
        if name.ends_with(b"*") {
            out.extend(value.iter().filter(|b| !b" ;\"".contains(b)));
        } else {
            out.push(b'"');
            for b in value {
                if b == b'"' || b == b'\\' {
                    out.push(b'\\');
                }
                out.push(b);
            }
            out.push(b'"');
        }
    }
}

/// The bytes a file name was written in, if the server read them as Latin-1.
///
/// A sender may write a name in raw bytes of its own charset (报告.pdf in GBK). iCloud reads
/// each such byte as a Latin-1 character and sends the result in UTF-8 (`±¨¸æ.pdf`): valid
/// text that nothing marks as changed. So a name made only of ASCII and U+0080 to U+00FF is
/// turned back into bytes, and these are taken for what the sender wrote if they are UTF-8 or
/// one of `encodings` (the charsets the message's text is in) reads them whole. A name that
/// really is in Latin-1 characters seldom passes: `é.pdf` is no GBK and no UTF-8.
fn bytes_read_as_latin1(value: &[u8], encodings: &[&'static Encoding]) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(value).ok()?;
    if text.is_ascii() {
        return None;
    }
    let bytes: Vec<u8> = text
        .chars()
        .map(|c| u8::try_from(u32::from(c)).ok())
        .collect::<Option<_>>()?;
    let reads = std::str::from_utf8(&bytes).is_ok()
        || encodings.iter().any(|e| {
            e.decode_without_bom_handling_and_without_replacement(&bytes)
                .is_some()
        });
    reads.then_some(bytes)
}

/// Strips non-token bytes from `value`, returning `default` if empty.
fn token(value: &[u8], default: &[u8]) -> Vec<u8> {
    let token: Vec<u8> = value
        .iter()
        .copied()
        .filter(|b| b.is_ascii_graphic() && !b"()<>@,;:\\\"/[]?=".contains(b))
        .collect();
    if token.is_empty() {
        default.to_vec()
    } else {
        token
    }
}

/// Replaces CR and LF with spaces so parameter values cannot break headers.
fn single_line(value: &[u8]) -> Vec<u8> {
    value
        .iter()
        .map(|&b| if b == b'\r' || b == b'\n' { b' ' } else { b })
        .collect()
}

/// Formats the 1-based section string for the `index`-th child of `parent` (`""` at root).
fn child_section(parent: &str, index: usize) -> String {
    let n = index + 1;
    if parent.is_empty() {
        n.to_string()
    } else {
        format!("{parent}.{n}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mime::parse_message;

    fn leaf(media_type: &str, subtype: &str, encoding: &str, size: u32) -> Leaf {
        Leaf {
            media_type: media_type.into(),
            subtype: subtype.into(),
            encoding: encoding.into(),
            size,
            ..Default::default()
        }
    }

    fn params(pairs: &[(&str, &[u8])]) -> Params {
        pairs
            .iter()
            .map(|(k, v)| (k.as_bytes().to_vec(), v.to_vec()))
            .collect()
    }

    /// Sample structure: `multipart/mixed` (`multipart/alternative` (plain, html), pdf, inline
    /// image, embedded message, text attachment).
    fn tree() -> MimeNode {
        let mut plain = leaf("TEXT", "PLAIN", "BASE64", 12);
        plain.params = params(&[("CHARSET", b"gbk")]);
        let mut html = leaf("TEXT", "HTML", "QUOTED-PRINTABLE", 40);
        html.params = params(&[("CHARSET", b"utf-8")]);
        let mut pdf = leaf("APPLICATION", "PDF", "BASE64", 7_800_000);
        pdf.params = params(&[("NAME", b"=?UTF-8?B?5oql5ZGKLnBkZg==?=")]);
        pdf.disposition = Some((b"ATTACHMENT".to_vec(), Vec::new()));
        let mut png = leaf("IMAGE", "PNG", "BASE64", 780);
        png.content_id = Some(b"<logo@x>".to_vec());
        png.disposition = Some((b"INLINE".to_vec(), Vec::new()));
        let mut note = leaf("TEXT", "PLAIN", "7BIT", 4);
        note.disposition = Some((
            b"attachment".to_vec(),
            params(&[("filename*", b"utf-8''%E7%AC%94%E8%AE%B0.txt")]),
        ));
        MimeNode::Multipart {
            subtype: b"MIXED".to_vec(),
            children: vec![
                MimeNode::Multipart {
                    subtype: b"ALTERNATIVE".to_vec(),
                    children: vec![MimeNode::Leaf(plain), MimeNode::Leaf(html)],
                },
                MimeNode::Leaf(pdf),
                MimeNode::Leaf(png),
                MimeNode::Leaf(leaf("MESSAGE", "RFC822", "7BIT", 500)),
                MimeNode::Leaf(note),
            ],
        }
    }

    #[test]
    fn picks_text_sections() {
        assert_eq!(tree().text_sections(1_000), ["1.1", "1.2"]);
        assert_eq!(tree().text_sections(20), ["1.1"]);
        let single = MimeNode::Leaf(leaf("text", "html", "7bit", 10));
        assert_eq!(single.text_sections(100), ["1"]);
    }

    #[test]
    fn builds_content_from_structure_and_fetched_parts() {
        let fetched = HashMap::from([
            ("1.1".to_owned(), b"x+uy6crV\r\n".to_vec()),
            (
                "1.2".to_owned(),
                b"<p>=E8=AF=B7=E6=9F=A5=E6=94=B6</p><img src=3D\"cid:logo@x\">".to_vec(),
            ),
        ]);
        let content = tree().content(&fetched);
        assert_eq!(content.text.as_deref(), Some("请查收"));
        assert!(content.html.unwrap().contains("<p>请查收</p>"));

        let parts: Vec<_> = content
            .parts
            .iter()
            .map(|p| {
                (
                    p.section.as_str(),
                    p.mime_type.as_str(),
                    p.filename.as_deref(),
                    p.inline,
                    p.transfer_encoding.as_deref(),
                    p.size,
                    p.data.is_some(),
                )
            })
            .collect();
        assert_eq!(
            parts,
            [
                (
                    "2",
                    "application/pdf",
                    Some("报告.pdf"),
                    false,
                    Some("base64"),
                    Some(5_700_000),
                    false
                ),
                (
                    "3",
                    "image/png",
                    None,
                    true,
                    Some("base64"),
                    Some(570),
                    false
                ),
                (
                    "4",
                    "message/rfc822",
                    None,
                    false,
                    Some("7bit"),
                    Some(500),
                    false
                ),
                (
                    "5",
                    "text/plain",
                    Some("笔记.txt"),
                    false,
                    Some("7bit"),
                    Some(4),
                    false
                ),
            ]
        );
        assert_eq!(content.parts[1].content_id.as_deref(), Some("logo@x"));
    }

    #[test]
    fn text_too_large_to_fetch_is_offered_as_an_attachment() {
        // All listed parts should be unfetched and non-inline.
        fn parts(content: &Content) -> Vec<(&str, &str, Option<&str>, Option<u32>)> {
            assert!(content.parts.iter().all(|p| !p.inline && p.data.is_none()));
            content
                .parts
                .iter()
                .map(|p| {
                    let encoding = p.transfer_encoding.as_deref();
                    (p.section.as_str(), p.mime_type.as_str(), encoding, p.size)
                })
                .collect()
        }

        // HTML alternative exceeds limit; display plain text and list HTML as attachment.
        let alternative = MimeNode::Multipart {
            subtype: b"alternative".to_vec(),
            children: vec![
                MimeNode::Leaf(leaf("text", "plain", "7bit", 2)),
                MimeNode::Leaf(leaf("text", "html", "quoted-printable", 3_000_000)),
            ],
        };
        assert_eq!(alternative.text_sections(1_000), ["1"]);
        let fetched = HashMap::from([("1".to_owned(), b"Hi".to_vec())]);
        let content = alternative.content(&fetched);
        assert_eq!(content.text.as_deref(), Some("Hi"));
        assert_eq!(content.html, None);
        assert_eq!(
            parts(&content),
            [("2", "text/html", Some("quoted-printable"), Some(3_000_000))]
        );

        // Single text part exceeds limit; list it as an attachment in MIME order.
        let mut pdf = leaf("application", "pdf", "base64", 78);
        pdf.params = params(&[("name", b"a.pdf")]);
        let mixed = MimeNode::Multipart {
            subtype: b"mixed".to_vec(),
            children: vec![
                MimeNode::Leaf(leaf("text", "plain", "base64", 3_000_000)),
                MimeNode::Leaf(pdf),
            ],
        };
        assert!(mixed.text_sections(1_000).is_empty());
        let content = mixed.content(&HashMap::new());
        assert_eq!((&content.text, &content.snippet), (&None, &None));
        assert_eq!(
            parts(&content),
            [
                ("1", "text/plain", Some("base64"), Some(2_192_307)),
                ("2", "application/pdf", Some("base64"), Some(57)),
            ]
        );
    }

    #[test]
    fn matches_parsing_the_whole_message() {
        // Compare whole-message parsing against `BODYSTRUCTURE` + fetched-part reconstruction.
        let raw = b"Content-Type: multipart/mixed; boundary=m\r\n\r\n\
            --m\r\n\
            Content-Type: text/plain; charset=utf-8\r\n\r\n\
            Hello there\r\n\
            --m\r\n\
            Content-Type: application/zip; name=\"a \\\"b\\\".zip\"\r\n\
            Content-Transfer-Encoding: base64\r\n\r\n\
            UEsDBA==\r\n\
            --m--\r\n";
        let mut zip = leaf("application", "zip", "base64", 8);
        zip.params = params(&[("name", b"a \"b\".zip")]);
        let tree = MimeNode::Multipart {
            subtype: b"mixed".to_vec(),
            children: vec![
                MimeNode::Leaf(leaf("text", "plain", "7bit", 13)),
                MimeNode::Leaf(zip),
            ],
        };
        let fetched = HashMap::from([
            ("1".to_owned(), b"Hello there".to_vec()),
            ("2".to_owned(), b"UEsDBA==".to_vec()),
        ]);
        let whole = parse_message(raw);
        let rebuilt = tree.content(&fetched);
        assert_eq!(rebuilt, whole);
        assert_eq!(whole.parts[0].filename.as_deref(), Some("a \"b\".zip"));
    }

    #[test]
    fn names_in_raw_bytes_are_read_from_the_structure() {
        // "报告" in raw GBK bytes, as the server has it in its `BODYSTRUCTURE`, and as a
        // server gives it that has replaced what isn't UTF-8 itself.
        let raw: &[u8] = b"\xb1\xa8\xb8\xe6.pdf";
        let lost = "\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}.pdf";
        // The bytes in the structure are read in the text's charset; what the server replaced
        // is gone.
        for (name, read) in [(raw, "报告.pdf"), (lost.as_bytes(), lost)] {
            let mut text = leaf("text", "plain", "7bit", 2);
            text.params = params(&[("charset", b"gbk")]);
            let mut pdf = leaf("application", "pdf", "base64", 12);
            pdf.params = params(&[("name", name)]);
            let mut doc = leaf("application", "msword", "base64", 12);
            doc.disposition = Some((b"attachment".to_vec(), params(&[("filename", name)])));
            let structure = MimeNode::Multipart {
                subtype: b"mixed".to_vec(),
                children: vec![
                    MimeNode::Leaf(text),
                    MimeNode::Leaf(pdf),
                    MimeNode::Leaf(doc),
                ],
            };
            let fetched = HashMap::from([("1".to_owned(), b"hi".to_vec())]);
            let content = structure.content(&fetched);
            let names: Vec<_> = content
                .parts
                .iter()
                .map(|p| p.filename.as_deref())
                .collect();
            assert_eq!(names, [Some(read), Some(read)]);
        }
    }

    /// The names of a message whose text is in `charset`, with one part named `name` in its
    /// type and another in its disposition.
    fn names_beside_text(charset: &[u8], name: &[u8]) -> Vec<Option<String>> {
        let mut text = leaf("text", "plain", "7bit", 2);
        text.params = params(&[("charset", charset)]);
        let mut pdf = leaf("application", "pdf", "base64", 12);
        pdf.params = params(&[("NAME", name)]);
        let mut doc = leaf("application", "msword", "base64", 12);
        doc.disposition = Some((b"ATTACHMENT".to_vec(), params(&[("FILENAME", name)])));
        let structure = MimeNode::Multipart {
            subtype: b"mixed".to_vec(),
            children: vec![
                MimeNode::Leaf(text),
                MimeNode::Leaf(pdf),
                MimeNode::Leaf(doc),
            ],
        };
        let fetched = HashMap::from([("1".to_owned(), b"hi".to_vec())]);
        let content = structure.content(&fetched);
        content.parts.into_iter().map(|p| p.filename).collect()
    }

    #[test]
    fn a_name_the_server_read_as_latin1_is_read_in_the_charset_of_the_text() {
        let both = |name: &str| vec![Some(name.to_owned()); 2];
        // "报告.pdf" in raw GBK bytes, each sent as the Latin-1 character of that number
        // (iCloud).
        let sent = "\u{b1}\u{a8}\u{b8}\u{e6}.pdf".as_bytes();
        assert_eq!(names_beside_text(b"gbk", sent), both("报告.pdf"));
        // The same of a name written in raw UTF-8 bytes, whatever the text is in.
        let sent: String = "报告.pdf".bytes().map(char::from).collect();
        assert_eq!(names_beside_text(b"gbk", sent.as_bytes()), both("报告.pdf"));
        assert_eq!(
            names_beside_text(b"us-ascii", sent.as_bytes()),
            both("报告.pdf")
        );
    }

    #[test]
    fn a_name_in_latin1_characters_is_kept_when_it_reads_no_other_way() {
        let both = |name: &str| vec![Some(name.to_owned()); 2];
        // Nothing says which charset the bytes would be in.
        let sent = "\u{b1}\u{a8}\u{b8}\u{e6}.pdf";
        assert_eq!(names_beside_text(b"utf-8", sent.as_bytes()), both(sent));
        assert_eq!(names_beside_text(b"us-ascii", sent.as_bytes()), both(sent));
        // E9 before a dot is no GBK character.
        assert_eq!(names_beside_text(b"gbk", "é.pdf".as_bytes()), both("é.pdf"));
        // A character past U+00FF was never one byte.
        assert_eq!(
            names_beside_text(b"gbk", "\u{b1}\u{a8}报.pdf".as_bytes()),
            both("\u{b1}\u{a8}报.pdf")
        );
    }

    #[test]
    fn hostile_structure_values_stay_inside_their_header() {
        let mut evil = leaf("text", "plain", "7bit", 5);
        evil.params = params(&[("charset", b"utf-8\"\r\n\r\nInjected body")]);
        evil.content_id = Some(b"<x>\r\nContent-Type: text/html".to_vec());
        let fetched = HashMap::from([("1".to_owned(), b"body!".to_vec())]);
        let content = MimeNode::Leaf(evil).content(&fetched);
        assert_eq!(content.text.as_deref(), Some("body!"));
        assert_eq!(content.html, None);

        // Invalid token bytes are stripped rather than injecting headers.
        let garbage = MimeNode::Leaf(leaf("text\r\nX-Evil: 1", "plain", "7bit", 5));
        let content = garbage.content(&fetched);
        assert_eq!(content.text, None);
        assert_eq!(content.parts[0].mime_type, "textx-evil1/plain");
    }

    #[test]
    fn a_leaf_claiming_to_be_multipart_stays_one_part() {
        // Hostile `multipart/*` leaf declaring the stand-in's own boundary.
        let mut fake = leaf("MULTIPART", "MIXED", "7BIT", 10);
        fake.params = params(&[("BOUNDARY", b"=_catmail_skeleton-1")]);
        let mut pdf = leaf("application", "pdf", "base64", 100);
        pdf.params = params(&[("name", b"a.pdf")]);
        let tree = MimeNode::Multipart {
            subtype: b"mixed".to_vec(),
            children: vec![
                MimeNode::Leaf(leaf("text", "plain", "7bit", 2)),
                MimeNode::Leaf(fake),
                MimeNode::Leaf(pdf),
            ],
        };
        let fetched = HashMap::from([("1".to_owned(), b"hi".to_vec())]);
        let content = tree.content(&fetched);
        let parts: Vec<_> = content
            .parts
            .iter()
            .map(|p| (p.section.as_str(), p.data.is_some()))
            .collect();
        assert_eq!(parts, [("2", false), ("3", false)]);
        assert_eq!(content.parts[1].filename.as_deref(), Some("a.pdf"));
    }
}
