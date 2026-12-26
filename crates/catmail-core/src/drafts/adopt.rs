//! Editing a draft another client left in the Drafts folder.
//!
//! A local draft is made of the message, which stays where it is: it counts as that draft's
//! copy on the server until the draft changes, so opening a draft and closing it uploads
//! nothing. The first change is uploaded like any other, and the message is deleted after
//! it ([`draft_sync`](super::draft_sync)). The draft refers to the message by its row,
//! never by its `Message-ID`: a version another client saved again is another row, and is
//! never deleted in the original's place (see the `draft_originals` schema).

use std::sync::Arc;

use catmail_proto::mime::{ParsedDraft, Part, parse_draft};
use catmail_store::{DraftReply, DraftSource, NewDraftAttachment};
use catmail_types::{BlobHash, Draft, DraftBody, DraftContent, DraftId, MessageId};

use super::addresses::validate;
use super::{attachments_too_large, changed, new_attachments_limit, without_nul};
use crate::engine::Engine;
use crate::task::{blocking, now};
use crate::{Error, Result, body};

/// A local draft made of a message of the Drafts folder
/// ([`MailClient::import_server_draft`](crate::MailClient::import_server_draft)).
#[derive(Debug, Clone)]
pub struct ImportedDraft {
    pub draft: Draft,
    /// Whether this call made the draft, rather than finding the one the message already
    /// has. One made here and closed untouched is deleted like any other new draft, which
    /// leaves the message as it was.
    pub created: bool,
}

/// What a draft takes of a message another client wrote.
#[derive(Debug, PartialEq, Eq)]
struct Fields {
    /// The address it is written from, to send it as that identity.
    from: Option<String>,
    content: DraftContent,
    reply: Option<DraftReply>,
    parts: Vec<Part>,
}

/// Returns what a draft takes of `parsed`. All of the message's text is the draft's body:
/// what it quotes isn't told apart.
///
/// The plain text of a formatted message is read off its HTML, as the composer does for
/// what is written in it: the editor shows the HTML alone, and a plain-text part saying
/// something else would be sent without ever having been seen.
fn fields(parsed: ParsedDraft) -> Fields {
    let in_reply_to = parsed.in_reply_to.into_iter().next();
    let references = parsed.references;
    // A reply to a message that may not be stored here: only its threading headers are kept.
    let reply = (in_reply_to.is_some() || !references.is_empty()).then_some(DraftReply {
        message: None,
        in_reply_to,
        references,
    });
    Fields {
        from: parsed.from.into_iter().next().map(|a| a.email),
        content: DraftContent {
            subject: parsed.subject,
            to: parsed.to,
            cc: parsed.cc,
            bcc: parsed.bcc,
            body: DraftBody {
                text: match &parsed.content.html {
                    Some(html) => catmail_html::text(html),
                    None => parsed.content.text.unwrap_or_default(),
                },
                html: parsed.content.html,
            },
            quote: None,
        },
        reply,
        parts: parsed.content.parts,
    }
}

/// Returns `part`, whose decoded content is stored as `blob`, as an attachment of a draft.
/// An image the HTML shows keeps its `Content-ID`.
fn attachment(part: &Part, blob: BlobHash, size: u64) -> NewDraftAttachment {
    let content_id = part
        .inline
        .then_some(part.content_id.as_deref())
        .flatten()
        .filter(|id| !id.is_empty() && !id.contains(['\r', '\n', '\0']))
        .map(str::to_owned);
    NewDraftAttachment {
        blob,
        filename: crate::safe_filename(part.filename.as_deref(), "attachment"),
        mime_type: if part.mime_type.contains('/') {
            part.mime_type.clone()
        } else {
            "application/octet-stream".into()
        },
        size,
        content_id,
    }
}

/// Makes a local draft of `message`, a draft another client left in the Drafts folder, or
/// returns the one made of it before. Nothing changes on the server.
///
/// Downloads the message if it isn't stored. The draft keeps its recipients (`Bcc` too),
/// threading headers, formatted body, inline images and attachments. A recipient that
/// isn't written out in full fails the whole import rather than being left out.
pub(crate) async fn import_server_draft(
    engine: &Arc<Engine>,
    message: MessageId,
) -> Result<ImportedDraft> {
    let account = match engine.read(move |db| db.drafts().source(message)).await? {
        DraftSource::Taken(draft) => return imported(engine, draft, false).await,
        DraftSource::FromElsewhere(account) => account,
    };
    // The raw message isn't kept while its attachments are stored.
    let parsed = {
        let raw = body::raw_message(engine.clone(), message).await?;
        parse_draft(&raw)
    }
    .ok_or_else(|| Error::InvalidInput("the server draft couldn't be parsed".into()))?;
    let Fields {
        from,
        content,
        reply,
        parts,
    } = fields(parsed);
    validate(&content)?;
    let content = without_nul(content);
    let (identity, attachments) = blocking({
        let storage = engine.storage();
        move || {
            let from = match from.as_deref() {
                Some(email) => storage.read(|db| db.identities().by_email(account, email))?,
                None => None,
            };
            let (identity, limit) = storage.read(|db| new_attachments_limit(db, account, from))?;
            let mut attachments = Vec::new();
            let mut used = 0u64;
            for part in &parts {
                let Some(data) = part.data.as_deref() else {
                    continue;
                };
                let size = data.len() as u64;
                if used.saturating_add(size) > limit {
                    return Err(attachments_too_large(limit));
                }
                attachments.push(attachment(part, storage.put_bytes(data)?, size));
                used += size;
            }
            Ok((identity, attachments))
        }
    })
    .await?;
    let (draft, created) = engine
        .write(move |db| {
            // Asked for twice at once: the first one made it.
            let account = match db.drafts().source(message)? {
                DraftSource::Taken(draft) => return Ok((draft, false)),
                DraftSource::FromElsewhere(account) => account,
            };
            let now = now();
            let id = db
                .drafts()
                .insert(account, Some(identity), &content, reply.as_ref(), now)?;
            for attachment in &attachments {
                db.drafts().add_attachment(id, attachment, now)?;
            }
            // Last: the draft as it is now is what the message holds.
            db.drafts().adopt(id, message)?;
            Ok((id, true))
        })
        .await?;
    if created {
        // The Drafts list shows the draft in the message's place; there is nothing to upload.
        changed(engine, account);
    }
    imported(engine, draft, created).await
}

async fn imported(engine: &Arc<Engine>, draft: DraftId, created: bool) -> Result<ImportedDraft> {
    let draft = engine
        .read(move |db| db.drafts().get(draft))
        .await?
        .ok_or(Error::DraftNotFound(draft))?;
    Ok(ImportedDraft { draft, created })
}

#[cfg(test)]
mod tests {
    use catmail_types::Address;

    use super::*;

    fn address(email: &str) -> Address {
        Address {
            name: None,
            email: email.into(),
        }
    }

    #[test]
    fn a_draft_takes_the_messages_fields_and_all_its_text() {
        let mut parsed = ParsedDraft {
            from: vec![address("alice@example.com"), address("other@example.com")],
            to: vec![address("bob@example.com")],
            bcc: vec![address("dave@example.com")],
            subject: "From phone".into(),
            ..Default::default()
        };
        parsed.content.text = Some("Something the HTML doesn't say".into());
        parsed.content.html = Some("<p>Hello</p>".into());
        let taken = fields(parsed);
        assert_eq!(taken.from.as_deref(), Some("alice@example.com"));
        assert_eq!(taken.content.subject, "From phone");
        assert_eq!(taken.content.to, [address("bob@example.com")]);
        assert_eq!(taken.content.bcc, [address("dave@example.com")]);
        assert_eq!(taken.content.body.text.trim(), "Hello", "what is shown");
        assert_eq!(taken.content.body.html.as_deref(), Some("<p>Hello</p>"));
        assert_eq!(taken.content.quote, None);
        assert_eq!(taken.reply, None, "not a reply");
    }

    #[test]
    fn a_reply_keeps_its_threading_headers_without_the_message_it_answers() {
        let parsed = ParsedDraft {
            in_reply_to: vec!["parent@x".into(), "ignored@x".into()],
            references: vec!["root@x".into(), "parent@x".into()],
            ..Default::default()
        };
        let reply = fields(parsed).reply.expect("a reply");
        assert_eq!(reply.message, None);
        assert_eq!(reply.in_reply_to.as_deref(), Some("parent@x"));
        assert_eq!(reply.references, ["root@x", "parent@x"]);

        let only_references = ParsedDraft {
            references: vec!["root@x".into()],
            ..Default::default()
        };
        assert!(fields(only_references).reply.is_some());
    }

    #[test]
    fn only_an_image_the_message_shows_keeps_its_content_id() {
        let blob = || BlobHash::parse(&"0".repeat(64)).expect("a hash");
        let shown = Part {
            filename: Some("../logo.png".into()),
            mime_type: "image/png".into(),
            content_id: Some("logo@x".into()),
            inline: true,
            ..Default::default()
        };
        let made = attachment(&shown, blob(), 1);
        assert_eq!(made.content_id.as_deref(), Some("logo@x"));
        assert_eq!(made.mime_type, "image/png");
        assert!(!made.filename.contains('/'), "{}", made.filename);

        let attached = Part {
            inline: false,
            ..shown.clone()
        };
        assert_eq!(attachment(&attached, blob(), 1).content_id, None);
        let broken = Part {
            content_id: Some("a\r\nb".into()),
            mime_type: "octet".into(),
            filename: None,
            ..shown
        };
        let made = attachment(&broken, blob(), 1);
        assert_eq!(made.content_id, None);
        assert_eq!(made.mime_type, "application/octet-stream");
        assert_eq!(made.filename, "attachment");
    }
}
