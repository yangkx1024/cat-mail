//! `BODYSTRUCTURE` (RFC 3501 §7.4.2), read straight into a [`MimeNode`] tree.
//!
//! Strings stay the bytes the server sent: a file name in a header that isn't UTF-8 comes
//! through whole.

use std::borrow::Cow;

use super::reader::{Malformed, Parsed, Reader};
use crate::mime::{Leaf, MimeNode, Params};

/// How deep multiparts may nest. Mail doesn't come near it; a server that sends more is
/// after the stack.
const MAX_DEPTH: usize = 32;

pub(super) fn body(r: &mut Reader<'_>) -> Parsed<MimeNode> {
    node(r, MAX_DEPTH)
}

fn node(r: &mut Reader<'_>, depth: usize) -> Parsed<MimeNode> {
    let depth = depth.checked_sub(1).ok_or(Malformed)?;
    r.expect(b'(')?;
    let node = if r.peek() == Some(b'(') {
        let mut children = Vec::new();
        loop {
            children.push(node(r, depth)?);
            // The parts follow each other with nothing between them.
            let mut ahead = *r;
            ahead.spaces();
            if ahead.peek() != Some(b'(') {
                break;
            }
            *r = ahead;
        }
        r.space()?;
        MimeNode::Multipart {
            subtype: r.string()?.into_owned(),
            children,
        }
    } else {
        let first = r.string()?.into_owned();
        r.spaces();
        let mut ahead = *r;
        if r.at_string() {
            MimeNode::Leaf(leaf(first, r)?)
        } else if r.peek() == Some(b'(') || ahead.nil() {
            // Gmail describes a broken attached message as a multipart with no parts:
            // `("MIXED" ("BOUNDARY" "x") NIL NIL)`. The parameters tell it from a part
            // that stops after its type.
            MimeNode::Multipart {
                subtype: first,
                children: Vec::new(),
            }
        } else {
            return Err(Malformed);
        }
    };
    // The rest (language, location, extension data) isn't used.
    loop {
        r.spaces();
        if r.eat(b')') {
            return Ok(node);
        }
        r.skip_value()?;
    }
}

/// Parses a single part from its subtype on.
fn leaf(media_type: Vec<u8>, r: &mut Reader<'_>) -> Parsed<Leaf> {
    let subtype = r.string()?.into_owned();
    r.space()?;
    let params = params(r)?;
    r.space()?;
    let content_id = r.nstring()?.map(Cow::into_owned);
    r.space()?;
    // The description.
    r.nstring()?;
    r.space()?;
    // The syntax has no `NIL` here, but iCloud sends it for a part without a
    // Content-Transfer-Encoding header, where RFC 2045 §6.1 says 7bit.
    let encoding = r
        .nstring()?
        .map_or_else(|| b"7BIT".to_vec(), Cow::into_owned);
    r.space()?;
    let size = r.number()?;

    let message =
        media_type.eq_ignore_ascii_case(b"MESSAGE") && subtype.eq_ignore_ascii_case(b"RFC822");
    let mut ahead = *r;
    ahead.spaces();
    match ahead.peek() {
        // An attached message has its envelope, its own structure and its line count
        // here. Its parts aren't fetched by themselves, so the structure is skipped.
        Some(b'(') if message => {
            ahead.skip_value()?;
            ahead.space()?;
            if ahead.peek() != Some(b'(') {
                return Err(Malformed);
            }
            ahead.skip_value()?;
            ahead.space()?;
            ahead.number::<u64>()?;
            *r = ahead;
        }
        // A text part has its line count here.
        Some(byte) if byte.is_ascii_digit() => {
            ahead.number::<u64>()?;
            *r = ahead;
        }
        _ => {}
    }

    // The MD5 comes before the disposition; each may be missing along with all after it.
    let mut ahead = *r;
    if ahead.space().is_ok() && ahead.nstring().is_ok() && ahead.at_boundary() {
        *r = ahead;
    }
    let mut ahead = *r;
    let disposition = match disposition(&mut ahead) {
        Ok(disposition) => {
            *r = ahead;
            disposition
        }
        Err(Malformed) => None,
    };

    Ok(Leaf {
        media_type,
        subtype,
        params,
        content_id,
        encoding,
        size,
        disposition,
    })
}

/// Parses `NIL` or `("attachment" ("filename" "a.pdf"))`, with the space before it.
fn disposition(r: &mut Reader<'_>) -> Parsed<Option<(Vec<u8>, Params)>> {
    r.space()?;
    if r.nil() {
        return Ok(None);
    }
    r.expect(b'(')?;
    let kind = r.string()?.into_owned();
    r.space()?;
    let params = params(r)?;
    r.spaces();
    r.expect(b')')?;
    Ok(Some((kind, params)))
}

/// Parses `NIL` or `("charset" "utf-8" "name" "a.txt")`.
fn params(r: &mut Reader<'_>) -> Parsed<Params> {
    if r.nil() {
        return Ok(Params::new());
    }
    r.list(|r| {
        let name = r.string()?.into_owned();
        r.space()?;
        let value = r.nstring()?.map(Cow::into_owned).unwrap_or_default();
        Ok((name, value))
    })
}
