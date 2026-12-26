//! Local draft storage, composition, attachments, server sync ([`draft_sync`]), and
//! submission to the outbox ([`send`](crate::send)).
//!
//! Address parsing and validation live in [`addresses`], the recipients to suggest in
//! [`address_book`]; reply and forward construction live in [`answer`]; editing a draft
//! another client wrote lives in [`adopt`].

pub(crate) mod address_book;
pub(crate) mod addresses;
pub(crate) mod adopt;
pub(crate) mod answer;
pub(crate) mod draft_sync;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use catmail_proto::mime::{Outgoing, OutgoingAttachment, build_message};
use catmail_store::{DraftReply, DraftSnapshot, NewDraftAttachment};
use catmail_types::{
    AccountId, Address, Answer, Attachment, BlobHash, Draft, DraftAttachment, DraftAttachmentId,
    DraftBody, DraftChanges, DraftContent, DraftId, Event, Forwarding, IdentityId, Message,
    MessageId, NewFile, Quote,
};
use uuid::Uuid;

use crate::engine::storage::Storage;
use crate::engine::{Editing, Engine};
use crate::task::{blocking, lock, now};
use crate::{Error, Result, body, display};
use addresses::{check_address, validate};
use answer::{Own, eml_name, forward_content, forward_subject, reply_content, reply_recipients};

pub(crate) async fn create(
    engine: &Arc<Engine>,
    account: AccountId,
    from: Option<IdentityId>,
    content: DraftContent,
    files: Vec<NewFile>,
) -> Result<Draft> {
    validate(&content)?;
    insert(engine, account, from, content, None, Vec::new(), files).await
}

/// Lock guard returned by [`MailClient::edit_draft`](crate::MailClient::edit_draft)
/// while a draft is open in an editor.
///
/// Prevents non-editor callers from altering the draft's content or attachments until
/// dropped (typically held by the editor window for its lifetime).
#[derive(Debug)]
pub struct EditMark {
    editing: Editing,
    draft: DraftId,
}

impl Drop for EditMark {
    fn drop(&mut self) {
        let mut editing = lock(&self.editing);
        if let Some(count) = editing.get_mut(&self.draft) {
            *count -= 1;
            if *count == 0 {
                editing.remove(&self.draft);
            }
        }
    }
}

/// Acquires an [`EditMark`] and reads the draft inside a write transaction so concurrent
/// changes are serialized either before or after opening.
pub(crate) async fn open(engine: &Arc<Engine>, id: DraftId) -> Result<(EditMark, Draft)> {
    let editing = engine.editing();
    engine
        .write(move |db| {
            let Some(draft) = db.drafts().get(id)? else {
                return Ok(None);
            };
            // Reference-counted so overlapping close/reopen of the same draft works cleanly.
            *lock(&editing).entry(id).or_default() += 1;
            Ok(Some((EditMark { editing, draft: id }, draft)))
        })
        .await?
        .ok_or(Error::DraftNotFound(id))
}

/// Rejects edits or sends while another editor holds `draft` open (unless `editor` matches
/// `draft`), preventing background changes from racing with user edits.
///
/// Must be called inside the mutating write transaction.
pub(crate) fn not_open_elsewhere(
    editing: &Editing,
    draft: DraftId,
    editor: Option<DraftId>,
) -> catmail_store::Result<()> {
    if editor != Some(draft) && lock(editing).contains_key(&draft) {
        return Err(catmail_store::Error::Conflict(format!(
            "draft {draft} is open in the app, where the user is writing it; try again once \
             they close it"
        )));
    }
    Ok(())
}

pub(crate) async fn update(
    engine: &Arc<Engine>,
    id: DraftId,
    changes: DraftChanges,
    editor: Option<DraftId>,
) -> Result<Draft> {
    let editing = engine.editing();
    let (draft, was_in) = engine
        .write(move |db| {
            // Apply partial `changes` against current stored state inside the write lock so
            // untouched fields remain intact.
            let Some(draft) = db.drafts().get(id)? else {
                return Ok(None);
            };
            not_open_elsewhere(&editing, id, editor)?;
            let mut content = draft.content;
            let from = changes.apply(&mut content).unwrap_or(draft.identity);
            validate(&content).map_err(|e| catmail_store::Error::Invalid(invalid_text(e)))?;
            let content = without_nul(content);
            let Some(was_in) = db.drafts().update(id, from, &content, now())? else {
                return Ok(None);
            };
            // Prune unreferenced inline images immediately for non-editor updates; editor
            // sessions keep them until `drop_unshown_images` so undo works.
            if editor.is_none() {
                db.drafts()
                    .remove_images(id, &shown_images(&content), now())?;
            }
            Ok(db.drafts().get(id)?.map(|draft| (draft, was_in)))
        })
        .await?
        .ok_or(Error::DraftNotFound(id))?;
    if was_in != draft.account_id {
        // Draft moved to another account; delete its old server copy on the next upload.
        engine.draft_gone(was_in, id);
        changed(engine, was_in);
    }
    edited(engine, draft.account_id, id);
    Ok(draft)
}

/// Deletes inline images no longer referenced by `id`'s HTML (for example, when closing
/// or sending from an editor).
pub(crate) async fn drop_unshown_images(
    engine: &Arc<Engine>,
    id: DraftId,
    editor: Option<DraftId>,
) -> Result<()> {
    let editing = engine.editing();
    let account = engine
        .write(move |db| {
            let Some(draft) = db.drafts().get(id)? else {
                return Ok(None);
            };
            not_open_elsewhere(&editing, id, editor)?;
            if db.drafts().editable(id)?.is_none() {
                return Ok(None);
            }
            let shown = shown_images(&draft.content);
            let removed = db.drafts().remove_images(id, &shown, now())?;
            Ok(removed.then_some(draft.account_id))
        })
        .await?;
    if let Some(account) = account {
        edited(engine, account, id);
    }
    Ok(())
}

/// Returns all `cid:` image IDs referenced by `content`'s body and quote HTML.
fn shown_images(content: &DraftContent) -> HashSet<String> {
    let quote = content.quote.as_ref().and_then(|q| q.html.as_deref());
    [content.body.html.as_deref(), quote]
        .into_iter()
        .flatten()
        .flat_map(catmail_html::cid_image_ids)
        .collect()
}

/// Deletes draft `id` locally; the next upload pass deletes its server copy. A draft taken
/// from another client's and not changed since only lets go of that one ([`adopt`]).
pub(crate) async fn delete(engine: &Arc<Engine>, id: DraftId) -> Result<()> {
    let account = engine
        .write(move |db| {
            let Some(account) = db.drafts().account_of(id)? else {
                return Ok(None);
            };
            db.drafts().delete(id)?;
            Ok(Some(account))
        })
        .await?
        .ok_or(Error::DraftNotFound(id))?;
    engine.draft_gone(account, id);
    changed(engine, account);
    Ok(())
}

/// Emits [`Event::DraftsChanged`] and wakes background sync immediately.
pub(crate) fn changed(engine: &Engine, account: AccountId) {
    engine.emit(Event::DraftsChanged { account });
    engine.wake(account);
}

/// Emits [`Event::DraftsChanged`] and debounces background sync (see
/// [`Engine::draft_edited`]), waking sync only on the first edit so rapid auto-saves do
/// not re-upload repeatedly.
pub(crate) fn edited(engine: &Engine, account: AccountId, draft: DraftId) {
    engine.emit(Event::DraftsChanged { account });
    if engine.draft_edited(account, draft) {
        engine.wake(account);
    }
}

/// Default attachment size limit before connecting to an SMTP server (matches Gmail/Outlook
/// ~25 MiB raw attachments fitting within Gmail's encoded `SIZE` limit).
const DEFAULT_ATTACHMENTS_SIZE: u64 = 25 * 1024 * 1024;

/// Hard cap on total attachment bytes regardless of server limits because the message is
/// built in memory and uploaded whole to `Drafts`.
const MAX_ATTACHMENTS_SIZE: u64 = 50 * 1024 * 1024;

/// Reserved headroom for message headers, body text, and per-part MIME headers (actual
/// size is still checked when sending).
const MESSAGE_OVERHEAD: u64 = 64 * 1024;

/// Server-announced message size limits from the latest connection (`None` if unknown or
/// unannounced).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SizeLimits {
    /// SMTP `SIZE` extension limit (RFC 1870) for the sending server.
    pub smtp: Option<u64>,
    /// IMAP `APPENDLIMIT` (RFC 7889) for saving to `Drafts` and `Sent`.
    pub append: Option<u64>,
}

impl From<(Option<u64>, Option<u64>)> for SizeLimits {
    /// Converts store-ordered `(smtp, append)` limits.
    fn from((smtp, append): (Option<u64>, Option<u64>)) -> Self {
        Self { smtp, append }
    }
}

/// Resolves the sending identity (`None` uses default) and total attachment byte limit for
/// a new draft on `account`.
fn new_attachments_limit(
    db: &catmail_store::Db<'_>,
    account: AccountId,
    from: Option<IdentityId>,
) -> catmail_store::Result<(IdentityId, u64)> {
    let (identity, limits) = db.drafts().new_size_limits(account, from)?;
    Ok((identity, attachments_limit(limits.into())))
}

/// Computes the raw attachment byte budget from `limits`, accounting for base64 expansion
/// (57 raw bytes per 78-character line).
fn attachments_limit(limits: SizeLimits) -> u64 {
    let room = |message: u64| message.saturating_sub(MESSAGE_OVERHEAD) / 78 * 57;
    let smtp = limits.smtp.map_or(DEFAULT_ATTACHMENTS_SIZE, room);
    let append = limits.append.map_or(u64::MAX, room);
    smtp.min(append).min(MAX_ATTACHMENTS_SIZE)
}

fn attachments_too_large(limit: u64) -> Error {
    Error::InvalidInput(format!(
        "a message's attachments can't add up to more than {}",
        display::size(limit)
    ))
}

/// Copies `file` into the blob store up to `budget` bytes, returning `None` if reading
/// exceeds `budget` (reading one byte past to detect files growing mid-read).
fn copy_within(
    storage: &Storage,
    file: impl std::io::Read,
    budget: u64,
) -> Result<Option<(BlobHash, u64)>> {
    let blob = storage.put(file.take(budget + 1))?;
    // Measure actual stored bytes rather than trusting initial file metadata.
    let size = std::fs::metadata(storage.blob_path(&blob))?.len();
    Ok((size <= budget).then_some((blob, size)))
}

/// Copies `file` into the blob store for a draft with `used` attachment bytes out of
/// `limit` (blocking).
fn copy_file(
    storage: &Storage,
    file: &NewFile,
    used: u64,
    limit: u64,
) -> Result<NewDraftAttachment> {
    match file {
        NewFile::Path(path) => copy_path(storage, path, used, limit),
        NewFile::Content { name, content } => store_content(storage, name, content, used, limit),
    }
}

fn copy_path(storage: &Storage, path: &Path, used: u64, limit: u64) -> Result<NewDraftAttachment> {
    let budget = limit.saturating_sub(used);
    // Check `is_file()` before opening because opening a directory on Windows raises
    // access denied.
    if !std::fs::metadata(path)?.is_file() {
        return Err(Error::InvalidInput(format!(
            "{} is not a file",
            path.display()
        )));
    }
    let filename = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| Error::InvalidInput(format!("{} has no file name", path.display())))?;
    let file = std::fs::File::open(path)?;
    // Reject oversized files early before copying; `copy_within` enforces the exact cap.
    if file.metadata()?.len() > budget {
        return Err(attachments_too_large(limit));
    }
    let (blob, size) =
        copy_within(storage, file, budget)?.ok_or_else(|| attachments_too_large(limit))?;
    Ok(NewDraftAttachment {
        blob,
        mime_type: mime_type_of(&filename),
        filename,
        size,
        content_id: None,
    })
}

fn store_content(
    storage: &Storage,
    name: &str,
    content: &[u8],
    used: u64,
    limit: u64,
) -> Result<NewDraftAttachment> {
    let filename = file_name(name)?;
    let size = content.len() as u64;
    if size > limit.saturating_sub(used) {
        return Err(attachments_too_large(limit));
    }
    Ok(NewDraftAttachment {
        blob: storage.put(content)?,
        mime_type: mime_type_of(&filename),
        filename,
        size,
        content_id: None,
    })
}

/// Validates and trims a raw-bytes attachment filename, requiring it to pass
/// [`safe_filename`](crate::safe_filename) unchanged so the sent name matches what callers
/// provided.
fn file_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || crate::safe_filename(Some(name), "") != name {
        return Err(Error::InvalidInput(format!(
            "`{}` can't be an attachment's name: no directories, characters some systems \
             refuse (`<>:\"|?*`, control and direction characters), dots at either end, or \
             more than 200 bytes",
            name.escape_debug()
        )));
    }
    Ok(name.to_owned())
}

/// Returns `true` if `filename` has an `image/*` MIME type extension (required by
/// [`DraftEditor::attach_image`](crate::DraftEditor::attach_image)).
pub fn named_as_image(filename: &str) -> bool {
    mime_type_of(filename).starts_with("image/")
}

/// Infers a MIME type from `filename`'s extension, falling back to
/// `application/octet-stream`.
fn mime_type_of(filename: &str) -> String {
    mime_guess::from_path(filename)
        .first_or_octet_stream()
        .essence_str()
        .to_owned()
}

/// Staged attachments and resolved identity/size limit for creating a draft.
struct Copied {
    /// Resolved sending identity that determined `limit` (locked in even if the account
    /// default changes concurrently).
    identity: IdentityId,
    /// Total attachment byte budget for `identity`.
    limit: u64,
    attachments: Vec<NewDraftAttachment>,
}

/// Copies `files` into the blob store for a new draft on `account` with `used` bytes
/// already committed (blocking).
fn copy_files(
    storage: &Storage,
    account: AccountId,
    from: Option<IdentityId>,
    mut used: u64,
    files: &[NewFile],
) -> Result<Copied> {
    let (identity, limit) = storage
        .read(|db| {
            if db.accounts().get(account)?.is_none() {
                return Ok(None);
            }
            new_attachments_limit(db, account, from).map(Some)
        })?
        .ok_or_else(|| Error::AccountNotFound(account.to_string()))?;
    // Unlike `attach_file`, no race exists before insert; blobs from a failed file are
    // left for GC.
    let attachments = files
        .iter()
        .map(|file| {
            let attachment = copy_file(storage, file, used, limit).map_err(|e| Error::Attach {
                file: file.describe(),
                error: Box::new(e),
            })?;
            used += attachment.size;
            Ok(attachment)
        })
        .collect::<Result<_>>()?;
    Ok(Copied {
        identity,
        limit,
        attachments,
    })
}

/// Copies `file` into the blob store and attaches it to `draft`, returning the attachment
/// and blob file path.
///
/// When `inline` is true, assigns a fresh `Content-ID` and requires an image filename.
pub(crate) async fn attach_file(
    engine: &Arc<Engine>,
    draft: DraftId,
    file: NewFile,
    editor: Option<DraftId>,
    inline: bool,
) -> Result<(DraftAttachment, PathBuf)> {
    if inline && !named_as_image(&file.name()) {
        return Err(Error::InvalidInput(format!(
            "{} is not an image",
            file.describe()
        )));
    }
    let attachment = blocking({
        let (storage, editing) = (engine.storage(), engine.editing());
        move || {
            // Reject edits before copying potentially large files.
            not_open_elsewhere(&editing, draft, editor)?;
            let (used, limits) = storage
                .read(|db| {
                    // Reject drafts already frozen in the outbox before copying.
                    if db.drafts().editable(draft)?.is_none() {
                        return Ok(None);
                    }
                    let Some((smtp, append)) = db.drafts().size_limits(draft)? else {
                        return Ok(None);
                    };
                    let used = db.drafts().attachments_size(draft)?;
                    Ok(Some((used, SizeLimits::from((smtp, append)))))
                })?
                .ok_or(Error::DraftNotFound(draft))?;
            let limit = attachments_limit(limits);
            let mut new = copy_file(&storage, &file, used, limit)?;
            if inline {
                new.content_id = Some(new_content_id());
            }
            // Any unreferenced blob if the write fails or races is cleaned up by GC.
            storage.write(|db| {
                not_open_elsewhere(&editing, draft, editor)?;
                // Re-check total size inside the write lock against concurrent attaches.
                if db.drafts().attachments_size(draft)? + new.size > limit {
                    return Ok(Err(attachments_too_large(limit)));
                }
                let Some(attachment) = db.drafts().add_attachment(draft, &new, now())? else {
                    return Ok(Ok(None));
                };
                let path = storage.blob_path(&new.blob);
                Ok(Ok(db
                    .drafts()
                    .account_of(draft)?
                    .map(|a| (a, attachment, path))))
            })?
        }
    })
    .await?;
    let (account, attachment, path) = attachment.ok_or(Error::DraftNotFound(draft))?;
    edited(engine, account, draft);
    Ok((attachment, path))
}

/// Removes attachment `id` and returns the updated draft.
pub(crate) async fn remove_attachment(
    engine: &Arc<Engine>,
    id: DraftAttachmentId,
    editor: Option<DraftId>,
) -> Result<Draft> {
    let editing = engine.editing();
    let draft = engine
        .write(move |db| {
            let Some(draft) = db.drafts().remove_attachment(id, now())? else {
                return Ok(None);
            };
            // Returning `Err` rolls back the deletion above.
            not_open_elsewhere(&editing, draft, editor)?;
            db.drafts().get(draft)
        })
        .await?
        .ok_or(Error::DraftAttachmentNotFound(id))?;
    edited(engine, draft.account_id, draft.id);
    Ok(draft)
}

/// Creates a reply draft to `id`, downloading the message body and displayed quote images
/// if needed; see [`MailClient::reply`](crate::MailClient::reply).
pub(crate) async fn reply(
    engine: &Arc<Engine>,
    id: MessageId,
    all: bool,
    from: Option<IdentityId>,
    text: String,
    files: Vec<NewFile>,
) -> Result<Draft> {
    let message = with_body(engine, id).await?;
    let account_id = message.summary.account_id;
    let own = own_addresses(engine, &message).await?;
    let (mut content, written_as) = reply_content(&message, &own, all);
    content.body = DraftBody::plain(text.trim_end());
    let from = from.or(written_as);
    let (from, attachments) = answer_attachments(
        engine,
        &message,
        from,
        Vec::new(),
        files,
        &mut content.quote,
    )
    .await?;
    let mut references = message.references.clone();
    references.extend(message.message_id.clone());
    let reply = DraftReply {
        message: Some(id),
        in_reply_to: message.message_id.clone(),
        references,
    };
    insert(
        engine,
        account_id,
        Some(from),
        content,
        Some(reply),
        attachments,
        Vec::new(),
    )
    .await
}

/// Returns `true` if replying to all adds recipients beyond a normal reply, reading only
/// headers.
pub(crate) async fn can_reply_all(engine: &Arc<Engine>, id: MessageId) -> Result<bool> {
    let message = engine
        .read(move |db| db.messages().headers(id))
        .await?
        .ok_or(Error::MessageNotFound(id))?;
    let own = own_addresses(engine, &message).await?;
    Ok(!reply_recipients(&message, &own, true).cc.is_empty())
}

/// Resolves which addresses on `message` belong to the account so reply logic can exclude
/// them and pick a matching sending identity.
async fn own_addresses(engine: &Arc<Engine>, message: &Message) -> Result<Vec<Own>> {
    let account_id = message.summary.account_id;
    let addresses: Vec<String> = message
        .summary
        .from
        .iter()
        .chain(&message.summary.to)
        .chain(&message.summary.cc)
        .map(|a| a.email.clone())
        .collect();
    engine
        .read(move |db| {
            let Some(account) = db.accounts().get(account_id)? else {
                return Ok(None);
            };
            let mut own = Vec::new();
            for email in addresses {
                // Treat the account's own address as ours even if its identity was removed.
                if let Some(identity) = db.identities().by_email(account_id, &email)? {
                    own.push((Some(identity), email));
                } else if email.eq_ignore_ascii_case(&account.email) {
                    own.push((None, email));
                }
            }
            Ok(Some(own))
        })
        .await?
        .ok_or_else(|| Error::AccountNotFound(account_id.to_string()))
}

/// Creates a forward draft for `id`; see [`MailClient::forward`](crate::MailClient::forward).
pub(crate) async fn forward(
    engine: &Arc<Engine>,
    id: MessageId,
    from: Option<IdentityId>,
    forwarding: Forwarding,
    files: Vec<NewFile>,
) -> Result<Draft> {
    // Validate recipient addresses before downloading anything.
    for address in forwarding.recipients() {
        check_address(&address.email)?;
    }
    if forwarding.as_attachment {
        return forward_attached(engine, id, from, forwarding, files).await;
    }
    let message = with_body(engine, id).await?;
    let theirs: Vec<_> = message.body.iter().flat_map(|b| b.files()).collect();
    // Refresh GC grace periods on existing blobs and batch-fetch missing ones.
    let wanted: Vec<_> = theirs.iter().map(|a| (a.id, said_size(a))).collect();
    let mut blobs = body::attachment_blobs(engine, &wanted).await?;
    let mut originals = Vec::new();
    for original in theirs {
        let (blob, size) = blobs.take(original.id)?;
        originals.push(NewDraftAttachment {
            blob,
            filename: attachment_name(original.filename.as_deref(), "attachment"),
            mime_type: original.mime_type.clone(),
            size,
            content_id: None,
        });
    }
    let Forwarding {
        to, cc, bcc, text, ..
    } = forwarding;
    let mut content = DraftContent {
        to,
        cc,
        bcc,
        body: DraftBody::plain(text.trim_end()),
        ..forward_content(&message)
    };
    let (from, attachments) =
        answer_attachments(engine, &message, from, originals, files, &mut content.quote).await?;
    insert(
        engine,
        message.summary.account_id,
        Some(from),
        content,
        None,
        attachments,
        Vec::new(),
    )
    .await
}

/// Estimates server download bytes needed to construct `answer` ([`reply`] or
/// [`forward`]), returning `0` if already cached locally.
pub(crate) async fn download_size(
    engine: &Arc<Engine>,
    id: MessageId,
    answer: Answer,
) -> Result<u64> {
    let (message, raw) = engine
        .read(move |db| {
            let messages = db.messages();
            let Some(message) = messages.get(id)? else {
                return Ok(None);
            };
            Ok(messages.location(id)?.map(|l| (message, l.raw)))
        })
        .await?
        .ok_or(Error::MessageNotFound(id))?;
    // Approximate uncached message download using server-reported size.
    let whole = message.size.map_or(0, u64::from);
    let Some(body) = &message.body else {
        return Ok(whole);
    };
    let missing = |a: &&Attachment| !a.downloaded;
    Ok(match answer {
        Answer::ForwardAttached if raw.is_some() => 0,
        Answer::ForwardAttached => whole,
        // Sum missing inline images for replies, or all missing attachments for forwards.
        Answer::Reply => body.inline_parts().filter(missing).map(said_size).sum(),
        Answer::Forward => body.attachments.iter().filter(missing).map(said_size).sum(),
    })
}

/// Forwards `id` as an `.eml` attachment ([`Forwarding::as_attachment`]), checking the
/// server-reported message size against the attachment budget before downloading.
async fn forward_attached(
    engine: &Arc<Engine>,
    id: MessageId,
    from: Option<IdentityId>,
    forwarding: Forwarding,
    files: Vec<NewFile>,
) -> Result<Draft> {
    // Only headers are needed since the original body is attached as `.eml`.
    let message = engine
        .read(move |db| db.messages().headers(id))
        .await?
        .ok_or(Error::MessageNotFound(id))?;
    let account = message.summary.account_id;
    // Copy user files first while reserving `said` bytes for the raw `.eml`.
    let said = message.size.map_or(0, u64::from);
    let copied = blocking({
        let storage = engine.storage();
        move || copy_files(&storage, account, from, said, &files)
    })
    .await?;
    let room = |size: u64| {
        let files: u64 = copied.attachments.iter().map(|a| a.size).sum();
        if size + files > copied.limit {
            Err(attachments_too_large(copied.limit))
        } else {
            Ok(())
        }
    };
    room(said)?;
    // Download raw `.eml` (refreshing GC grace period) and re-check against actual size.
    let (blob, size) = body::raw_blob(engine.clone(), id).await?;
    room(size)?;
    let subject = message.summary.subject.as_deref().unwrap_or_default();
    let mut attachments = vec![NewDraftAttachment {
        blob,
        filename: eml_name(subject),
        mime_type: "message/rfc822".into(),
        size,
        content_id: None,
    }];
    attachments.extend(copied.attachments);
    let Forwarding {
        to, cc, bcc, text, ..
    } = forwarding;
    let content = DraftContent {
        subject: forward_subject(subject),
        to,
        cc,
        bcc,
        body: DraftBody::plain(text.trim_end()),
        quote: None,
    };
    insert(
        engine,
        account,
        Some(copied.identity),
        content,
        None,
        attachments,
        Vec::new(),
    )
    .await
}

/// Collects user `files` and displayed quote images for a reply or forward, returning the
/// resolved identity and combined attachments.
///
/// Copies explicit `files` before quote images so user-selected files take priority in
/// the attachment size budget; unreachable or oversized quote images are skipped.
async fn answer_attachments(
    engine: &Arc<Engine>,
    message: &Message,
    from: Option<IdentityId>,
    mut attachments: Vec<NewDraftAttachment>,
    files: Vec<NewFile>,
    quote: &mut Option<Quote>,
) -> Result<(IdentityId, Vec<NewDraftAttachment>)> {
    let account = message.summary.account_id;
    let used = attachments.iter().map(|a| a.size).sum();
    let copied = blocking({
        let storage = engine.storage();
        move || copy_files(&storage, account, from, used, &files)
    })
    .await?;
    let used = used + copied.attachments.iter().map(|a| a.size).sum::<u64>();
    attachments.extend(quoted_images(engine, message, copied.limit, used, quote).await);
    attachments.extend(copied.attachments);
    Ok((copied.identity, attachments))
}

/// Downloads inline images referenced by `quote`'s HTML and rewrites their `Content-ID`s
/// so each draft image has a unique ID, skipping any that fail or exceed `limit`.
async fn quoted_images(
    engine: &Arc<Engine>,
    message: &Message,
    limit: u64,
    mut used: u64,
    quote: &mut Option<Quote>,
) -> Vec<NewDraftAttachment> {
    let Some(html) = quote.as_mut().and_then(|q| q.html.as_mut()) else {
        return Vec::new();
    };
    let shown = catmail_html::cid_image_ids(html);
    let parts: Vec<_> = message
        .body
        .iter()
        .flat_map(|b| b.inline_parts())
        .filter_map(|a| Some((a.content_id.as_ref().filter(|id| shown.contains(*id))?, a)))
        .collect();
    if parts.is_empty() {
        return Vec::new();
    }
    // Skip downloading images whose reported size already exceeds the remaining budget.
    let (mut wanted, mut fetch, mut seen) = (Vec::new(), Vec::new(), HashSet::new());
    let mut said = used;
    for (id, part) in parts {
        let size = said_size(part);
        if said + size > limit || !seen.insert(id) {
            continue;
        }
        said += size;
        wanted.push((id, part));
        fetch.push((part.id, size));
    }
    // Refresh GC grace periods on cached blobs and batch-fetch missing ones.
    let mut blobs = match body::attachment_blobs(engine, &fetch).await {
        Ok(blobs) => blobs,
        Err(e) => {
            tracing::warn!(message = %message.summary.id, "left the quoted images out: {e}");
            return Vec::new();
        }
    };
    if let Some(e) = &blobs.stopped {
        tracing::warn!(message = %message.summary.id,
            "left out the quoted images not here yet: {e}");
    }
    let (mut images, mut renamed) = (Vec::new(), HashMap::new());
    for (id, part) in wanted {
        let (blob, size) = match blobs.parts.remove(&part.id) {
            Some(Ok(found)) => found,
            Some(Err(e)) => {
                tracing::warn!(attachment = %part.id, "left a quoted image out: {e}");
                continue;
            }
            // Skipped because an earlier error halted remaining fetches (`blobs.stopped`).
            None => continue,
        };
        if used + size > limit {
            tracing::info!(attachment = %part.id, "left a quoted image out: too large");
            continue;
        }
        used += size;
        let content_id = new_content_id();
        renamed.insert(id.clone(), content_id.clone());
        images.push(NewDraftAttachment {
            blob,
            filename: attachment_name(part.filename.as_deref(), "image"),
            mime_type: part.mime_type.clone(),
            size,
            content_id: Some(content_id),
        });
    }
    if !renamed.is_empty() {
        *html = catmail_html::rename_cid_images(html, renamed);
    }
    images
}

/// Returns the server-reported attachment size (or `0` if unknown).
fn said_size(attachment: &Attachment) -> u64 {
    attachment.size.map_or(0, u64::from)
}

/// Sanitizes an attachment filename for copying into a draft, stripping NULs and falling
/// back to `fallback` if blank.
fn attachment_name(name: Option<&str>, fallback: &str) -> String {
    name.map(|name| name.replace('\0', ""))
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| fallback.into())
}

/// Returns `id` with its body, downloading it from the server if not yet cached.
async fn with_body(engine: &Arc<Engine>, id: MessageId) -> Result<Message> {
    match engine.read(move |db| db.messages().get(id)).await? {
        Some(message) if message.body.is_some() => Ok(message),
        Some(_) => body::download_message(engine.clone(), id).await,
        None => Err(Error::MessageNotFound(id)),
    }
}

/// Inserts a new draft on `account` with `from` (default identity when `None`),
/// pre-copied `attachments`, and additional `files` in a single write transaction.
async fn insert(
    engine: &Arc<Engine>,
    account: AccountId,
    from: Option<IdentityId>,
    content: DraftContent,
    reply: Option<DraftReply>,
    mut attachments: Vec<NewDraftAttachment>,
    files: Vec<NewFile>,
) -> Result<Draft> {
    let content = without_nul(content);
    let draft = blocking({
        let storage = engine.storage();
        move || {
            let mut from = from;
            if !files.is_empty() {
                let used = attachments.iter().map(|a| a.size).sum();
                let copied = copy_files(&storage, account, from, used, &files)?;
                from = Some(copied.identity);
                attachments.extend(copied.attachments);
            }
            storage.write(|db| {
                if db.accounts().get(account)?.is_none() {
                    return Ok(None);
                }
                let now = now();
                let id = db
                    .drafts()
                    .insert(account, from, &content, reply.as_ref(), now)?;
                for attachment in &attachments {
                    db.drafts().add_attachment(id, attachment, now)?;
                }
                db.drafts().get(id)
            })
        }
    })
    .await?
    .ok_or_else(|| Error::AccountNotFound(account.to_string()))?;
    edited(engine, account, draft.id);
    Ok(draft)
}

/// Generates a random, message-unique `Content-ID` for an inline draft image.
fn new_content_id() -> String {
    format!("{}@catmail", Uuid::new_v4().simple())
}

/// Generates a random `Message-ID` using the sender's domain so no local hostname leaks.
pub(crate) fn new_message_id(email: &str) -> String {
    let domain = email.rsplit_once('@').map_or("localhost", |(_, d)| d);
    format!("{}@{domain}", Uuid::new_v4().simple())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Destination {
    /// Server `Drafts` copy: preserves `Bcc` headers and allows 8-bit MIME for IMAP.
    Drafts,
    /// Outgoing SMTP submission: strips `Bcc` headers (envelope-only) and uses 8-bit MIME
    /// only if the server announced `8BITMIME` (assumed true until checked).
    Smtp,
}

/// Builds raw RFC 5322 bytes for `snapshot` from `from` with `message_id`, reading
/// attachment blobs from `storage` for `destination` (blocking).
pub(crate) fn build(
    storage: &Storage,
    from: &Address,
    snapshot: &DraftSnapshot,
    message_id: &str,
    destination: Destination,
) -> Result<Vec<u8>> {
    let data = snapshot
        .blobs
        .iter()
        .map(|blob| {
            storage
                .blob(blob)?
                .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound).into())
        })
        .collect::<Result<Vec<_>>>()?;
    let draft = &snapshot.draft;
    let (with_bcc, eight_bit) = match destination {
        Destination::Drafts => (true, true),
        Destination::Smtp => {
            let announced = storage.read(|db| {
                let sending = db.identities().sending(draft.account_id, draft.identity)?;
                Ok(sending.and_then(|s| s.smtp))
            })?;
            (false, announced.is_none_or(|a| a.eight_bit_mime))
        }
    };
    build_message(&Outgoing {
        from,
        to: &draft.content.to,
        cc: &draft.content.cc,
        bcc: if with_bcc { &draft.content.bcc } else { &[] },
        subject: &draft.content.subject,
        text: &draft.content.body.text,
        html: draft.content.body.html.as_deref(),
        quote: draft.content.quote.as_ref(),
        message_id,
        in_reply_to: draft.in_reply_to.as_deref(),
        references: &draft.references,
        date: now(),
        attachments: draft
            .attachments
            .iter()
            .zip(&data)
            .map(|(a, data)| OutgoingAttachment {
                filename: &a.filename,
                mime_type: &a.mime_type,
                content_id: a.content_id.as_deref(),
                data,
            })
            .collect(),
        eight_bit,
    })
    .map_err(|e| Error::InvalidInput(e.to_string()))
}

/// Normalizes an optional identity display name by stripping NULs and whitespace, returning
/// `None` if empty (see [`without_nul`]).
pub(crate) fn clean_name(name: Option<&str>) -> Option<String> {
    let name = name?.replace('\0', "");
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// Strips NUL bytes from draft text fields because IMAP literals cannot carry NULs (a
/// quoted `=00` byte would otherwise break every draft `APPEND`).
fn without_nul(mut content: DraftContent) -> DraftContent {
    let strip = |s: &mut String| s.retain(|c| c != '\0');
    strip(&mut content.subject);
    strip(&mut content.body.text);
    if let Some(html) = &mut content.body.html {
        strip(html);
    }
    if let Some(quote) = &mut content.quote {
        quote.head.values_mut().for_each(strip);
        strip(&mut quote.text);
        if let Some(html) = &mut quote.html {
            strip(html);
        }
    }
    for address in content
        .to
        .iter_mut()
        .chain(&mut content.cc)
        .chain(&mut content.bcc)
    {
        if let Some(name) = &mut address.name {
            strip(name);
        }
    }
    content
}

/// Extracts the error message from a [`validate`] failure for returning from a store
/// write closure.
fn invalid_text(e: Error) -> String {
    match e {
        Error::InvalidInput(text) => text,
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemorySecrets;
    use crate::client::fixtures::open_client;

    #[tokio::test]
    async fn a_copy_past_its_budget_is_refused_not_cut_short() {
        let dir = tempfile::tempdir().unwrap();
        let client = open_client(dir.path(), Arc::new(MemorySecrets::default()));
        let storage = client.engine().unwrap().storage();
        assert_eq!(copy_within(&storage, &b"12345"[..], 4).unwrap(), None);
        let (blob, size) = copy_within(&storage, &b"1234"[..], 4).unwrap().unwrap();
        assert_eq!(
            (storage.blob(&blob).unwrap(), size),
            (Some(b"1234".to_vec()), 4)
        );
    }

    #[test]
    fn attachments_fit_what_the_servers_accept_encoded() {
        let limit = |smtp, append| attachments_limit(SizeLimits { smtp, append });
        let encoded = |size: u64| size.div_ceil(57) * 78 + MESSAGE_OVERHEAD;
        assert_eq!(
            limit(None, None),
            DEFAULT_ATTACHMENTS_SIZE,
            "nothing said yet"
        );
        // Gmail's SIZE sits slightly above the default 25 MiB raw cap after base64.
        let gmail = 35_882_577;
        assert!(limit(Some(gmail), None) > DEFAULT_ATTACHMENTS_SIZE - 64 * 1024);
        assert!(encoded(limit(Some(gmail), None)) <= gmail);
        // Larger server limits (Fastmail's 70 MB) clamp at `MAX_ATTACHMENTS_SIZE`.
        let fastmail = limit(Some(70_000_000), None);
        assert!(fastmail > DEFAULT_ATTACHMENTS_SIZE && fastmail <= MAX_ATTACHMENTS_SIZE);
        assert_eq!(limit(Some(u64::MAX), None), MAX_ATTACHMENTS_SIZE);
        // Smaller SMTP limits (Postfix default) and IMAP `APPENDLIMIT` take effect.
        assert!(encoded(limit(Some(10_240_000), None)) <= 10_240_000);
        assert_eq!(
            limit(Some(gmail), Some(1_000_000)),
            limit(Some(1_000_000), None)
        );
        assert_eq!(limit(Some(1000), None), 0);
    }
}
