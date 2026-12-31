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
    let header = part.raw_headers();
    out.extend(list(part.content_type().map(|ct| ct.attributes()), header));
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
            out.extend(list(Some(d.attributes()), header));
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

fn list<'a>(
    attributes: Option<impl ExactSizeIterator<Item = (&'a str, &'a str)>>,
    header: &[u8],
) -> Vec<u8> {
    let Some(attributes) = attributes.filter(|a| a.len() > 0) else {
        return b"NIL".to_vec();
    };
    let mut out = b"(".to_vec();
    for (i, (name, value)) in attributes.enumerate() {
        if i > 0 {
            out.push(b' ');
        }
        out.extend(string(name));
        out.push(b' ');
        if value.contains(char::REPLACEMENT_CHARACTER)
            && let Some(bytes) = as_written(header, name)
        {
            out.extend(literal(bytes));
        } else {
            out.extend(string(value));
        }
    }
    out.push(b')');
    out
}

/// Returns the quoted value of the parameter `name` as `header` has it. `mail-parser` hands
/// out text, with what isn't UTF-8 replaced; a server passes the bytes on (Dovecot does).
fn as_written<'a>(header: &'a [u8], name: &str) -> Option<&'a [u8]> {
    // From the separator on, so that `name` isn't found at the end of `filename`.
    let opening = format!(" {name}=\"");
    let start = header.windows(opening.len()).position(|window| {
        (window[0] == b';' || window[0].is_ascii_whitespace())
            && window[1..].eq_ignore_ascii_case(&opening.as_bytes()[1..])
    })? + opening.len();
    let length = header[start..].iter().position(|&b| b == b'"')?;
    Some(&header[start..start + length])
}

fn nstring(s: Option<&str>) -> Vec<u8> {
    s.map_or_else(|| b"NIL".to_vec(), string)
}

/// Encodes `s` as an IMAP quoted string if it is single-line ASCII, or as a literal otherwise.
fn string(s: &str) -> Vec<u8> {
    if s.bytes().all(|b| b.is_ascii() && b != b'\r' && b != b'\n') {
        quote(s).into_bytes()
    } else {
        literal(s.as_bytes())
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
