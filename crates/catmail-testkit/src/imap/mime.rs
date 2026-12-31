//! Derives IMAP `BODYSTRUCTURE` and `BODY[section]` responses from raw message bytes.

use mail_parser::{MessageParser, MessagePart};

use super::wire::{literal, quote};

/// Returns the IMAP `BODYSTRUCTURE` of `raw` in wire format (which may contain literals).
pub(crate) fn body_structure(raw: &[u8]) -> Vec<u8> {
    match MessageParser::new().parse(raw) {
        Some(message) => node(message.root_part()),
        None => b"(\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 0 0)".to_vec(),
    }
}

/// Extracts the transfer-encoded bytes for `BODY[spec]` (`""` for the whole message,
/// `"1.2"` for a part body, or `"1.2.MIME"` for a part header).
pub(crate) fn section(raw: &[u8], spec: &str) -> Option<Vec<u8>> {
    if spec.is_empty() {
        return Some(raw.to_vec());
    }
    let (spec, header) = match spec.strip_suffix(".MIME") {
        Some(spec) => (spec, true),
        None => (spec, false),
    };
    let message = MessageParser::new().parse(raw)?;
    let mut part = message.root_part();
    for (depth, n) in spec.split('.').enumerate() {
        let n: usize = n.parse().ok()?;
        if part.is_multipart() {
            part = part.children().nth(n.checked_sub(1)?)?;
        } else if depth > 0 || n != 1 {
            // Non-multipart messages have only part 1.
            return None;
        }
    }
    let bytes = if header {
        part.raw_headers()
    } else {
        part.raw_body()
    };
    Some(bytes.to_vec())
}

fn node(part: MessagePart<'_>) -> Vec<u8> {
    let mut out = b"(".to_vec();
    if part.is_multipart() {
        for child in part.children() {
            out.extend(node(child));
        }
        out.push(b' ');
        out.extend(string(subtype(&part).as_deref().unwrap_or("MIXED")));
        out.push(b')');
        return out;
    }

    let (kind, sub) = match part.content_type() {
        Some(ct) => (ct.ctype().to_owned(), subtype(&part).unwrap_or_default()),
        None => ("text".to_owned(), "plain".to_owned()),
    };
    out.extend(string(&kind));
    out.push(b' ');
    out.extend(string(&sub));
    out.push(b' ');
    out.extend(list(part, "Content-Type"));
    out.push(b' ');
    out.extend(nstring(
        part.content_id().map(|id| format!("<{id}>")).as_deref(),
    ));
    out.extend(b" NIL ");
    out.extend(string(part.content_transfer_encoding().unwrap_or("7BIT")));
    let body = part.raw_body();
    out.extend(format!(" {}", body.len()).as_bytes());
    let lines = body.iter().filter(|&&b| b == b'\n').count();
    if let Some(nested) = part.nested() {
        out.extend(b" (NIL NIL NIL NIL NIL NIL NIL NIL NIL NIL) ");
        out.extend(node(nested.root_part()));
        out.extend(format!(" {lines}").as_bytes());
    } else if kind.eq_ignore_ascii_case("text") {
        out.extend(format!(" {lines}").as_bytes());
    }
    // Extension data: body MD5 (NIL), then Content-Disposition.
    out.extend(b" NIL ");
    match part.content_disposition() {
        Some(d) => {
            out.push(b'(');
            out.extend(string(d.ctype()));
            out.push(b' ');
            out.extend(list(part, "Content-Disposition"));
            out.push(b')');
        }
        None => out.extend(b"NIL"),
    }
    out.push(b')');
    out
}

fn subtype(part: &MessagePart<'_>) -> Option<String> {
    part.content_type()?.subtype().map(str::to_owned)
}

/// Returns the parameters of the field `name` of `part` as an IMAP list, or `NIL`.
fn list(part: MessagePart<'_>, name: &str) -> Vec<u8> {
    let field = part.headers().get(name);
    let parameters = field.map(|field| parameters(field.raw_value()));
    let Some(parameters) = parameters.filter(|p| !p.is_empty()) else {
        return b"NIL".to_vec();
    };
    let mut out = b"(".to_vec();
    for (i, (name, value)) in parameters.iter().enumerate() {
        if i > 0 {
            out.push(b' ');
        }
        out.extend(bytes(name));
        out.push(b' ');
        out.extend(bytes(value));
    }
    out.push(b')');
    out
}

/// Splits the parameters off the value of a `Content-Type` or `Content-Disposition` field,
/// as the header has them: a server passes them on (Dovecot does) and leaves RFC 2047
/// encoded words, RFC 2231 names (`filename*`, `filename*0`) and bytes that aren't UTF-8
/// for the client to read. Only the quotes, their escapes and the line folding are taken
/// off.
fn parameters(field: &[u8]) -> Vec<(&[u8], Vec<u8>)> {
    let mut out = Vec::new();
    // What comes before the first `;` is the type.
    let mut rest = field;
    while let Some(at) = rest.iter().position(|&b| b == b';') {
        rest = rest[at + 1..].trim_ascii_start();
        let end = rest.iter().position(|b| b"=;".contains(b));
        let end = end.unwrap_or(rest.len());
        let name = rest[..end].trim_ascii_end();
        let Some(after) = rest[end..].strip_prefix(b"=") else {
            rest = &rest[end..];
            continue;
        };
        rest = after.trim_ascii_start();
        let mut value = Vec::new();
        if let Some(quoted) = rest.strip_prefix(b"\"") {
            let mut at = 0;
            while at < quoted.len() && quoted[at] != b'"' {
                if quoted[at] == b'\\' && at + 1 < quoted.len() {
                    at += 1;
                }
                // A folded line: the break goes, the white space after it stays.
                if !b"\r\n".contains(&quoted[at]) {
                    value.push(quoted[at]);
                }
                at += 1;
            }
            rest = &quoted[(at + 1).min(quoted.len())..];
        } else {
            let end = rest
                .iter()
                .position(|&b| b == b';' || b.is_ascii_whitespace());
            let end = end.unwrap_or(rest.len());
            value.extend(&rest[..end]);
            rest = &rest[end..];
        }
        if !name.is_empty() {
            out.push((name, value));
        }
    }
    out
}

fn nstring(s: Option<&str>) -> Vec<u8> {
    s.map_or_else(|| b"NIL".to_vec(), string)
}

fn string(s: &str) -> Vec<u8> {
    bytes(s.as_bytes())
}

/// Encodes `s` as an IMAP quoted string if it is single-line ASCII, or as a literal otherwise.
fn bytes(s: &[u8]) -> Vec<u8> {
    match std::str::from_utf8(s) {
        Ok(text) if s.iter().all(|b| b.is_ascii() && !b"\r\n".contains(b)) => {
            quote(text).into_bytes()
        }
        _ => literal(s),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAW: &[u8] = b"Content-Type: multipart/mixed; boundary=m\r\n\r\n\
        --m\r\n\
        Content-Type: text/plain; charset=utf-8\r\n\r\n\
        Hello\r\n\
        --m\r\n\
        Content-Type: application/pdf; name=\"r.pdf\"\r\n\
        Content-Disposition: attachment; filename=\"r.pdf\"\r\n\
        Content-Transfer-Encoding: base64\r\n\r\n\
        JVBERi0xLjQK\r\n\
        --m--\r\n";

    #[test]
    fn a_name_in_raw_bytes_is_passed_on_as_written() {
        // The disposition comes first: its `filename` must not be taken for the `name`.
        let raw = b"Content-Disposition: attachment; filename=\"\xb8\xe6.pdf\"\r\n\
            Content-Type: application/pdf;\r\n\tname=\"\xb1\xa8\xb8\xe6.pdf\"\r\n\r\nx";
        let structure = body_structure(raw);
        for written in [
            &b"\"name\" {8}\r\n\xb1\xa8\xb8\xe6.pdf"[..],
            b"\"filename\" {6}\r\n\xb8\xe6.pdf",
        ] {
            assert!(structure.windows(written.len()).any(|w| w == written));
        }
    }

    #[test]
    fn encoded_parameters_are_passed_on_undecoded() {
        let raw = b"Content-Type: application/pdf; name=\"=?utf-8?B?5oql5ZGKLnBkZg==?=\"\r\n\
            Content-Disposition: attachment;\r\n\
            \tfilename*=utf-8''%E8%A7%86%E9%A2%91.mp4\r\n\r\nx";
        let structure = String::from_utf8(body_structure(raw)).unwrap();
        assert_eq!(
            structure,
            "(\"application\" \"pdf\" (\"name\" \"=?utf-8?B?5oql5ZGKLnBkZg==?=\") NIL NIL \
             \"7BIT\" 1 NIL (\"attachment\" (\"filename*\" \"utf-8''%E8%A7%86%E9%A2%91.mp4\")))"
        );
    }

    #[test]
    fn parameters_are_split_as_the_header_writes_them() {
        let split = |field: &str| -> Vec<(String, String)> {
            let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
            let parameters = parameters(field.as_bytes());
            let pairs = parameters
                .iter()
                .map(|(name, value)| (text(name), text(value)));
            pairs.collect()
        };
        let pair = |name: &str, value: &str| (name.to_owned(), value.to_owned());
        assert_eq!(split(" text/plain\r\n"), []);
        assert_eq!(
            split(" text/plain; charset=utf-8; Format = flowed ;\r\n"),
            [pair("charset", "utf-8"), pair("Format", "flowed")]
        );
        // Quotes and their escapes come off; a `;` between quotes ends nothing.
        assert_eq!(
            split(" attachment; filename=\"a \\\"b\\\"; c\\\\d.txt\"; size=3\r\n"),
            [pair("filename", "a \"b\"; c\\d.txt"), pair("size", "3")]
        );
        // A value folded over two lines, and one cut in pieces (RFC 2231), left in pieces.
        assert_eq!(
            split(" attachment;\r\n filename*0=\"a long\r\n name\";\r\n filename*1*=%20.txt\r\n"),
            [
                pair("filename*0", "a long name"),
                pair("filename*1*", "%20.txt")
            ]
        );
        // Nothing to pass on: no value, no name, quotes that never close.
        assert_eq!(
            split(" inline; alone; =x; name=\"open\r\n"),
            [pair("name", "open")]
        );
    }

    #[test]
    fn describes_and_cuts_sections() {
        let bs = String::from_utf8(body_structure(RAW)).unwrap();
        assert_eq!(
            bs,
            "((\"text\" \"plain\" (\"charset\" \"utf-8\") NIL NIL \"7BIT\" 5 0 NIL NIL)\
             (\"application\" \"pdf\" (\"name\" \"r.pdf\") NIL NIL \"base64\" 12 NIL \
             (\"attachment\" (\"filename\" \"r.pdf\"))) \"mixed\")"
        );
        assert_eq!(section(RAW, "1").unwrap(), b"Hello");
        assert_eq!(section(RAW, "2").unwrap(), b"JVBERi0xLjQK");
        assert_eq!(section(RAW, "3"), None);
        assert_eq!(
            section(RAW, "2.MIME").unwrap(),
            &b"Content-Type: application/pdf; name=\"r.pdf\"\r\n\
                Content-Disposition: attachment; filename=\"r.pdf\"\r\n\
                Content-Transfer-Encoding: base64\r\n\r\n"[..]
        );
        assert_eq!(section(RAW, "").unwrap(), RAW);
        let single = b"Subject: x\r\n\r\nbody\r\n";
        assert_eq!(section(single, "1").unwrap(), b"body\r\n");
        assert_eq!(section(single, "1.1"), None);
    }
}
