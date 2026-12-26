//! Synchronization of local drafts to the server's `Drafts` folder.
//!
//! - Modified or unuploaded drafts upload via `APPEND` with `\Draft`, then queue deletion
//!   of the previous server copy (`pending_ops`). Uploading first ensures a copy always
//!   remains on the server; deleting or sending a draft queues deletion of its server
//!   copy.
//! - Every upload commits a fresh `Message-ID` (`draft_uploads`) before `APPEND` so an
//!   interrupted response can be settled on the next pass via `UID SEARCH` without
//!   creating duplicates (which also resolves UIDs on servers without `UIDPLUS`).
//! - A draft taken from another client's ([`adopt`](super::adopt)) isn't uploaded until it
//!   changes: the message it was taken from is its copy. Once the draft has a copy of its
//!   own, or is deleted or sent, that message is deleted as an old copy would be.
//! - Runs under the account's sync permit right before
//!   [`ops::replay_queued`](crate::sync::ops::replay_queued).

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;
use std::time::Duration;

use catmail_proto::imap::{Error as ImapError, Session};
use catmail_store::{DraftOriginal, DraftUpload, OriginalCopy, Touched, UploadDue};
use catmail_types::{AccountId, DraftId, Event, Flags, FolderId, FolderRole};

use crate::engine::Engine;
use crate::task::{backoff, blocking, now};
use crate::{Result, drafts, engine::connection, engine::events};

/// Initial retry delay when background sync retries a draft refused by the server,
/// doubling up to [`MAX_REFUSED_BACKOFF`]; editing the draft or triggering an explicit
/// upload resets backoff immediately.
const FIRST_REFUSED_BACKOFF: Duration = Duration::from_secs(5 * 60);
const MAX_REFUSED_BACKOFF: Duration = Duration::from_secs(6 * 60 * 60);

/// Selects which drafts an upload pass processes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Uploads {
    /// Upload every stale draft (explicit user request).
    All,
    /// Skip drafts edited within
    /// [`draft_upload_delay`](crate::engine::settings::EngineSettings::draft_upload_delay)
    /// (to debounce typing saves) and refused drafts still in backoff.
    Settled,
}

/// Filter snapshot computed at the start of an upload pass.
struct Taken {
    /// Cutoff for retrying refused drafts (`None` uploads all).
    due: Option<UploadDue>,
    held: HashSet<DraftId>,
}

impl Uploads {
    fn taken(self, engine: &Engine, account: AccountId) -> Taken {
        match self {
            Self::All => Taken {
                due: None,
                held: HashSet::new(),
            },
            Self::Settled => Taken {
                due: Some(UploadDue {
                    now: now(),
                    max_wait: MAX_REFUSED_BACKOFF.as_secs() as i64,
                }),
                held: engine.held_drafts(account),
            },
        }
    }
}

/// Draft IDs uploaded or refused across one or more upload passes.
#[derive(Debug, Default)]
pub(crate) struct Uploaded {
    pub saved: BTreeSet<DraftId>,
    /// Drafts still refused after the final pass.
    pub refused: BTreeSet<DraftId>,
}

impl Uploaded {
    fn saved(&mut self, draft: DraftId) {
        self.refused.remove(&draft);
        self.saved.insert(draft);
    }
}

/// Settles unsettled draft uploads, uploads stale drafts matching `uploads`, and lets go
/// of the messages drafts were taken from, recording results in `done` even if a later
/// step fails. Keeps drafts local if no
/// `Drafts` folder exists.
pub(crate) async fn upload(
    engine: &Arc<Engine>,
    session: &mut Session,
    account: AccountId,
    uploads: Uploads,
    done: &mut Uploaded,
) -> Result<()> {
    let taken = uploads.taken(engine, account);
    let due = taken.due;
    if !engine
        .read(move |db| db.drafts().need_upload(account, due))
        .await?
    {
        return Ok(());
    }
    let mut touched = Touched::new();
    let mut changed = false;
    let result = run(
        engine,
        session,
        account,
        taken,
        done,
        &mut touched,
        &mut changed,
    )
    .await;
    // Emit notifications for any partial progress committed before an error.
    if !touched.is_empty() {
        events::replayed(engine, account, &touched);
    }
    if changed {
        engine.emit(Event::DraftsChanged { account });
    }
    result
}

async fn run(
    engine: &Arc<Engine>,
    session: &mut Session,
    account: AccountId,
    taken: Taken,
    done: &mut Uploaded,
    touched: &mut Touched,
    changed: &mut bool,
) -> Result<()> {
    let (unsettled, target) = engine
        .read(move |db| {
            Ok((
                db.drafts().uploads(account)?,
                db.folders().by_role(account, FolderRole::Drafts)?,
            ))
        })
        .await?;
    for upload in unsettled {
        if let Some(settled) = try_settle(engine, session, &upload, None).await? {
            touched.merge(settled);
            *changed = true;
        }
    }
    if let Some((folder, remote_name)) = target {
        let Taken { due, held } = taken;
        let stale = engine
            .read(move |db| db.drafts().stale(account, due))
            .await?;
        for draft in stale.into_iter().filter(|d| !held.contains(d)) {
            match upload_one(engine, session, draft, (folder, &remote_name)).await? {
                Outcome::Uploaded(queued) => {
                    done.saved(draft);
                    touched.merge(queued);
                    *changed = true;
                }
                Outcome::Failed => {
                    done.refused.insert(draft);
                    *changed = true;
                }
                Outcome::Skipped => {}
            }
        }
    }
    // After the uploads: a draft's first copy of its own is what makes its original due.
    let originals = engine
        .read(move |db| db.drafts().originals_due(account))
        .await?;
    for original in originals {
        if let Some(queued) = let_go(engine, session, original).await? {
            touched.merge(queued);
            *changed = true;
        }
    }
    Ok(())
}

/// Lets go of `original`, a message a draft was taken from, queuing its deletion where
/// the Drafts folder still has it. Returns `None` if the server refuses to say where
/// (tried again on the next pass).
async fn let_go(
    engine: &Arc<Engine>,
    session: &mut Session,
    original: DraftOriginal,
) -> Result<Option<Touched>> {
    // On Gmail the message is stored in `All Mail`; what is deleted is its copy in the
    // Drafts label's mailbox, as for a draft uploaded from here (`labels.md`).
    let labelled = match &original.copy {
        OriginalCopy::Labelled {
            remote_name,
            gm_msgid,
            ..
        } => match find_labelled(session, remote_name, *gm_msgid).await {
            Ok(found) => found,
            Err(e) if e.is_refusal() => {
                tracing::warn!(folder = %remote_name, error = %e,
                    "can't tell where the draft another client wrote is");
                return Ok(None);
            }
            Err(e) => return Err(e),
        },
        OriginalCopy::Stored | OriginalCopy::Left => None,
    };
    let touched = engine
        .write(move |db| db.delete_draft_original(&original, labelled, now()))
        .await?;
    Ok(Some(touched))
}

/// Returns the `(UIDVALIDITY, UID)` of the message with `gm_msgid` in the label mailbox
/// `remote_name`, if it is there.
async fn find_labelled(
    session: &mut Session,
    remote_name: &str,
    gm_msgid: u64,
) -> Result<Option<(u32, u32)>> {
    let status = session.examine(remote_name).await?;
    let uids = session.uid_search_gm_msgid(gm_msgid).await?;
    Ok(uids.last().map(|&uid| (status.uidvalidity, uid)))
}

/// Outcome of attempting to upload a single draft.
enum Outcome {
    /// Uploaded to the server; carries folders touched by queuing deletion of the old copy.
    Uploaded(Touched),
    /// Server refused `APPEND` or message build failed; error recorded on the draft.
    Failed,
    /// Draft changed or disappeared concurrently, or settlement deferred to the next pass.
    Skipped,
}

async fn upload_one(
    engine: &Arc<Engine>,
    session: &mut Session,
    draft: DraftId,
    (folder, remote_name): (FolderId, &str),
) -> Result<Outcome> {
    let read = engine
        .read(move |db| connection::draft_sender(db, draft))
        .await?;
    let Some((snapshot, sender)) = read else {
        return Ok(Outcome::Skipped);
    };
    // Assign a unique `Message-ID` matching how sent mail identifies messages.
    let message_id = drafts::new_message_id(&sender.email);
    let (storage, message_id2) = (engine.storage(), message_id.clone());
    let revision = snapshot.revision;
    let built = blocking(move || {
        drafts::build(
            &storage,
            &sender,
            &snapshot,
            &message_id2,
            drafts::Destination::Drafts,
        )
    })
    .await;
    let raw = match built {
        Ok(raw) => raw,
        // Record local build failures (such as a missing blob) per draft so other drafts
        // still upload.
        Err(e) => {
            let error = format!("can't build the message: {e}");
            return failed(engine, draft, revision, None, error).await;
        }
    };
    let remote = remote_name.to_owned();
    let Some(upload) = engine
        .write_durable(move |db| {
            db.drafts()
                .begin_upload(draft, revision, (folder, &remote), &message_id)
        })
        .await?
    else {
        return Ok(Outcome::Skipped);
    };
    let appended = match session
        .append(remote_name, Flags::DRAFT | Flags::SEEN, &raw)
        .await
    {
        Ok(appended) => appended,
        // Command or input refusals store nothing (excluding over-limit alerts, which
        // recover automatically).
        Err(e @ (ImapError::Command { .. } | ImapError::InvalidInput(_))) if !e.is_over_limit() => {
            return failed(engine, draft, revision, Some(upload), e.to_string()).await;
        }
        // Incomplete non-fatal response: message may be on server; settle via `UID SEARCH`.
        Err(e) if !e.is_fatal() => {
            tracing::debug!(%draft, error = %e, "APPEND answer incomplete");
            None
        }
        // Fatal error: leave `upload` unsettled for the next pass to resolve.
        Err(e) => return Err(e.into()),
    };
    Ok(try_settle(engine, session, &upload, appended)
        .await?
        .map_or(Outcome::Skipped, Outcome::Uploaded))
}

/// Records a draft upload failure at `revision` (ending `upload` if started) and sets
/// backoff for background retries.
async fn failed(
    engine: &Arc<Engine>,
    draft: DraftId,
    revision: i64,
    upload: Option<DraftUpload>,
    error: String,
) -> Result<Outcome> {
    tracing::warn!(%draft, %error, "can't upload draft");
    let now = now();
    let retry_at = move |failures| {
        now + backoff(FIRST_REFUSED_BACKOFF, failures, MAX_REFUSED_BACKOFF).as_secs() as i64
    };
    engine
        .write(move |db| match &upload {
            Some(upload) => db.drafts().upload_refused(upload, &error, retry_at),
            None => db.drafts().upload_failed(draft, revision, &error, retry_at),
        })
        .await?;
    Ok(Outcome::Failed)
}

/// Runs [`settle`], returning `None` if the server refuses commands (deferring settlement
/// to the next pass after sync updates folder state).
async fn try_settle(
    engine: &Arc<Engine>,
    session: &mut Session,
    upload: &DraftUpload,
    appended: Option<(u32, u32)>,
) -> Result<Option<Touched>> {
    match settle(engine, session, upload, appended).await {
        Ok(touched) => Ok(Some(touched)),
        Err(e) if e.is_refusal() => {
            tracing::warn!(folder = %upload.remote_name, error = %e,
                "can't tell where an uploaded draft is");
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// Records the server location of an uploaded draft using `appended` `(UIDVALIDITY, UID)`
/// or by searching `upload.remote_name` for `upload.message_id`, returning touched
/// folders.
async fn settle(
    engine: &Arc<Engine>,
    session: &mut Session,
    upload: &DraftUpload,
    appended: Option<(u32, u32)>,
) -> Result<Touched> {
    let (uidvalidity, uids) = match appended {
        Some((uidvalidity, uid)) => (uidvalidity, vec![uid]),
        // Examine the current `Drafts` mailbox and record matching UIDs under its current
        // `UIDVALIDITY`.
        None => {
            let status = session.examine(&upload.remote_name).await?;
            let uids = session.uid_search_message_id(&upload.message_id).await?;
            (status.uidvalidity, uids)
        }
    };
    let upload = upload.clone();
    engine
        .write(move |db| db.settle_draft_upload(&upload, uidvalidity, &uids, now()))
        .await
}
