//! Queues local message changes (flags, moves, deletions) and replays them on the
//! server folder-by-folder.
//!
//! Replay opens each folder with `SELECT` and executes its ops only if `UIDVALIDITY`
//! matches; otherwise they become conflicts just as a sync seeing a new generation
//! produces. Server refusals (`NO`) mark those ops failed and revert them locally, while
//! dropped connections leave them pending. Every op is idempotent (servers ignore missing
//! UIDs), so lost responses can simply be retried.
//!
//! Replay shares the per-account sync permit with sync. Sync runs replay first so folder
//! syncs observe the updated server state, including moves into synced folders. Modified
//! drafts upload right before replay (`draft_sync`) so deleting replaced draft copies
//! runs in the same pass.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use catmail_proto::imap::{CopyUid, Error as ImapError, Session};
use catmail_store::{CopyCheckpoint, Moved, ReplayFolder, ReplayKind, ReplayOp, Touched};
use catmail_types::{
    AccountId, ChangeReport, DeleteMode, Event, Flags, FolderId, MessageId, PendingOp, PendingOpId,
    ReplayCounts, ReplayReport, ReportedError,
};

use crate::drafts::draft_sync::{Uploaded, Uploads};
use crate::engine::Engine;
use crate::engine::connection::with_session;
use crate::engine::status::Activity;
use crate::task::{lock, now};
use crate::{Error, Result, drafts::draft_sync, engine::events};

pub(crate) async fn set_flags(
    engine: Arc<Engine>,
    messages: Vec<MessageId>,
    add: Flags,
    remove: Flags,
) -> Result<ChangeReport> {
    change(&engine, move |db| {
        db.ops().set_flags(&messages, add, remove, now())
    })
    .await
}

pub(crate) async fn move_messages(
    engine: Arc<Engine>,
    messages: Vec<MessageId>,
    shown_in: Option<FolderId>,
    to: FolderId,
) -> Result<ChangeReport> {
    change(&engine, move |db| {
        db.ops().move_messages(&messages, shown_in, to, now())
    })
    .await
}

pub(crate) async fn label_messages(
    engine: Arc<Engine>,
    messages: Vec<MessageId>,
    add: Vec<FolderId>,
    remove: Vec<FolderId>,
) -> Result<ChangeReport> {
    change(&engine, move |db| {
        db.ops().label_messages(&messages, &add, &remove, now())
    })
    .await
}

pub(crate) async fn archive_messages(
    engine: Arc<Engine>,
    messages: Vec<MessageId>,
) -> Result<ChangeReport> {
    change(&engine, move |db| {
        db.ops().archive_messages(&messages, now())
    })
    .await
}

pub(crate) async fn delete_messages(
    engine: Arc<Engine>,
    messages: Vec<MessageId>,
    mode: DeleteMode,
) -> Result<ChangeReport> {
    change(&engine, move |db| {
        db.ops().delete_messages(&messages, mode, now())
    })
    .await
}

pub(crate) async fn empty_folders(
    engine: Arc<Engine>,
    folders: Vec<FolderId>,
) -> Result<ChangeReport> {
    change(&engine, move |db| db.ops().empty_folders(&folders, now())).await
}

/// Applies a local change atomically and emits events for affected accounts.
///
/// Rejects mutations to messages in folders undergoing deletion, as well as adding or
/// removing a deleting label (otherwise folder deletion would destroy moved messages or
/// undo label removal). Viewing a message through another label is unaffected. Checked
/// inside the write transaction so `folders::delete` sees every committed mutation.
pub(crate) async fn change(
    engine: &Arc<Engine>,
    f: impl FnOnce(&catmail_store::Db<'_>) -> catmail_store::Result<Touched> + Send + 'static,
) -> Result<ChangeReport> {
    let (report, ()) = change_with(engine, move |db| Ok((f(db)?, ()))).await?;
    Ok(report)
}

/// Variant of [`change`] that also returns an extra value produced by `f`.
pub(crate) async fn change_with<T: Send + 'static>(
    engine: &Arc<Engine>,
    f: impl FnOnce(&catmail_store::Db<'_>) -> catmail_store::Result<(Touched, T)> + Send + 'static,
) -> Result<(ChangeReport, T)> {
    let deleting = engine.being_deleted();
    let (touched, told) = engine
        .write(move |db| {
            let (touched, told) = f(db)?;
            let deleting = lock(&deleting);
            if touched.folders.iter().any(|(_, f)| deleting.contains(f)) {
                return Err(catmail_store::Error::Conflict(
                    "the folder is being deleted".into(),
                ));
            }
            Ok((touched, told))
        })
        .await?;
    let report = ChangeReport {
        accounts: events::announce(engine, &touched),
        ops: touched.ops,
    };
    Ok((report, told))
}

pub(crate) async fn list(
    engine: Arc<Engine>,
    account: Option<AccountId>,
) -> Result<Vec<PendingOp>> {
    engine.read(move |db| db.ops().list(account)).await
}

pub(crate) async fn dismiss(engine: Arc<Engine>, id: PendingOpId) -> Result<()> {
    let account = engine
        .write(move |db| db.ops().dismiss(id))
        .await?
        .ok_or_else(|| Error::InvalidInput(format!("no operation {id}")))?;
    engine.emit(Event::PendingOpsChanged { account });
    Ok(())
}

pub(crate) async fn dismiss_settled(
    engine: Arc<Engine>,
    account: Option<AccountId>,
) -> Result<Vec<PendingOp>> {
    // Called after missed events while sync may be writing; check read-only first so we
    // only acquire a write transaction when settled ops exist.
    if !engine.read(move |db| db.ops().has_settled(account)).await? {
        return Ok(Vec::new());
    }
    let dismissed = engine
        .write(move |db| db.ops().dismiss_settled(account))
        .await?;
    let accounts: BTreeSet<_> = dismissed.iter().map(|op| op.account_id).collect();
    for account in accounts {
        engine.emit(Event::PendingOpsChanged { account });
    }
    Ok(dismissed)
}

/// Replays queued local changes and modified drafts for `account` on a pooled
/// connection without running a sync. Waits for any active sync to finish. Captures
/// partial progress in the returned report if an error occurs mid-way.
pub(crate) async fn replay_account(
    engine: Arc<Engine>,
    account: AccountId,
) -> Result<ReplayReport> {
    let permit = engine.sync_permit(account).await;
    let run = async {
        let needed = engine
            .read(move |db| {
                Ok(!db.ops().pending_folders(account)?.is_empty()
                    || db.drafts().need_upload(account, None)?)
            })
            .await?;
        let mut report = ReplayReport::default();
        if needed {
            // Safe to retry on a new connection if the pooled session is dead: completed
            // ops are removed and interrupted draft uploads settle first. Accumulate
            // totals across retries in a mutex because `with_session` requires an owned
            // closure.
            let done = Arc::new(Mutex::new(Replayed::default()));
            let replayed = with_session(&engine, account, {
                let (engine, done) = (engine.clone(), done.clone());
                async move |session| {
                    let mut replayed = std::mem::take(&mut *lock(&done));
                    let result =
                        replay_queued(&engine, session, account, Uploads::All, &mut replayed).await;
                    *lock(&done) = replayed;
                    result
                }
            })
            .await;
            engine.report(account, Activity::Sync, &replayed);
            let done = lock(&done);
            report.add(done.counts());
            report.drafts_failed = done.drafts.refused.len() as u32;
            report.error = replayed.err().as_ref().map(ReportedError::from);
        }
        report.pending = engine
            .read(move |db| db.ops().count_pending(account))
            .await?;
        Ok(report)
    };
    permit.run(run).await
}

#[derive(Debug, Default)]
pub(crate) struct Replayed {
    pub drafts: Uploaded,
    /// By folder, `applied` and `failed`.
    pub folders: HashMap<FolderId, ReplayReport>,
}

impl Replayed {
    /// Aggregates draft uploads and per-folder replay counts across the account.
    pub(crate) fn counts(&self) -> ReplayCounts {
        let mut counts = ReplayCounts {
            drafts_uploaded: self.drafts.saved.len() as u32,
            ..ReplayCounts::default()
        };
        for r in self.folders.values() {
            counts.applied += r.applied;
            counts.failed += r.failed;
        }
        counts
    }
}

/// Uploads drafts matching `uploads`, then replays all queued ops for `account` (including
/// deletions of replaced draft copies), adding results into `done`. Caller must hold the
/// sync permit.
pub(crate) async fn replay_queued(
    engine: &Arc<Engine>,
    session: &mut Session,
    account: AccountId,
    uploads: Uploads,
    done: &mut Replayed,
) -> Result<()> {
    draft_sync::upload(engine, session, account, uploads, &mut done.drafts).await?;
    let pending = engine
        .read(move |db| db.ops().pending_folders(account))
        .await?;
    replay(engine, session, account, &pending, &mut done.folders).await
}

/// Replays pending ops across `folders` on `session` one folder at a time, recording
/// per-folder outcomes in `reports` (leaving `pending` unset). Skips folders the server
/// refuses to open so the next sync reconciles them. Caller must hold the sync permit.
async fn replay(
    engine: &Arc<Engine>,
    session: &mut Session,
    account: AccountId,
    folders: &[ReplayFolder],
    reports: &mut HashMap<FolderId, ReplayReport>,
) -> Result<()> {
    let mut touched = Touched::new();
    let mut result = Ok(());
    let mut seen = HashSet::new();
    let mut next = folders.to_vec();
    // Moves can forward in-flight ops, waiting label edits, or chained moves/deletes to
    // the destination folder. Loop until no folder has unseen pending ops left.
    'passes: while !next.is_empty() {
        for folder in next {
            let report = reports.entry(folder.id).or_default();
            match replay_folder(engine, session, &folder, &mut seen, &mut touched, report).await {
                Ok(()) => {}
                Err(e) if e.is_refusal() => {
                    tracing::warn!(folder = %folder.name, error = %e,
                        "can't replay changes in folder");
                }
                Err(e) => {
                    result = Err(e);
                    break 'passes;
                }
            }
        }
        next = match engine
            .read(move |db| db.ops().pending_folders(account))
            .await
        {
            Ok(pending) => pending
                .into_iter()
                .filter(|f| f.ops.iter().any(|&op| !seen.contains(&(f.id, op))))
                .collect(),
            Err(e) => {
                result = Err(e);
                break;
            }
        };
    }
    // Emit events for any batches that committed before a fatal error.
    if !folders.is_empty() {
        events::replayed(engine, account, &touched);
        let sum = |count: fn(&ReplayReport) -> u32| reports.values().map(count).sum::<u32>();
        tracing::info!(%account, applied = sum(|r| r.applied), refused = sum(|r| r.failed),
            error = result.as_ref().err().map(tracing::field::display), "replayed local changes");
    }
    result
}

/// Replays one folder's pending ops on `session`, tracking seen `(folder, op)` pairs,
/// touched folders, and applied/refused counts in `report` (including partial batches
/// settled before a fatal error).
async fn replay_folder(
    engine: &Arc<Engine>,
    session: &mut Session,
    folder: &ReplayFolder,
    seen: &mut HashSet<(FolderId, PendingOpId)>,
    touched: &mut Touched,
    report: &mut ReplayReport,
) -> Result<()> {
    let id = folder.id;
    let mut ops = engine.read(move |db| db.ops().pending(id)).await?;
    seen.extend(ops.iter().flat_map(ReplayOp::settled).map(|op| (id, op.id)));
    if ops.is_empty() {
        return Ok(());
    }
    let status = session.select(&folder.remote_name).await?;
    if ops.iter().any(|op| op.uidvalidity != status.uidvalidity) {
        // Expire stale-generation ops here too, because label mailboxes like Gmail Drafts
        // are never synced directly.
        let uidvalidity = status.uidvalidity;
        touched.merge(
            engine
                .write(move |db| db.ops().end_generation(id, Some(uidvalidity)))
                .await?,
        );
        ops.retain(|op| op.uidvalidity == uidvalidity);
    }
    let mut done = Settle {
        engine,
        folder: id,
        uidvalidity: status.uidvalidity,
        touched,
        report,
    };
    // Resolve any prior interrupted COPY checkpoints first so no duplicate copies remain,
    // regardless of how the user modified the op afterward.
    let checkpointed: Vec<(ReplayOp, CopyCheckpoint)> = ops
        .iter()
        .filter_map(|op| Some((op.clone(), op.copy.clone()?)))
        .collect();
    let ops = if checkpointed.is_empty() {
        ops
    } else {
        if !settle_copies(&mut done, session, folder, checkpointed).await? {
            // Folder UIDVALIDITY changed mid-replay; defer remaining ops to the next sync.
            return Ok(());
        }
        let ops = engine.read(move |db| db.ops().pending(id)).await?;
        seen.extend(ops.iter().flat_map(ReplayOp::settled).map(|op| (id, op.id)));
        ops
    };
    for batch in batches(&ops, engine.settings().tuning.replay_batch) {
        let uids: Vec<u32> = batch.iter().map(|op| op.uid).collect();
        let outcome = match &batch[0].kind {
            ReplayKind::Flags { add, remove } => session
                .uid_store(&uids, *add, *remove)
                .await
                .map(|()| Outcome::Done),
            ReplayKind::Label { name, add, .. } => {
                let label = std::slice::from_ref(name);
                let (add, remove) = if *add {
                    (label, &[][..])
                } else {
                    (&[][..], label)
                };
                session
                    .uid_store_labels(&uids, add, remove)
                    .await
                    .map(|()| Outcome::Done)
            }
            ReplayKind::Delete => session.uid_delete(&uids).await.map(|()| Outcome::Done),
            &ReplayKind::Move {
                to,
                ref remote_name,
            } => {
                if to == id {
                    // Moved back to its source folder before replay; settle locally.
                    Ok(Outcome::Moved(to, None))
                } else if session.can_move() {
                    session
                        .uid_move(&uids, remote_name)
                        .await
                        .map(|copied| Outcome::Moved(to, copied.map(moved)))
                } else {
                    if !copy_move(&mut done, session, folder, batch, to, remote_name).await? {
                        // Folder UIDVALIDITY changed mid-replay; defer remaining ops to sync.
                        return Ok(());
                    }
                    continue;
                }
            }
        };
        done.outcome(batch, outcome).await?;
    }
    Ok(())
}

/// Outcome of replaying a batch of ops on the server.
enum Outcome {
    Done,
    /// Moved to `FolderId`, with optional `COPYUID` mapping if the server returned one.
    Moved(FolderId, Option<Moved>),
    Refused(String),
}

/// Tracks replay progress and persists op outcomes for a single folder.
struct Settle<'a> {
    engine: &'a Arc<Engine>,
    folder: FolderId,
    uidvalidity: u32,
    touched: &'a mut Touched,
    report: &'a mut ReplayReport,
}

impl Settle<'_> {
    /// Persists `outcome`, or records the failed attempt and propagates fatal connection
    /// errors.
    async fn outcome(
        &mut self,
        ops: &[ReplayOp],
        outcome: catmail_proto::imap::Result<Outcome>,
    ) -> Result<()> {
        let outcome = match outcome {
            Ok(outcome) => outcome,
            // Server refused the command, but the connection remains valid.
            Err(e) if !e.is_fatal() => Outcome::Refused(e.to_string()),
            Err(e) => {
                if let Err(record) = self.attempted(ops, &e).await {
                    tracing::warn!(error = %record, "failed to record the attempt");
                }
                return Err(e.into());
            }
        };
        self.settle(ops, outcome).await
    }

    /// Marks `ops` as attempted with `error` so they stay pending for the next replay to
    /// inspect server state.
    async fn attempted(&self, ops: &[ReplayOp], error: &ImapError) -> Result<()> {
        let (ops, error) = (settled(ops), error.to_string());
        self.engine
            .write(move |db| db.ops().attempted(&ops, &error))
            .await
    }

    async fn settle(&mut self, ops: &[ReplayOp], outcome: Outcome) -> Result<()> {
        if ops.is_empty() {
            return Ok(());
        }
        let ops = settled(ops);
        let (id, uidvalidity, n) = (self.folder, self.uidvalidity, ops.len() as u32);
        let changed = match outcome {
            Outcome::Done => {
                self.report.applied += n;
                self.engine.write(move |db| db.ops().applied(&ops)).await?;
                return Ok(());
            }
            Outcome::Moved(to, moved) => {
                self.report.applied += n;
                self.engine
                    .write(move |db| db.ops().moved(id, uidvalidity, to, &ops, moved.as_ref()))
                    .await?
            }
            Outcome::Refused(error) => {
                tracing::warn!(folder = %id, %error, "server refused changes");
                self.report.failed += n;
                self.engine
                    .write(move |db| db.ops().failed(id, &ops, &error))
                    .await?
            }
        };
        self.touched.merge(changed);
        Ok(())
    }
}

/// Returns the ops settled by a batch, including any superseded label ops, oldest first.
fn settled(ops: &[ReplayOp]) -> Vec<ReplayOp> {
    ops.iter().flat_map(ReplayOp::settled).cloned().collect()
}

fn moved(copied: CopyUid) -> Moved {
    Moved {
        uidvalidity: copied.uidvalidity,
        uids: copied.uids.into_iter().collect(),
    }
}

/// Moves messages on servers without `MOVE` by running `COPY` followed by `uid_delete`.
///
/// Saves a durable [`CopyCheckpoint`] (`UIDVALIDITY` and `UIDNEXT` of the target) before
/// `COPY` so a lost connection cannot silently create a second copy on retry; instead,
/// [`settle_copies`] checks the target from that boundary first. Returns `false` if
/// `folder` changed `UIDVALIDITY` mid-operation.
async fn copy_move(
    done: &mut Settle<'_>,
    session: &mut Session,
    folder: &ReplayFolder,
    ops: &[ReplayOp],
    to: FolderId,
    target: &str,
) -> Result<bool> {
    let status = match session.status(target).await {
        Ok(status) => status,
        Err(e) => return done.outcome(ops, Err(e)).await.map(|()| true),
    };
    let (uidvalidity, uidnext) = match (status.uidvalidity, status.uidnext) {
        (Some(uidvalidity), Some(uidnext)) => (uidvalidity, uidnext),
        _ => match copy_boundary(session, target, folder, done.uidvalidity).await {
            Ok(Some(boundary)) => boundary,
            Ok(None) => return Ok(false),
            Err(e) => return done.outcome(ops, Err(e)).await.map(|()| true),
        },
    };
    let checkpoint = CopyCheckpoint {
        folder: to,
        remote_name: Some(target.to_owned()),
        uidvalidity,
        uidnext,
    };
    let (checkpointed, copy_uidvalidity) = (ops.to_vec(), checkpoint.uidvalidity);
    done.engine
        .write_durable(move |db| db.ops().before_copy(&checkpointed, &checkpoint))
        .await?;
    let uids: Vec<u32> = ops.iter().map(|op| op.uid).collect();
    // A refused COPY copies nothing (RFC 3501), so failing these ops leaves no duplicate.
    let copied = match session.uid_copy(&uids, target).await {
        Ok(copied) => copied,
        // Server chunked the batch and failed mid-way: record an attempt so the next
        // replay resolves partial copies from the checkpoint.
        Err(e @ ImapError::Truncated(_)) => return done.attempted(ops, &e).await.map(|()| true),
        Err(e) => return done.outcome(ops, Err(e)).await.map(|()| true),
    };
    // Persist destination UIDs before deleting originals so a dropped delete response
    // still identifies each exact copy.
    if let Some(copied) = copied
        .as_ref()
        .filter(|c| c.uidvalidity == copy_uidvalidity)
    {
        let by_uid: HashMap<u32, u32> = copied.uids.iter().copied().collect();
        let recorded: Vec<(PendingOpId, u32)> = ops
            .iter()
            .filter_map(|op| Some((op.id, *by_uid.get(&op.uid)?)))
            .collect();
        done.engine
            .write_durable(move |db| db.ops().copied(&recorded))
            .await?;
    }
    let outcome = match session.uid_delete(&uids).await {
        Ok(()) => Ok(Outcome::Moved(to, copied.map(moved))),
        // Copy succeeded, delete refused: mark failed so the message shows in both folders.
        Err(e) if !e.is_fatal() => Ok(Outcome::Refused(format!(
            "copied, but the original couldn't be deleted: {e}"
        ))),
        // Copy exists on server; the next replay will resolve it from the checkpoint.
        Err(e) => Err(e),
    };
    done.outcome(ops, outcome).await.map(|()| true)
}

/// Fetches `(uidvalidity, uidnext)` for `target` when `STATUS` omits them (such as on
/// NetEase), falling back to `EXAMINE` and `last_uid + 1`. Sampled right before `COPY`
/// because an older boundary (such as last sync) could misidentify a message copied by
/// another client as our copy. Re-selects `folder` afterward and returns `None` if its
/// `UIDVALIDITY` changed.
async fn copy_boundary(
    session: &mut Session,
    target: &str,
    folder: &ReplayFolder,
    uidvalidity: u32,
) -> catmail_proto::imap::Result<Option<(u32, u32)>> {
    let found = async {
        let opened = session.examine(target).await?;
        let uidnext = match opened.uidnext {
            Some(uidnext) => uidnext,
            None => session
                .last_uid()
                .await?
                .map_or(1, |uid| uid.saturating_add(1)),
        };
        Ok::<_, catmail_proto::imap::Error>((opened.uidvalidity, uidnext))
    }
    .await;
    if let Err(e) = &found
        && e.is_fatal()
    {
        return found.map(Some);
    }
    // Re-select `folder` even after a non-fatal refusal so later ops run in the right mailbox.
    let reopened = session.select(&folder.remote_name).await?;
    if !reopened.same_generation(Some(uidvalidity)) {
        return Ok(None);
    }
    found.map(Some)
}

/// Resolves ops that carry a prior `COPY` checkpoint ([`copy_move`]), regardless of how
/// they were modified since.
///
/// If the copy exists in the target folder, deletes the original and follows the copy
/// (reversing or deleting it if the user moved back or deleted since). If no copy exists,
/// clears the checkpoint so the current op runs normally. If ownership is ambiguous, fails
/// the op safely without deleting the original or duplicating the copy. Returns `false`
/// if `folder` changed `UIDVALIDITY` mid-way.
async fn settle_copies(
    done: &mut Settle<'_>,
    session: &mut Session,
    folder: &ReplayFolder,
    ops: Vec<(ReplayOp, CopyCheckpoint)>,
) -> Result<bool> {
    let all: Vec<ReplayOp> = ops.iter().map(|(op, _)| op.clone()).collect();
    let found = match find_copies(session, folder, done.uidvalidity, ops).await {
        Ok(Some(found)) => found,
        Ok(None) => return Ok(false),
        Err(e) => return done.outcome(&all, Err(e)).await.map(|()| true),
    };
    let absent = found.absent;
    done.engine
        .write(move |db| db.ops().forget_checkpoints(&absent))
        .await?;
    let unknown = "can't tell whether an earlier copy was made: the target folder was rebuilt \
                   or deleted on the server since. The message was left where it was; move it \
                   again if it isn't in the target";
    done.settle(&found.unknown, Outcome::Refused(unknown.into()))
        .await?;
    let lost = "the message was being moved when the connection dropped, and its copy in the \
                target folder can't be told apart from other messages there: check that folder";
    done.settle(&found.lost, Outcome::Refused(lost.into()))
        .await?;
    // Delete originals for messages confirmed copied (or whose original is gone).
    let settled: Vec<ReplayOp> = found
        .copied
        .iter()
        .flat_map(|c| c.ops.iter().cloned())
        .chain(found.gone.values().flatten().cloned())
        .collect();
    let originals: Vec<u32> = settled.iter().map(|op| op.uid).collect();
    if let Err(e) = session.uid_delete(&originals).await {
        return done.outcome(&settled, Err(e)).await.map(|()| true);
    }
    for copied in found.copied {
        done.settle(&copied.ops, Outcome::Moved(copied.into, Some(copied.moved)))
            .await?;
    }
    for (into, ops) in found.gone {
        done.settle(&ops, Outcome::Moved(into, None)).await?;
    }
    Ok(true)
}

/// Copies located in one destination folder.
struct Copied {
    into: FolderId,
    /// Mapping from original UIDs to copied UIDs in `into`.
    moved: Moved,
    ops: Vec<ReplayOp>,
}

/// Classification of checkpointed ops after inspecting target folders.
#[derive(Default)]
struct Copies {
    copied: Vec<Copied>,
    /// No copy found in the target (either never copied or already removed).
    absent: Vec<ReplayOp>,
    /// Original disappeared and either the copy disappeared too or the op is still a
    /// simple move (the next target-folder sync reconciles it). Grouped by target folder.
    gone: BTreeMap<FolderId, Vec<ReplayOp>>,
    /// Original disappeared after the op changed (moved back/elsewhere or deleted), and
    /// no `COPYUID` identifies which message in the target is the copy.
    lost: Vec<ReplayOp>,
    /// Target folder was deleted or changed `UIDVALIDITY` since the checkpoint.
    unknown: Vec<ReplayOp>,
}

/// Checkpointed ops grouped for one target folder.
#[derive(Default)]
struct Target {
    /// Ops with a recorded `COPYUID`: `(op, copy_uid, original_still_present)`.
    recorded: Vec<(ReplayOp, u32, bool)>,
    /// Ops whose original is still present without `COPYUID`, paired with its size.
    present: Vec<(ReplayOp, u32)>,
}

/// Intermediate search state for one target folder before downloading present originals
/// for byte comparison.
struct Searched {
    checkpoint: CopyCheckpoint,
    /// Present originals to match by raw bytes, paired with their sizes.
    present: Vec<(ReplayOp, u32)>,
    /// Arrived messages in the target matching a wanted size: `(uid, size, raw_bytes)`.
    candidates: Vec<(u32, u32, Vec<u8>)>,
    /// Ops already matched by `COPYUID`.
    found: Vec<ReplayOp>,
    /// Map from original UID to matched destination UID.
    uids: HashMap<u32, u32>,
}

/// Searches target folders from each [`CopyCheckpoint`] onward to match copies of
/// interrupted `COPY` moves.
///
/// Uses `COPYUID` directly when recorded; otherwise compares message sizes first and
/// downloads candidate raw bytes to match each original 1:1. If an original disappeared
/// without `COPYUID`, we refuse to guess by headers such as `Message-ID`. Re-selects
/// `folder` before returning, or returns `None` if `folder`'s `UIDVALIDITY` changed.
async fn find_copies(
    session: &mut Session,
    folder: &ReplayFolder,
    uidvalidity: u32,
    ops: Vec<(ReplayOp, CopyCheckpoint)>,
) -> catmail_proto::imap::Result<Option<Copies>> {
    let mut copies = Copies::default();
    let uids: Vec<u32> = ops.iter().map(|(op, _)| op.uid).collect();
    let sizes = session.fetch_sizes(&uids).await?;
    let mut by_target: BTreeMap<CopyCheckpoint, Target> = BTreeMap::new();
    for (op, checkpoint) in ops {
        let size = sizes.get(&op.uid).copied();
        match (op.copy_uid, size) {
            (Some(copy), _) => {
                let target = by_target.entry(checkpoint).or_default();
                target.recorded.push((op, copy, size.is_some()));
            }
            (None, Some(size)) => by_target
                .entry(checkpoint)
                .or_default()
                .present
                .push((op, size)),
            (None, None) => gone_unseen(&mut copies, &checkpoint, op),
        }
    }
    let mut searched = Vec::new();
    for (checkpoint, target) in by_target {
        let unknown = match &checkpoint.remote_name {
            Some(name) => match session.examine(name).await {
                Ok(status) => !status.same_generation(Some(checkpoint.uidvalidity)),
                Err(e) if !e.is_fatal() => true,
                Err(e) => return Err(e),
            },
            None => true,
        };
        if unknown {
            for (op, _, present) in target.recorded {
                if present {
                    copies.unknown.push(op);
                } else {
                    gone_unseen(&mut copies, &checkpoint, op);
                }
            }
            copies
                .unknown
                .extend(target.present.into_iter().map(|(op, _)| op));
            continue;
        }
        let arrived: HashSet<u32> = session
            .uid_search_from(checkpoint.uidnext)
            .await?
            .into_iter()
            .collect();
        let (mut found, mut uids) = (Vec::new(), HashMap::new());
        for (op, copy, present) in target.recorded {
            if arrived.contains(&copy) {
                uids.insert(op.uid, copy);
                found.push(op);
            } else if present {
                // Copy was removed since; treat as if COPY never ran.
                copies.absent.push(op);
            } else {
                copies.gone.entry(checkpoint.folder).or_default().push(op);
            }
        }
        let wanted: HashSet<u32> = target.present.iter().map(|(_, size)| *size).collect();
        let mut candidates = Vec::new();
        if !wanted.is_empty() {
            let claimed: HashSet<u32> = uids.values().copied().collect();
            let unclaimed: Vec<u32> = arrived.difference(&claimed).copied().collect();
            for (uid, size) in session.fetch_sizes(&unclaimed).await? {
                if wanted.contains(&size)
                    && let Some(raw) = session.fetch_raw(uid).await?
                {
                    candidates.push((uid, size, raw));
                }
            }
        }
        searched.push(Searched {
            checkpoint,
            present: target.present,
            candidates,
            found,
            uids,
        });
    }
    let reopened = session.select(&folder.remote_name).await?;
    if !reopened.same_generation(Some(uidvalidity)) {
        return Ok(None);
    }
    for Searched {
        checkpoint,
        present,
        mut candidates,
        mut found,
        mut uids,
    } in searched
    {
        for (op, size) in present {
            // No candidate matches this size, so skip downloading the original.
            if !candidates.iter().any(|(_, s, _)| *s == size) {
                copies.absent.push(op);
                continue;
            }
            let Some(raw) = session.fetch_raw(op.uid).await? else {
                gone_unseen(&mut copies, &checkpoint, op);
                continue;
            };
            match candidates.iter().position(|(_, _, c)| *c == raw) {
                Some(i) => {
                    uids.insert(op.uid, candidates.swap_remove(i).0);
                    found.push(op);
                }
                None => copies.absent.push(op),
            }
        }
        if !found.is_empty() {
            copies.copied.push(Copied {
                into: checkpoint.folder,
                moved: Moved {
                    uidvalidity: checkpoint.uidvalidity,
                    uids,
                },
                ops: found,
            });
        }
    }
    Ok(Some(copies))
}

/// Classifies an op whose original is gone when its copy cannot be inspected. Simple
/// moves resolve on the next target-folder sync, whereas ops edited afterward become
/// `lost` so the user knows an orphan copy may remain.
fn gone_unseen(copies: &mut Copies, checkpoint: &CopyCheckpoint, op: ReplayOp) {
    match op.kind {
        ReplayKind::Move { to, .. } if to == checkpoint.folder => {
            copies.gone.entry(checkpoint.folder).or_default().push(op);
        }
        _ => copies.lost.push(op),
    }
}

/// Splits `ops` into batches sharing the same `ReplayKind`, each capped at `size`.
fn batches(ops: &[ReplayOp], size: usize) -> impl Iterator<Item = &[ReplayOp]> {
    ops.chunk_by(|a, b| a.kind == b.kind)
        .flat_map(move |run| run.chunks(size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batches_follow_the_change_and_size() {
        let op = |id: i64, kind: &ReplayKind| ReplayOp {
            id: PendingOpId(id),
            uidvalidity: 1,
            uid: id as u32,
            kind: kind.clone(),
            copy: None,
            copy_uid: None,
            superseded: Vec::new(),
        };
        let read = ReplayKind::Flags {
            add: Flags::SEEN,
            remove: Flags::empty(),
        };
        let to = |id: i64| ReplayKind::Move {
            to: FolderId(id),
            remote_name: format!("F{id}"),
        };
        let mut ops: Vec<ReplayOp> = (1..=3).map(|id| op(id, &read)).collect();
        ops.push(op(1000, &ReplayKind::Delete));
        ops.push(op(1001, &to(1)));
        ops.push(op(1002, &to(2)));
        let sizes: Vec<usize> = batches(&ops, 2).map(<[ReplayOp]>::len).collect();
        assert_eq!(sizes, [2, 1, 1, 1, 1]);
    }
}
