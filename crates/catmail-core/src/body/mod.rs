//! On-demand download of message bodies and attachments.
//!
//! Download behavior:
//! - Messages up to the whole-message limit ([`EngineTuning`](crate::EngineTuning)) are
//!   fetched whole via `BODY.PEEK[]`, storing the raw `.eml` blob and all attachments
//!   immediately.
//! - Larger messages fetch `BODYSTRUCTURE` plus text parts; individual attachments download
//!   by MIME section when opened.
//! - Folders open read-only via `EXAMINE` (reusing already-open sessions when valid),
//!   bodies use `.PEEK` so server flags never change, and stored `UIDVALIDITY` is checked
//!   before using any UID.
//! - Background prefetch ([`prefetch`]) reuses [`fetch_body`] on its own connection.
//! - Results write only if the message row still exists; because message IDs are never
//!   reused and `UIDVALIDITY` changes delete prior rows, existing rows still match the
//!   original `(folder, UID)`.
//!
//! Submodules: [`content`] (parsing and blob storage), [`filename`] (safe attachment
//! names), [`prefetch`] (background downloads), [`rebuild`] (re-parsing stale bodies),
//! [`images`] (remote HTML images), and [`gc`] (unreferenced blob cleanup).

pub(crate) mod content;
pub(crate) mod filename;
pub(crate) mod gc;
pub(crate) mod images;
pub(crate) mod prefetch;
pub(crate) mod rebuild;

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use catmail_proto::imap::{self, Session};
use catmail_proto::mime;
use catmail_store::{AttachmentSource, MessageLocation};
use catmail_types::{AttachmentId, BlobHash, ErrorKind, Event, Message, MessageId};

use crate::engine::Engine;
use crate::engine::connection::with_session;
use crate::engine::downloading::Claim;
use crate::task::blocking;
use crate::{Error, Result};
use content::{Fetched, Parts};

const GONE: Error = Error::OutOfSync("the message is no longer on the server");
const REBUILT: &str = "the folder was rebuilt on the server (UIDVALIDITY changed)";

/// Returns `true` if `e` indicates the folder's server `UIDVALIDITY` changed (meaning
/// fetches cannot proceed until the folder re-syncs).
pub(crate) fn folder_rebuilt(e: &Error) -> bool {
    matches!(e, Error::OutOfSync(text) if *text == REBUILT)
}

/// Size thresholds (`RFC822.SIZE`) for whole-message download and text-part download on
/// larger messages (parts exceeding `text` appear as attachments instead).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub whole: u32,
    pub text: u32,
}

impl Limits {
    /// Limits applied when the user opens a message.
    fn opened(engine: &Engine) -> Self {
        let limit = engine.settings().tuning.whole_message_limit;
        Self {
            whole: limit,
            text: limit,
        }
    }

    /// Unbounded limits used when downloading the raw `.eml` message.
    const RAW: Self = Self {
        whole: u32::MAX,
        text: u32::MAX,
    };
}

pub(crate) async fn download_message(engine: Arc<Engine>, id: MessageId) -> Result<Message> {
    ensure_downloaded(&engine, id, false).await?;
    engine
        .read(move |db| db.messages().get(id))
        .await?
        .ok_or(Error::MessageNotFound(id))
}

/// Returns decoded attachment bytes, downloading the section from IMAP first if needed.
pub(crate) async fn attachment_content(engine: Arc<Engine>, id: AttachmentId) -> Result<Vec<u8>> {
    let source = attachment_source(&engine, id).await?;
    if let Some(blob) = &source.blob
        && let Some(data) = read_blob(&engine, blob.clone()).await?
    {
        return Ok(data);
    }
    let section = source.section.clone();
    let encoded = on_server(
        &engine,
        source.message.clone(),
        async move |session, location| {
            Ok(session
                .fetch_sections(location.uid, std::slice::from_ref(&section))
                .await?
                .and_then(|mut parts| parts.remove(&section)))
        },
    )
    .await?;
    let (account, folder) = (source.message.account, source.message.folder);
    let data = blocking({
        let storage = engine.storage();
        move || {
            let data = mime::decode_transfer(source.transfer_encoding.as_deref(), &encoded);
            drop(encoded);
            let size = data.len() as u32;
            storage
                .keep(&data, |db, hash| db.attachments().set_blob(id, hash, size))?
                .ok_or(Error::AttachmentNotFound(id))?;
            Ok(data)
        }
    })
    .await?;
    // Emit change so UI updates with the decoded attachment size.
    engine.emit(Event::MessagesChanged { account, folder });
    Ok(data)
}

/// Returns the attachment's blob hash and decoded size, downloading it if needed and
/// refreshing its GC grace period (as `put` does) so a referencing row can follow.
pub(crate) async fn attachment_blob(
    engine: Arc<Engine>,
    id: AttachmentId,
) -> Result<(BlobHash, u64)> {
    if let Some(stored) = stored_blob(&engine, id).await? {
        return Ok(stored);
    }
    attachment_content(engine.clone(), id).await?;
    stored_blob(&engine, id)
        .await?
        .ok_or(Error::AttachmentNotFound(id))
}

/// Maximum total server-reported bytes combined into a single [`attachment_blobs`]
/// `FETCH` batch (larger individual parts are fetched alone).
const BATCH_BYTES: u64 = 16 * 1024 * 1024;

/// Missing attachment queued for batched download.
struct Missing {
    id: AttachmentId,
    size: u64,
    source: AttachmentSource,
}

pub(crate) struct Blobs {
    /// Per-part results (stored blobs or part-specific errors).
    pub parts: HashMap<AttachmentId, Result<(BlobHash, u64)>>,
    /// Account- or connection-wide error ([`account_wide`]) that halted remaining batches.
    pub stopped: Option<Error>,
}

impl Blobs {
    /// Removes and returns the result for `id`, or the halting error if skipped.
    pub fn take(&mut self, id: AttachmentId) -> Result<(BlobHash, u64)> {
        match self.parts.remove(&id) {
            Some(found) => found,
            None => Err(self.stopped.take().unwrap_or(Error::AttachmentNotFound(id))),
        }
    }
}

/// Downloads missing attachment blobs for `parts` (such as inline images and attachments
/// when replying to or forwarding a large message), batching `FETCH`es up to
/// [`BATCH_BYTES`] and refreshing GC grace periods as in [`attachment_blob`].
///
/// If a multi-part `FETCH` is refused or unparsable, retries its parts individually so one
/// bad part does not fail the rest. Account-wide errors halt remaining batches and record
/// the error in [`Blobs::stopped`].
pub(crate) async fn attachment_blobs(
    engine: &Arc<Engine>,
    parts: &[(AttachmentId, u64)],
) -> Result<Blobs> {
    let mut found = HashMap::new();
    let mut missing = Vec::new();
    for &(id, size) in parts {
        if found.contains_key(&id) || missing.iter().any(|m: &Missing| m.id == id) {
            continue;
        }
        let source = match attachment_source(engine, id).await {
            Ok(source) => source,
            Err(e) => {
                found.insert(id, Err(e));
                continue;
            }
        };
        match refreshed(engine, source.blob.clone()).await? {
            Some(stored) => {
                found.insert(id, Ok(stored));
            }
            // Re-fetch blobs missing from disk even if previously recorded.
            None => missing.push(Missing { id, size, source }),
        }
    }
    let mut blobs = Blobs {
        parts: found,
        stopped: None,
    };
    for batch in batches(missing) {
        if let Err(e) = fetch_batch(engine, batch, &mut blobs.parts).await {
            blobs.stopped = Some(e);
            break;
        }
    }
    Ok(blobs)
}

/// Returns `true` if `e` affects the whole account or connection (network failure, rate
/// limit, rejected login, or cancellation) rather than a single part.
fn account_wide(e: &Error) -> bool {
    let kind = e.kind();
    matches!(kind, ErrorKind::Network | ErrorKind::OverLimit)
        || kind.login_rejected()
        || matches!(e, Error::Cancelled)
}

/// Groups `missing` parts by message in order, keeping each batch within [`BATCH_BYTES`].
fn batches(missing: Vec<Missing>) -> Vec<Vec<Missing>> {
    let mut batches: Vec<Vec<Missing>> = Vec::new();
    let mut bytes = 0;
    for part in missing {
        let joins = batches.last().is_some_and(|batch| {
            batch[0].source.message.id == part.source.message.id && bytes + part.size <= BATCH_BYTES
        });
        if joins {
            bytes += part.size;
            batches.last_mut().expect("joins one").push(part);
        } else {
            bytes = part.size;
            batches.push(vec![part]);
        }
    }
    batches
}

/// Fetches a single message's `batch` of parts in one `FETCH`, storing results in `found`
/// and returning any [`account_wide`] failure.
async fn fetch_batch(
    engine: &Arc<Engine>,
    batch: Vec<Missing>,
    found: &mut HashMap<AttachmentId, Result<(BlobHash, u64)>>,
) -> Result<()> {
    let location = batch[0].source.message.clone();
    let (account, folder, uid) = (location.account, location.folder, location.uid);
    let sections: Vec<String> = batch.iter().map(|p| p.source.section.clone()).collect();
    let answer = on_server(engine, location, async move |session, location| {
        match session.fetch_sections(location.uid, &sections).await {
            Ok(Some(parts)) => Ok(Some(Ok(parts))),
            Ok(None) => Ok(None),
            // Treat command refusals and incomplete replies as batch-specific unless the
            // account hit a download limit (which affects every `FETCH`).
            Err(e @ (imap::Error::Command { .. } | imap::Error::Incomplete(_)))
                if !e.is_over_limit() =>
            {
                Ok(Some(Err(e)))
            }
            Err(e) => Err(e.into()),
        }
    })
    .await?;
    let mut parts = match answer {
        Ok(parts) => parts,
        Err(e) if batch.len() == 1 => {
            found.insert(batch[0].id, Err(e.into()));
            return Ok(());
        }
        Err(_) => {
            tracing::warn!(%account, uid, parts = batch.len(),
                "couldn't fetch the parts together; fetching them one at a time");
            for part in batch {
                match attachment_blob(engine.clone(), part.id).await {
                    Err(e) if account_wide(&e) => return Err(e),
                    blob => {
                        found.insert(part.id, blob);
                    }
                }
            }
            return Ok(());
        }
    };
    let done = blocking({
        let storage = engine.storage();
        move || {
            // Decode and store blobs first, then update attachment rows in one write.
            let mut done: Vec<(AttachmentId, Result<(BlobHash, u64)>)> = Vec::new();
            for Missing { id, source, .. } in batch {
                let Some(encoded) = parts.remove(&source.section) else {
                    let left_out = imap::Error::Protocol(format!(
                        "the server sent nothing for part {} of UID {uid}",
                        source.section
                    ));
                    done.push((id, Err(left_out.into())));
                    continue;
                };
                let data = mime::decode_transfer(source.transfer_encoding.as_deref(), &encoded);
                drop(encoded);
                let size = data.len() as u64;
                done.push((id, Ok((storage.put_bytes(&data)?, size))));
            }
            let gone = storage.write(|db| {
                let mut gone = Vec::new();
                for (i, (id, stored)) in done.iter().enumerate() {
                    if let Ok((hash, size)) = stored
                        && !db.attachments().set_blob(*id, hash, *size as u32)?
                    {
                        gone.push(i);
                    }
                }
                Ok(gone)
            })?;
            for i in gone {
                done[i].1 = Err(Error::AttachmentNotFound(done[i].0));
            }
            Ok(done)
        }
    })
    .await?;
    found.extend(done);
    // Emit change so UI updates with decoded attachment sizes.
    engine.emit(Event::MessagesChanged { account, folder });
    Ok(())
}

async fn stored_blob(engine: &Arc<Engine>, id: AttachmentId) -> Result<Option<(BlobHash, u64)>> {
    refreshed(engine, attachment_source(engine, id).await?.blob).await
}

/// Returns `blob` and its size if present on disk, resetting its GC grace period.
async fn refreshed(
    engine: &Arc<Engine>,
    blob: Option<BlobHash>,
) -> Result<Option<(BlobHash, u64)>> {
    let Some(blob) = blob else {
        return Ok(None);
    };
    let storage = engine.storage();
    blocking(move || Ok(storage.refresh(&blob)?.map(|size| (blob, size)))).await
}

/// Returns the raw message's blob hash and size, downloading the whole message first if
/// needed and refreshing its GC grace period as in [`attachment_blob`].
pub(crate) async fn raw_blob(engine: Arc<Engine>, id: MessageId) -> Result<(BlobHash, u64)> {
    // Download whole if not yet downloaded, which also stores the raw blob.
    ensure_downloaded(&engine, id, true).await?;
    let location = locate(&engine, id).await?;
    if let Some(stored) = refreshed(&engine, location.raw.clone()).await? {
        return Ok(stored);
    }
    let (hash, raw) = fetch_raw(&engine, location).await?;
    Ok((hash, raw.len() as u64))
}

/// Returns the raw RFC 5322 message bytes, fetching them if only MIME parts were stored.
pub(crate) async fn raw_message(engine: Arc<Engine>, id: MessageId) -> Result<Vec<u8>> {
    // Download whole if not yet downloaded, which also stores the raw blob.
    ensure_downloaded(&engine, id, true).await?;
    let location = locate(&engine, id).await?;
    if let Some(raw) = &location.raw
        && let Some(data) = read_blob(&engine, raw.clone()).await?
    {
        return Ok(data);
    }
    Ok(fetch_raw(&engine, location).await?.1)
}

/// Downloads and stores the raw `.eml` bytes for a message fetched without them (or whose
/// raw blob disappeared).
async fn fetch_raw(engine: &Arc<Engine>, location: MessageLocation) -> Result<(BlobHash, Vec<u8>)> {
    let (id, account, folder) = (location.id, location.account, location.folder);
    let raw = on_server(engine, location, async move |session, location| {
        Ok(session.fetch_raw(location.uid).await?)
    })
    .await?;
    let stored = blocking({
        let storage = engine.storage();
        move || {
            let hash = storage
                .keep(&raw, |db, hash| db.messages().set_raw(id, hash))?
                .ok_or(Error::MessageNotFound(id))?;
            Ok((hash, raw))
        }
    })
    .await?;
    engine.emit(Event::MessagesChanged { account, folder });
    Ok(stored)
}

/// Runs an on-demand server fetch `op` on `location`'s folder using a pooled connection,
/// cancelling if the account is removed concurrently.
///
/// Acquires the cancellation token after looking up `location` so any account removal
/// already in progress cancels immediately and later removals interrupt the fetch.
async fn on_server<T>(
    engine: &Arc<Engine>,
    location: MessageLocation,
    op: impl AsyncFn(&mut Session, &MessageLocation) -> Result<Option<T>>,
) -> Result<T> {
    let mut cancellation = engine.cancellation(location.account);
    let account = location.account;
    let owned = engine.clone();
    let began = Instant::now();
    tokio::select! {
        result = with_session(engine, account, async move |session| {
            // Log time spent acquiring/logging in a connection, examining, and fetching.
            let connected = began.elapsed();
            let (done, took) = in_folder(&owned, session, &location, &op).await?;
            tracing::info!(%account, folder = %location.remote_name, uid = location.uid,
                ?connected, examine = ?took.examine, fetch = ?took.fetch,
                "fetched from the server");
            Ok(done)
        }) => result,
        () = cancellation.cancelled() => Err(Error::Cancelled),
    }
}

/// Timing breakdown for [`in_folder`] (`examine` is `None` when the folder was already
/// open).
pub(crate) struct Took {
    pub examine: Option<Duration>,
    pub fetch: Duration,
}

/// Runs `op` on `session` with `location`'s folder opened read-only and `UIDVALIDITY`
/// verified (see [`examine`]).
///
/// If `op` returns `None` on an already-open folder, re-opens the folder once in case the
/// session's view predates the message. If `op` still returns `None`, checks
/// `UID SEARCH` and either deletes the vanished local copy or fails with a protocol error.
async fn in_folder<T>(
    engine: &Arc<Engine>,
    session: &mut Session,
    location: &MessageLocation,
    op: &impl AsyncFn(&mut Session, &MessageLocation) -> Result<Option<T>>,
) -> Result<(T, Took)> {
    let account = location.account;
    let mut opened = examine(session, location).await?;
    let mut fetched = Instant::now();
    let mut done = op(session, location).await?;
    if done.is_none() && opened.is_none() {
        tracing::info!(%account, folder = %location.remote_name, uid = location.uid,
            "nothing from the folder as it was open; opening it again");
        opened = Some(reopen(session, location).await?);
        fetched = Instant::now();
        done = op(session, location).await?;
    }
    if let Some(done) = done {
        let took = Took {
            examine: opened,
            fetch: fetched.elapsed(),
        };
        return Ok((done, took));
    }
    // Distinguish an expunged message from a server omitting an existing UID's data.
    if session.uid_search_uids(&[location.uid]).await?.is_empty() {
        forget(engine, location.clone()).await?;
        return Err(GONE);
    }
    Err(imap::Error::Protocol(format!(
        "the server has the message (UID {}) but left it out of its answer",
        location.uid
    ))
    .into())
}

/// Removes the local message row at `location` after confirming it no longer exists on
/// the server.
async fn forget(engine: &Arc<Engine>, location: MessageLocation) -> Result<()> {
    let (account, folder) = (location.account, location.folder);
    let (deleted, labels) = engine
        .write(move |db| {
            let messages = db.messages();
            Ok((messages.delete_gone(&location)?, messages.touched_labels()))
        })
        .await?;
    if deleted {
        // Notify both the location folder and any Gmail labels that showed the message.
        for folder in BTreeSet::from_iter(labels.into_iter().chain([folder])) {
            engine.emit(Event::MessagesChanged { account, folder });
        }
    }
    Ok(())
}

/// Downloads and stores the body of `id` if missing, or rebuilds it if stale.
///
/// When `whole` is true, fetches the entire raw message regardless of size.
async fn ensure_downloaded(engine: &Arc<Engine>, id: MessageId, whole: bool) -> Result<()> {
    // Claim the body ID so concurrent callers wait on the active download instead of
    // fetching twice.
    let (location, _claim) = loop {
        let location = locate(engine, id).await?;
        if location.downloaded {
            if location
                .body_version
                .is_some_and(|v| v < mime::CONTENT_VERSION)
            {
                rebuild::on_open(engine, id).await;
            }
            return Ok(());
        }
        match engine.claim_body(id) {
            Claim::Mine(claimed) => break (location, claimed),
            // Wait for the active download to release its claim, then re-check.
            Claim::Theirs(mut fetched) => {
                let began = Instant::now();
                // Watch channel closes when the holder drops its `Claimed` guard.
                let _ = fetched.changed().await;
                tracing::debug!(account = %location.account, message_id = %id,
                    waited = ?began.elapsed(), "waited for the body fetched already");
            }
        }
    };
    let (account, folder) = (location.account, location.folder);
    let limits = if whole {
        Limits::RAW
    } else {
        Limits::opened(engine)
    };
    let fetched = on_server(engine, location, async move |session, location| {
        fetch(session, location.uid, location.size, limits).await
    })
    .await?;

    let stored = blocking({
        let storage = engine.storage();
        move || {
            let body = content::parse(&storage, fetched)?;
            let labels = storage.write(|db| {
                let messages = db.messages();
                Ok(messages
                    .store_body(id, &body)?
                    .then(|| messages.touched_labels()))
            })?;
            if labels.is_some() {
                return Ok(labels);
            }
            // `store_body` returned false: either another task stored it or the row vanished.
            let location = storage.read(|db| db.messages().location(id))?;
            match location {
                Some(location) if location.downloaded => Ok(None),
                _ => Err(Error::MessageNotFound(id)),
            }
        }
    })
    .await?;
    if let Some(labels) = stored {
        // Emit changes for the folder and Gmail labels because snippets and attachment flags
        // updated.
        for folder in labels.into_iter().chain([folder]) {
            engine.emit(Event::MessagesChanged { account, folder });
        }
    }
    Ok(())
}

/// Fetches a message body on `session` for background prefetch or sync-arrival fetch.
pub(crate) async fn fetch_body(
    engine: &Arc<Engine>,
    session: &mut Session,
    location: &MessageLocation,
    limits: Limits,
) -> Result<(Fetched, Took)> {
    let op = async move |session: &mut Session, location: &MessageLocation| {
        fetch(session, location.uid, location.size, limits).await
    };
    in_folder(engine, session, location, &op).await
}

/// Fetches message `uid` from the folder open on `session` (whole if `<= limits.whole`,
/// else `BODYSTRUCTURE` plus text parts), returning `None` if expunged.
async fn fetch(
    session: &mut Session,
    uid: u32,
    size: Option<u32>,
    limits: Limits,
) -> Result<Option<Fetched>> {
    if size.is_some_and(|size| size > limits.whole) {
        match session.fetch_structure(uid).await {
            Ok(Some(structure)) => {
                let sections = structure.text_sections(limits.text);
                let Some(parts) = session.fetch_sections(uid, &sections).await? else {
                    return Ok(None);
                };
                // Fall back to whole fetch if the server omitted any requested text part.
                if sections.iter().all(|s| parts.contains_key(s)) {
                    let Some(headers) = mime_headers(session, uid, &structure).await? else {
                        return Ok(None);
                    };
                    return Ok(Some(Fetched::Parts(Box::new(Parts::new(
                        structure, parts, headers,
                    )))));
                }
                tracing::warn!(
                    uid,
                    "server left out text parts; fetching the whole message"
                );
            }
            Ok(None) => return Ok(None),
            // Fall back to fetching raw bytes when a server sends malformed `BODYSTRUCTURE`.
            Err(imap::Error::Incomplete(_)) => {
                tracing::warn!(uid, "unparsable BODYSTRUCTURE; fetching the whole message");
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(session.fetch_raw(uid).await?.map(Fetched::Whole))
}

/// Fetches raw MIME headers for parts whose filenames were truncated in `BODYSTRUCTURE`
/// (see [`garbled_sections`](mime::MimeNode::garbled_sections)), returning `None` if
/// expunged.
async fn mime_headers(
    session: &mut Session,
    uid: u32,
    structure: &mime::MimeNode,
) -> Result<Option<HashMap<String, Vec<u8>>>> {
    match session
        .fetch_mime_headers(uid, &structure.garbled_sections())
        .await
    {
        Ok(headers) => Ok(headers),
        // Keep the `BODYSTRUCTURE` names if the server returns malformed MIME headers.
        Err(imap::Error::Incomplete(_)) => {
            tracing::warn!(
                uid,
                "unparsable MIME headers; keeping the names from BODYSTRUCTURE"
            );
            Ok(Some(HashMap::new()))
        }
        Err(e) => Err(e.into()),
    }
}

/// Ensures `location`'s folder is examined with matching `UIDVALIDITY`.
///
/// Reuses an already-examined session (see [`Session::examined`]) when its `UIDVALIDITY`
/// matches and it was opened before `location.uid` arrived (notably Gmail All Mail).
/// Returns the `EXAMINE` duration if the folder had to be opened.
async fn examine(session: &mut Session, location: &MessageLocation) -> Result<Option<Duration>> {
    if session
        .examined(&location.remote_name, location.uid)
        .is_some_and(|open| location.uidvalidity == Some(open))
    {
        return Ok(None);
    }
    Ok(Some(reopen(session, location).await?))
}

/// Runs `EXAMINE` on `location`'s folder, verifies `UIDVALIDITY`, and returns elapsed time.
async fn reopen(session: &mut Session, location: &MessageLocation) -> Result<Duration> {
    let began = Instant::now();
    let status = session.examine(&location.remote_name).await?;
    if !status.same_generation(location.uidvalidity) {
        return Err(Error::OutOfSync(REBUILT));
    }
    Ok(began.elapsed())
}

async fn locate(engine: &Arc<Engine>, id: MessageId) -> Result<MessageLocation> {
    engine
        .read(move |db| db.messages().location(id))
        .await?
        .ok_or(Error::MessageNotFound(id))
}

async fn attachment_source(engine: &Arc<Engine>, id: AttachmentId) -> Result<AttachmentSource> {
    engine
        .read(move |db| db.messages().attachment_source(id))
        .await?
        .ok_or(Error::AttachmentNotFound(id))
}

/// Reads `hash` from the blob store, returning `None` if missing on disk so callers can
/// re-fetch it.
pub(crate) async fn read_blob(engine: &Arc<Engine>, hash: BlobHash) -> Result<Option<Vec<u8>>> {
    let storage = engine.storage();
    blocking(move || {
        let data = storage.blob(&hash)?;
        if data.is_none() {
            tracing::warn!(%hash, "referenced blob is missing; fetching again");
        }
        Ok(data)
    })
    .await
}
