//! Editing a draft another client left in the Drafts folder.
//!
//! A local draft is made of the message, which stays where it is: it counts as that draft's
//! copy on the server until the draft changes, so opening a draft and closing it uploads
//! nothing. The first change is uploaded like any other, and the message is deleted after
//! it ([`draft_sync`](super::draft_sync)). The draft refers to the message by its row,
//! never by its `Message-ID`: a version another client saved again is another row, and is
//! never deleted in the original's place (see the `draft_originals` schema).
//!
//! The quote a reply ends with is kept apart from the body, as it is in a reply written
//! here: the editor's schema would flatten its tables and colors with the first change.
//!
//! A recipient that isn't written out yet (a draft is saved while it is being typed) is
//! no address the draft could hold. While the draft is as it was taken, it is read from
//! the message for whoever opens the draft ([`unfinished_recipients`]), to put where the
//! user goes on typing it.

use std::sync::Arc;

use catmail_proto::mime::{
    DraftRecipients, ParsedDraft, Part, parse_draft, parse_draft_recipients,
};
use catmail_store::{DraftReply, DraftSource, NewDraftAttachment};
use catmail_types::{
    Address, BlobHash, Draft, DraftBody, DraftContent, DraftId, MessageId, Quote, QuoteHead,
};

use super::addresses::{check_address, format_addresses, parse_addresses};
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

/// The recipients of a message another client wrote that aren't addresses yet, by field,
/// each as the text that stands for it (`bob`, `Bob <bob@>`). A draft holds addresses
/// only, so these aren't part of it: they belong in the field the user types recipients
/// in, after the addresses the draft has
/// ([`MailClient::unfinished_recipients`](crate::MailClient::unfinished_recipients)).
///
/// Each is one entry of such a field ([`split_addresses`](crate::split_addresses)) that
/// doesn't read as a recipient ([`parse_addresses`](crate::parse_addresses)), whatever
/// the other client wrote: it holds nothing that splits, quotes or brackets entries. So
/// it can become one recipient at most, and only by the user changing that entry; a
/// field holding one doesn't read until then, and nothing in it is sent to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Unfinished {
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
}

impl Unfinished {
    pub fn is_empty(&self) -> bool {
        self.to.is_empty() && self.cc.is_empty() && self.bcc.is_empty()
    }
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

/// What splits, quotes or brackets the entries of a recipient field
/// ([`split_addresses`](super::addresses::split_addresses)).
const DELIMITERS: &str = "\"\\<>,;";

/// Returns `text`, which another client wrote where a recipient isn't an address, as one
/// entry of the field recipients are typed in that doesn't read as a recipient
/// ([`parse_addresses`]), or `None` when nothing is left of it.
///
/// One entry, whatever the text holds: without what delimits entries it can't become
/// several, nor quote or bracket the entries beside it. So it can only ever become one
/// recipient, and only by the user changing that entry. A text that is an address already
/// (`"bob@example.com" <>`) keeps the empty brackets, which the user takes away to say
/// that it is one.
fn unfinished_entry(text: &str) -> Option<String> {
    let plain = text.replace(|c: char| c.is_control() || DELIMITERS.contains(c), " ");
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    match parse_addresses(&plain) {
        Err(_) => Some(plain),
        Ok(read) if read.is_empty() => None,
        Ok(_) => Some(format!("{plain} <>")),
    }
}

/// Returns an address mail can't be sent to as such an entry: as it would be written,
/// `Carol <carol@>`, unless the address itself holds what delimits entries.
fn unsendable_entry(address: &Address) -> Option<String> {
    let delimits = |c: char| c.is_control() || DELIMITERS.contains(c);
    let name = address.name.as_deref().unwrap_or_default();
    if address.email.contains(delimits) || name.contains(char::is_control) {
        return unfinished_entry(&format!("{name} {}", address.email));
    }
    Some(format_addresses(std::slice::from_ref(address)))
}

/// Returns the addresses of one field a draft can hold, and the rest as text: what has no
/// address yet, and an address mail can't be sent to (`bob@`). Each of the latter is one
/// entry of a recipient field that doesn't read ([`unfinished_entry`]).
fn recipients(field: DraftRecipients) -> (Vec<Address>, Vec<String>) {
    let (addresses, rest): (Vec<_>, Vec<_>) = field
        .addresses
        .into_iter()
        .partition(|address| check_address(&address.email).is_ok());
    let unfinished = rest
        .iter()
        .filter_map(unsendable_entry)
        .chain(
            field
                .unfinished
                .iter()
                .filter_map(|name| unfinished_entry(name)),
        )
        .collect();
    (addresses, unfinished)
}

/// Returns the addresses a draft holds of the `To`, `Cc` and `Bcc` of a message, and
/// what it doesn't.
fn split(fields: [DraftRecipients; 3]) -> ([Vec<Address>; 3], Unfinished) {
    let [(to, to_rest), (cc, cc_rest), (bcc, bcc_rest)] = fields.map(recipients);
    let unfinished = Unfinished {
        to: to_rest,
        cc: cc_rest,
        bcc: bcc_rest,
    };
    ([to, cc, bcc], unfinished)
}

/// Returns the recipients `draft` doesn't hold: those of the message it was taken from
/// that aren't written out, for as long as the draft is as it was taken. A draft that
/// changed since has a copy of its own, or will, and what the user left in the field then
/// went with it.
///
/// They are read from the message each time, not kept from the import: a draft opened
/// again (after the app went down with its window open, say) would otherwise show the
/// addresses alone, and the first change would replace the message without them.
pub(crate) async fn unfinished_recipients(
    engine: &Arc<Engine>,
    draft: DraftId,
) -> Result<Unfinished> {
    let original = engine
        .read(move |db| db.drafts().unchanged_original(draft))
        .await?;
    let Some(message) = original else {
        return Ok(Unfinished::default());
    };
    let raw = body::raw_message(engine.clone(), message).await?;
    let fields = parse_draft_recipients(&raw)
        .ok_or_else(|| Error::InvalidInput("the server draft couldn't be parsed".into()))?;
    Ok(split(fields).1)
}

/// Returns the body of a draft taken from a message with this `text` and `html`, and the
/// quote kept apart from it.
///
/// The quote a formatted reply ends with, from its attribution line on, is taken out of
/// the body as the other client wrote it ([`QuoteHead::Verbatim`]). Where none is found
/// for certain everything is the body, and so it is in a plain-text message, whose `>`
/// lines the editor keeps.
///
/// The plain text of a formatted message is read off its HTML, as the composer does for
/// what is written in it: the editor shows the HTML alone, and a plain-text part saying
/// something else would be sent without ever having been seen.
fn body_and_quote(
    text: Option<String>,
    html: Option<String>,
    reply: bool,
) -> (DraftBody, Option<Quote>) {
    let Some(html) = html else {
        return (DraftBody::plain(text.unwrap_or_default()), None);
    };
    let formatted = |html: String| DraftBody {
        text: catmail_html::text(&html),
        html: Some(html),
    };
    let Some((written, quote)) = reply
        .then(|| catmail_html::split_trailing_quote(&html))
        .flatten()
    else {
        return (formatted(html), None);
    };
    let body = if written.is_empty() {
        DraftBody::default()
    } else {
        formatted(written)
    };
    let quote = Quote {
        head: QuoteHead::Verbatim,
        text: catmail_html::text(&quote),
        html: Some(quote),
    };
    (body, Some(quote))
}

/// Returns what a draft takes of `parsed`.
fn fields(parsed: ParsedDraft) -> Fields {
    let in_reply_to = parsed.in_reply_to.into_iter().next();
    let references = parsed.references;
    // A reply to a message that may not be stored here: only its threading headers are kept.
    let reply = (in_reply_to.is_some() || !references.is_empty()).then_some(DraftReply {
        message: None,
        in_reply_to,
        references,
    });
    let (body, quote) = body_and_quote(parsed.content.text, parsed.content.html, reply.is_some());
    let ([to, cc, bcc], _) = split([parsed.to, parsed.cc, parsed.bcc]);
    Fields {
        from: parsed.from.into_iter().next().map(|a| a.email),
        content: DraftContent {
            body,
            quote,
            subject: parsed.subject,
            to,
            cc,
            bcc,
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
/// isn't written out in full is not in it ([`unfinished_recipients`]).
pub(crate) async fn import_server_draft(
    engine: &Arc<Engine>,
    message: MessageId,
) -> Result<ImportedDraft> {
    let account = match engine.read(move |db| db.drafts().source(message)).await? {
        DraftSource::Taken(draft) => return imported(engine, draft, false).await,
        DraftSource::FromElsewhere(account) => account,
    };
    let raw = body::raw_message(engine.clone(), message).await?;
    // Reading the message is work in proportion to its size (the MIME parse, sanitizing
    // the HTML, finding the quote), as storing its attachments is: none of it is done on
    // a thread of the runtime.
    let (identity, content, reply, attachments) = blocking({
        let storage = engine.storage();
        move || {
            let parsed = parse_draft(&raw);
            // The raw message isn't kept while its attachments are stored.
            drop(raw);
            let parsed = parsed
                .ok_or_else(|| Error::InvalidInput("the server draft couldn't be parsed".into()))?;
            let Fields {
                from,
                content,
                reply,
                parts,
            } = fields(parsed);
            let content = without_nul(content);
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
            Ok((identity, content, reply, attachments))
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
            to: DraftRecipients {
                addresses: vec![address("bob@example.com")],
                ..Default::default()
            },
            bcc: DraftRecipients {
                addresses: vec![address("dave@example.com")],
                ..Default::default()
            },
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
    fn what_isnt_an_address_yet_is_kept_out_of_the_draft_as_text() {
        let to = DraftRecipients {
            addresses: vec![
                address("bob@example.com"),
                Address {
                    name: Some("Carol".into()),
                    email: "carol@".into(),
                },
            ],
            unfinished: vec!["dave".into()],
        };
        let cc = DraftRecipients {
            addresses: Vec::new(),
            unfinished: vec!["erin\tm".into()],
        };
        let ([to, cc, bcc], unfinished) = split([to, cc, DraftRecipients::default()]);
        assert_eq!(to, [address("bob@example.com")]);
        assert!(cc.is_empty() && bcc.is_empty());
        assert_eq!(
            unfinished,
            Unfinished {
                to: vec!["Carol <carol@>".into(), "dave".into()],
                cc: vec!["erin m".into()],
                bcc: Vec::new(),
            }
        );
    }

    /// Every unfinished recipient is one entry of the field, and doesn't read: whatever
    /// another client wrote, it can become one recipient at most, by the user changing it.
    #[test]
    fn an_unfinished_recipient_is_one_entry_that_doesnt_read() {
        use crate::split_addresses;

        let named = |names: &[&str]| DraftRecipients {
            addresses: vec![address("bob@example.com")],
            unfinished: names.iter().map(|&name| name.to_owned()).collect(),
        };
        let unsendable = |name: Option<&str>, email: &str| DraftRecipients {
            addresses: vec![Address {
                name: name.map(String::from),
                email: email.into(),
            }],
            unfinished: Vec::new(),
        };
        let cases = [
            named(&["gina"]),
            named(&["frank@example.com"]),
            named(&["\"Doe", "Jane\" <jane@example.com>"]),
            named(&["gina <", "hal@example.com"]),
            named(&["a@example.com; b@example.com"]),
            named(&["ivy\\", "jo@example.com"]),
            named(&["frank@example.com, gina"]),
            named(&["Doe, Jane"]),
            unsendable(Some("Carol"), "carol@"),
            unsendable(Some("Doe, \"J\""), "doe@"),
            unsendable(None, "a@example.com,b@example.com"),
            unsendable(Some("K"), "k@example.com> <l@example.com"),
            unsendable(Some("line\nbreak"), "m@"),
        ];
        for case in cases {
            let (held, rest) = recipients(case.clone());
            assert!(
                held.iter().all(|a| a.email == "bob@example.com"),
                "{case:?}"
            );
            assert!(!rest.is_empty(), "{case:?}");
            for entry in &rest {
                assert_eq!(split_addresses(entry).len(), 1, "{case:?}: {entry}");
                assert!(parse_addresses(entry).is_err(), "{case:?}: {entry}");
            }
            // Between two addresses, each is still an entry of its own.
            let field = format!("a@example.com, {}, z@example.com", rest.join(", "));
            assert_eq!(
                split_addresses(&field).len(),
                rest.len() + 2,
                "{case:?}: {field}"
            );
            assert!(parse_addresses(&field).is_err(), "{case:?}: {field}");
        }

        // A name that is an address isn't a recipient until the user says so.
        assert_eq!(
            recipients(named(&["frank@example.com"])).1,
            ["frank@example.com <>"]
        );
        // A name of two is one entry: finishing its end doesn't make the start one.
        let rest = recipients(named(&["frank@example.com, gina"])).1;
        assert_eq!(rest, ["frank@example.com gina"]);
        let finished = format!("carol@example.com, {}@example.org", rest[0]);
        assert!(parse_addresses(&finished).is_err(), "{finished}");
        // Nothing written is nothing.
        assert!(recipients(named(&[" , ", "<>"])).1.is_empty());
    }

    #[test]
    fn the_quote_a_reply_ends_with_is_kept_apart_as_it_was_written() {
        let html = catmail_html::sanitize_html(
            "<div>Thanks</div><div>On 2026-11-02, A wrote:</div>\
             <blockquote><table><tr><td>Old</td></tr></table></blockquote>",
        );
        let (body, quote) = body_and_quote(None, Some(html.clone()), true);
        assert_eq!(body.html.as_deref(), Some("<div>Thanks</div>"));
        assert_eq!(body.text.trim(), "Thanks");
        let quote = quote.expect("a quote");
        assert_eq!(quote.head, QuoteHead::Verbatim);
        let quoted = quote.html.as_deref().unwrap();
        assert!(quoted.starts_with("<div>On 2026-11-02, A wrote:</div>"));
        assert!(quoted.contains("<table>"), "{quoted}");
        assert!(quote.text.contains("A wrote:") && quote.text.contains("Old"));

        // Not a reply: what it ends with is its own.
        let (body, quote) = body_and_quote(None, Some(html.clone()), false);
        assert_eq!((body.html, quote), (Some(html), None));

        // Nothing written yet: the body is empty, not an empty page.
        let unanswered = catmail_html::sanitize_html(
            "<div>On 2026-11-02, A wrote:</div><blockquote>Old</blockquote>",
        );
        let (body, quote) = body_and_quote(None, Some(unanswered), true);
        assert_eq!(body, DraftBody::default());
        assert!(quote.is_some());

        // Plain text stays whole.
        let (body, quote) = body_and_quote(Some("Hi\n> old\n".into()), None, true);
        assert_eq!((body, quote), (DraftBody::plain("Hi\n> old\n"), None));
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
