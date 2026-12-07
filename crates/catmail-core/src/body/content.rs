//! Parsing fetched messages into stored body content, attachments, snippets, and blob-store
//! entries.
//!
//! Shared by on-demand downloads ([`body`](crate::body)), background prefetch, and
//! stale-body rebuilds ([`rebuild`](crate::body::rebuild)); depends only on `Storage`.

use std::collections::HashMap;

use catmail_proto::mime::{self, Content};
use catmail_store::{NewAttachment, NewBody};

use crate::Result;
use crate::engine::storage::Storage;

/// Message payload fetched from IMAP, ready for [`parse`].
pub(crate) enum Fetched {
    Whole(Vec<u8>),
    Parts(Box<Parts>),
}

impl Fetched {
    /// Returns the approximate byte count downloaded from the server.
    pub fn len(&self) -> u64 {
        match self {
            Self::Whole(raw) => raw.len() as u64,
            Self::Parts(parts) => parts
                .text
                .values()
                .chain(parts.headers.values())
                .map(|data| data.len() as u64)
                .sum(),
        }
    }
}

/// Large message fetched piecemeal by MIME section, including headers for parts whose
/// filenames were truncated in `BODYSTRUCTURE`.
pub(crate) struct Parts {
    structure: mime::MimeNode,
    text: HashMap<String, Vec<u8>>,
    headers: HashMap<String, Vec<u8>>,
}

impl Parts {
    pub fn new(
        structure: mime::MimeNode,
        text: HashMap<String, Vec<u8>>,
        headers: HashMap<String, Vec<u8>>,
    ) -> Self {
        Self {
            structure,
            text,
            headers,
        }
    }
}

/// Parses `fetched` into a [`NewBody`], storing the raw message and extracted parts in
/// `storage` (blocking).
pub(crate) fn parse(storage: &Storage, fetched: Fetched) -> Result<NewBody> {
    let (content, raw) = match fetched {
        Fetched::Whole(raw) => (mime::parse_message(&raw), Some(raw)),
        Fetched::Parts(parts) => (parts.structure.content(&parts.text, &parts.headers), None),
    };
    new_body(storage, content, raw.as_deref())
}

/// Persists the raw message and part payloads from `content` in `storage` (blocking).
pub(crate) fn new_body(storage: &Storage, content: Content, raw: Option<&[u8]>) -> Result<NewBody> {
    let raw = raw.map(|raw| storage.put_bytes(raw)).transpose()?;
    let attachments = content
        .parts
        .into_iter()
        .map(|part| {
            let blob = part
                .data
                .as_deref()
                .map(|data| storage.put_bytes(data))
                .transpose()?;
            Ok(NewAttachment {
                section: part.section,
                transfer_encoding: part.transfer_encoding,
                filename: part.filename,
                mime_type: part.mime_type,
                size: part.size,
                content_id: part.content_id,
                inline: part.inline,
                blob,
            })
        })
        .collect::<Result<_>>()?;
    Ok(NewBody {
        text: content.text,
        html: content.html,
        raw,
        snippet: content.snippet,
        attachments,
        version: mime::CONTENT_VERSION,
    })
}
