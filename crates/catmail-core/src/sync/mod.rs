//! IMAP folder and message header sync.
//!
//! Each sync uploads modified drafts and replays queued local changes (`ops`) first, then
//! inspects each folder with `EXAMINE`:
//! 1. Check `UIDVALIDITY` and reset the folder if it changed.
//! 2. Diff UIDs to find newly arrived and expunged messages.
//! 3. Refresh flags on known messages (via `CONDSTORE` deltas when supported, or across
//!    bounded windows otherwise).
//! 4. Fetch new message headers newest-first in batches, committing each batch in its own
//!    transaction so interrupted syncs resume cleanly.
//! 5. Advance the sync cursor (`UIDNEXT`, `HIGHESTMODSEQ`) only once the folder matches
//!    the `EXAMINE` snapshot.
//!
//! On Gmail, only All Mail, Trash, and Spam store messages while other mailboxes act as
//! labels (`docs/architecture/labels.md`). Syncing all three locations together moves rows
//! (and bodies) when a message changes location instead of deleting and re-fetching them,
//! and deletes vanished messages only after all three locations finish syncing.
//!
//! Sibling modules cover queued local ops and replay ([`ops`]), background sync workers
//! ([`watch`]), and immediate server folder mutations ([`folders`]).

pub(crate) mod folders;
pub(crate) mod ops;
mod rules;
pub(crate) mod watch;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use catmail_proto::imap::{
    ChangedFlags, FetchedMessage, Items, ListedMailbox, MailboxStatus, Session,
};
use catmail_store::{Db, FolderSyncState, NewMessage, Reconciled, RemoteFolder, RulesRun};
use catmail_types::{
    AccountId, AccountMode, Event, Folder, FolderId, FolderKind, FolderRole, FolderSyncReport,
    ReplayCounts, ReplayReport, SyncReport,
};

use crate::drafts::draft_sync::Uploads;
use crate::engine::Engine;
use crate::engine::connection::with_session;
use crate::engine::status::Activity;
use crate::task::{lock, now};
use crate::{Error, Result, body::prefetch, engine::connection, engine::events};

pub(crate) async fn sync_account(engine: Arc<Engine>, account_id: AccountId) -> Result<SyncReport> {
    let began = Instant::now();
    // `run` acquires the sync permit folder-by-folder.
    let result = engine
        .cancellation(account_id)
        .run(async {
            let mut session = connection::connect(&engine, account_id).await?;
            let mut report = run(&engine, &mut session, account_id, Uploads::All).await?;
            // Replay rule actions before this one-shot sync returns, since no background
            // worker may be running afterward.
            if report.folders.iter().any(|f| f.sorted > 0) {
                let permit = engine.sync_permit(account_id).await;
                let mut replayed = ops::Replayed::default();
                let replay = ops::replay_queued(
                    &engine,
                    &mut session,
                    account_id,
                    Uploads::Settled,
                    &mut replayed,
                );
                let result = permit.run(replay).await;
                // Merge partial replay counts even on error because refused ops already
                // reverted and committed.
                add_replayed(&engine, &mut report, replayed.folders).await?;
                result?;
            }
            session.logout().await;
            Ok(report)
        })
        .await;
    engine.report(account_id, Activity::SyncBegun(began), &result);
    result
}

/// Adds post-sync op replay counts into `report`. Skips draft upload failures, which were
/// already counted before folders synced.
async fn add_replayed(
    engine: &Arc<Engine>,
    report: &mut SyncReport,
    replayed: HashMap<FolderId, ReplayReport>,
) -> Result<()> {
    for (id, replayed) in replayed {
        let at = report.folders.iter().position(|f| f.folder == id);
        let folder = match at {
            Some(at) => &mut report.folders[at],
            None => {
                let state = engine.read(move |db| db.folders().sync_state(id)).await?;
                let name = state.map(|f| f.name).unwrap_or_default();
                report.folders.push(FolderSyncReport::new(id, name));
                report.folders.last_mut().expect("just pushed")
            }
        };
        folder.ops_applied += replayed.applied;
        folder.ops_failed += replayed.failed;
    }
    Ok(())
}

/// Replays queued local ops and settled drafts, syncs `folder` if it is selectable and
/// older than `max_age`, and replays any ops created by rules on arriving mail.
///
/// Returns `None` if the folder is fresh or non-selectable, or if the account waits out a
/// rejected login or download limit ([`Engine::waits_out`]), which opening a folder must
/// not try early. On Gmail, syncs all three message locations and aggregates label reports
/// across them. Only syncs that reach the server update account status.
pub(crate) async fn sync_one(
    engine: Arc<Engine>,
    folder: FolderId,
    max_age: Duration,
) -> Result<Option<FolderSyncReport>> {
    let synced = sync_one_replayed(engine, folder, Some(max_age)).await?;
    Ok(synced.map(|(report, _)| report))
}

/// Variant of [`sync_one`] that also returns total account-wide replay counts
/// ([`ReplayCounts`]), since replay flushes every folder's pending ops, not only `folder`.
/// With no `max_age`, syncs however fresh the folder is and even if the account waits out a
/// failure, for what the user asked for explicitly.
pub(crate) async fn sync_one_replayed(
    engine: Arc<Engine>,
    folder: FolderId,
    max_age: Option<Duration>,
) -> Result<Option<(FolderSyncReport, ReplayCounts)>> {
    let account = engine
        .read(move |db| db.folders().account_of(folder))
        .await?
        .ok_or(Error::FolderNotFound(folder))?;
    let permit = engine.sync_permit(account).await;
    permit
        .run(async {
            let (current, mode, locations) = engine
                .read(move |db| {
                    let folders = db.folders();
                    let mode = db.accounts().get(account)?.and_then(|a| a.mode);
                    Ok((folders.get(folder)?, mode, folders.location_ids(account)?))
                })
                .await?;
            let current = current.ok_or(Error::FolderNotFound(folder))?;
            if !current.selectable {
                return Ok(None);
            }
            let gmail = mode == Some(AccountMode::Gmail);
            // Check under the permit because a concurrent sync may have just finished the
            // folder, or failed in a way to wait out: several folders opened at once would
            // otherwise each log in again. Timestamps live in memory only so opening after
            // restart syncs once; on Gmail, a folder's freshness depends on all three
            // locations.
            if let Some(max_age) = max_age {
                let fresh = |id| {
                    engine
                        .folder_synced(account, id)
                        .is_some_and(|t| t.elapsed() < max_age)
                };
                if engine.waits_out(account)
                    || (gmail && locations.iter().copied().all(fresh))
                    || (!gmail && fresh(folder))
                {
                    return Ok(None);
                }
            }
            // Safe to retry on a new connection if the pooled session is dead: completed
            // ops are already removed and sync resumes from stored batches. Accumulate
            // counts across retries because failed ops already committed and won't repeat.
            let total = Arc::new(Mutex::new(ReplayCounts::default()));
            let synced = with_session(&engine, account, {
                let (engine, total) = (engine.clone(), total.clone());
                async move |session| {
                    // Replay local changes first, matching full sync.
                    let mut replayed = ops::Replayed::default();
                    let result = ops::replay_queued(
                        &engine,
                        session,
                        account,
                        Uploads::Settled,
                        &mut replayed,
                    )
                    .await;
                    lock(&total).add(replayed.counts());
                    result?;
                    // Track whether rules sorted mail in any synced location (on Gmail,
                    // rules sort in All Mail even when another location is inspected).
                    let (mut report, sorted) = if gmail {
                        let reports = sync_locations(
                            &engine,
                            session,
                            account,
                            &locations,
                            &replayed.folders,
                        )
                        .await?;
                        let sorted = reports.iter().any(|r| r.sorted > 0);
                        (report_on(&current, reports), sorted)
                    } else {
                        let state = engine
                            .read(move |db| db.folders().sync_state(folder))
                            .await?
                            .ok_or(Error::FolderNotFound(folder))?;
                        let replayed = replayed.folders.get(&folder);
                        let mut unit = Unit::new(AccountMode::Standard);
                        let report =
                            sync_reported(&engine, session, account, &state, replayed, &mut unit)
                                .await?;
                        let sorted = report.sorted > 0;
                        (report, sorted)
                    };
                    // Replay rule actions right away so one-shot clients see them on the
                    // server before returning. Add them to this folder's report.
                    if sorted {
                        let mut replayed = ops::Replayed::default();
                        let result = ops::replay_queued(
                            &engine,
                            session,
                            account,
                            Uploads::Settled,
                            &mut replayed,
                        )
                        .await;
                        let counts = replayed.counts();
                        report.ops_applied += counts.applied;
                        report.ops_failed += counts.failed;
                        lock(&total).add(counts);
                        result?;
                    }
                    Ok(report)
                }
            })
            .await;
            engine.report(account, Activity::Sync, &synced);
            let total = *lock(&total);
            synced.map(|report| Some((report, total)))
        })
        .await
}

/// Syncs every folder of `account_id` on `session`, first uploading drafts (per
/// `uploads`) and replaying queued ops.
///
/// Must be called without holding the sync permit: this acquires the permit folder by
/// folder so user-triggered folder syncs can interleave instead of waiting for all
/// folders, and skips folders already completed by an interleaving sync.
pub(crate) async fn run(
    engine: &Arc<Engine>,
    session: &mut Session,
    account_id: AccountId,
    uploads: Uploads,
) -> Result<SyncReport> {
    let permit = engine.sync_permit(account_id).await;
    let (full_sync, replayed, ids, mode) = permit
        .run(async {
            // Begin under the permit so folders completed later belong to this or a newer
            // server view, whereas earlier completions may predate the request.
            let full_sync = engine.begin_full_sync(account_id);
            let mode =
                store_folders(engine, session, account_id, |_| Ok(Reconciled::default())).await?;

            // Replay local changes first so sync observes the updated server state.
            let mut replayed = ops::Replayed::default();
            ops::replay_queued(engine, session, account_id, uploads, &mut replayed).await?;
            // Collect folder IDs only; reload each folder's sync state right before syncing it.
            let ids = engine
                .read(move |db| db.folders().location_ids(account_id))
                .await?;
            Ok((full_sync, replayed, ids, mode))
        })
        .await?;
    let start = full_sync.began();

    let mut report = SyncReport {
        account: account_id,
        folders: Vec::new(),
        drafts_failed: replayed.drafts.refused.len() as u32,
    };
    let mut replayed = replayed.folders;
    let mut unit = Unit::new(mode);
    for &id in &ids {
        let replayed = replayed.remove(&id);
        let permit = engine.sync_permit(account_id).await;
        let folder_report = permit
            .run(async {
                // Reload state here because an interleaving sync may have synced the
                // folder, reset its UIDVALIDITY, or deleted it.
                let current = engine.read(move |db| db.folders().sync_state(id)).await?;
                let Some(current) = current.filter(|f| f.selectable) else {
                    return Ok(None);
                };
                if engine
                    .folder_synced(account_id, id)
                    .is_some_and(|t| t > start)
                {
                    return Ok(Some(replay_report(&current, replayed.as_ref())));
                }
                let replayed = replayed.as_ref();
                sync_reported(engine, session, account_id, &current, replayed, &mut unit)
                    .await
                    .map(Some)
            })
            .await?;
        report.folders.extend(folder_report);
    }
    if !unit.vanished.is_empty() {
        let permit = engine.sync_permit(account_id).await;
        let finished = finish(
            engine,
            session,
            account_id,
            &mut unit,
            &ids,
            &mut report.folders,
        );
        permit.run(finished).await?;
    }
    engine.set_synced(account_id, start);
    log_report(&report, start);
    Ok(report)
}

/// Logs aggregate statistics for a full account sync.
fn log_report(report: &SyncReport, began: Instant) {
    let folders = &report.folders;
    let sum = |count: fn(&FolderSyncReport) -> u32| folders.iter().map(count).sum::<u32>();
    tracing::info!(
        account = %report.account,
        folders = folders.len(),
        failed = folders.iter().filter(|f| f.error.is_some()).count(),
        added = sum(|f| f.added),
        updated = sum(|f| f.updated),
        removed = sum(|f| f.removed),
        rebuilt = folders.iter().filter(|f| f.uidvalidity_changed).count(),
        changes_refused = report.changes_refused(),
        drafts_refused = report.drafts_failed,
        took = ?began.elapsed(),
        "synced every folder"
    );
}

/// Lists server mailboxes, reconciles local folders
/// ([`Db::reconcile_folders`](catmail_store::Db::reconcile_folders)), updates the account
/// mode, and emits change events. `first` runs inside the same write transaction before
/// reconciliation (for example, recording a rename). Returns the account mode. Caller
/// must hold the sync permit.
pub(crate) async fn store_folders(
    engine: &Arc<Engine>,
    session: &mut Session,
    account_id: AccountId,
    first: impl FnOnce(&Db<'_>) -> catmail_store::Result<Reconciled> + Send + 'static,
) -> Result<AccountMode> {
    let listed = session.list().await?;
    let mode = mode_of(session, &listed);
    let remote = remote_folders(listed, mode);
    let (reconciled, mode_changed) = engine
        .write(move |db| {
            let done = first(db)?;
            let mut reconciled = db.reconcile_folders(account_id, &remote)?;
            reconciled.changed |= done.changed;
            reconciled.touched.merge(done.touched);
            // Switching between per-location rows and X-GM-MSGID rows invalidates every
            // location's sync generation.
            let mode_changed = db.accounts().set_mode(account_id, mode)?;
            if mode_changed {
                reconciled.touched.merge(db.end_generations(account_id)?);
                reconciled.changed = true;
            }
            Ok((reconciled, mode_changed))
        })
        .await?;
    if reconciled.changed {
        engine.emit(Event::FoldersChanged {
            account: account_id,
        });
    }
    // Emit account change so frontends learn whether All Mail is visible.
    if mode_changed {
        engine.emit(Event::AccountChanged {
            account: account_id,
        });
    }
    events::announce(engine, &reconciled.touched);
    Ok(mode)
}

/// Detects [`AccountMode::Gmail`] when the server advertises `X-GM-EXT-1` and lists All
/// Mail. If All Mail is hidden in Gmail IMAP settings, falls back to standard per-folder
/// mode.
pub(crate) fn mode_of(session: &Session, listed: &[ListedMailbox]) -> AccountMode {
    if session.is_gmail()
        && listed
            .iter()
            .any(|m| m.special_use == Some(FolderRole::All))
    {
        AccountMode::Gmail
    } else {
        AccountMode::Standard
    }
}

/// Coordinates vanishing-message cleanup across one folder (standard mode) or all three
/// Gmail message locations together (`finish`).
struct Unit {
    gmail: bool,
    /// Messages that disappeared from synced locations and await deletion:
    /// `(location, uidvalidity, uids)`.
    vanished: Vec<(FolderId, u32, Vec<u32>)>,
    /// True if every synced location finished completely. If any location failed or had
    /// missing items, vanished messages might have moved there undetected, so deletion is
    /// skipped until the next sync.
    complete: bool,
}

impl Unit {
    fn new(mode: AccountMode) -> Self {
        Self {
            gmail: mode == AccountMode::Gmail,
            vanished: Vec::new(),
            complete: true,
        }
    }

    /// Returns the `FETCH` item set for this account mode (adds `X-GM-MSGID`,
    /// `X-GM-THRID`, and `X-GM-LABELS` on Gmail).
    fn items(&self) -> Items {
        if self.gmail {
            Items::Gmail
        } else {
            Items::Standard
        }
    }

    /// Records that `uids` disappeared from `folder` under `uidvalidity`, deleting them
    /// immediately unless deletions are deferred across multiple Gmail locations.
    async fn vanish(
        &mut self,
        engine: &Arc<Engine>,
        account: AccountId,
        (folder, uidvalidity, uids): (FolderId, u32, Vec<u32>),
        report: &mut FolderSyncReport,
    ) -> Result<()> {
        self.vanished.push((folder, uidvalidity, uids));
        if self.gmail {
            return Ok(());
        }
        self.delete_vanished(engine, account, std::slice::from_mut(report))
            .await
    }

    /// Deletes vanished UIDs still residing in their original location (ignoring rows
    /// already moved elsewhere or under a newer `UIDVALIDITY`) and updates `reports`.
    /// Skips deletion on Gmail when `complete` is false. Caller must hold the sync
    /// permit.
    async fn delete_vanished(
        &mut self,
        engine: &Arc<Engine>,
        account: AccountId,
        reports: &mut [FolderSyncReport],
    ) -> Result<()> {
        let vanished = std::mem::take(&mut self.vanished);
        // Standard accounts sync each folder independently, so vanished items have nowhere
        // else to appear.
        if self.gmail && !self.complete {
            tracing::debug!(%account, "not all locations synced; deleting nothing");
            return Ok(());
        }
        for (folder, uidvalidity, uids) in vanished {
            let (removed, elsewhere) = engine
                .write(move |db| {
                    let messages = db.messages();
                    let removed = messages.delete_uids_of(folder, uidvalidity, &uids)?;
                    Ok((removed as u32, messages.touched_folders()))
                })
                .await?;
            if removed == 0 {
                continue;
            }
            if let Some(report) = reports.iter_mut().find(|r| r.folder == folder) {
                report.removed += removed;
            }
            emit_changed(engine, account, [folder].into_iter().chain(elsewhere));
        }
        Ok(())
    }
}

/// Maximum re-check passes in [`finish`] before deferring remaining deletions to the
/// next sync.
const RECHECKS: usize = 3;

/// Finalizes a Gmail multi-location sync over `ids`, deleting vanished messages that did
/// not reappear in another location.
///
/// If another client moves a message (for example, restoring it from Trash to All Mail)
/// after All Mail was already synced, it appears above All Mail's `UIDNEXT`. We re-check
/// locations for new arrivals until a pass finds nothing new, moving any migrated rows
/// before deleting genuinely vanished ones. Gives up after [`RECHECKS`] passes if mail
/// keeps arriving and leaves remaining deletions for the next sync. Caller must hold the
/// sync permit.
async fn finish(
    engine: &Arc<Engine>,
    session: &mut Session,
    account: AccountId,
    unit: &mut Unit,
    ids: &[FolderId],
    reports: &mut [FolderSyncReport],
) -> Result<()> {
    for _ in 0..RECHECKS {
        // Drop UIDs that already moved to another location during earlier sync steps.
        let vanished = std::mem::take(&mut unit.vanished);
        unit.vanished = engine
            .read(move |db| {
                let messages = db.messages();
                let mut stored = Vec::new();
                for (folder, uidvalidity, uids) in vanished {
                    let uids = messages.stored(folder, &uids)?;
                    if !uids.is_empty() {
                        stored.push((folder, uidvalidity, uids));
                    }
                }
                Ok(stored)
            })
            .await?;
        if unit.vanished.is_empty() || !unit.complete {
            break;
        }
        let mut arrived = false;
        for &id in ids {
            match arrivals(engine, session, account, id, unit, reports).await {
                Ok(some) => arrived |= some,
                Err(e) if e.is_refusal() => {
                    tracing::warn!(folder = %id, error = %e, "folder sync failed");
                    unit.complete = false;
                }
                Err(e) => return Err(e),
            }
        }
        if !arrived {
            return unit.delete_vanished(engine, account, reports).await;
        }
    }
    if !unit.vanished.is_empty() {
        tracing::debug!(%account, "messages vanished and others keep arriving; left for the next sync");
        unit.vanished.clear();
    }
    Ok(())
}

/// Fetches new arrivals in location `id` above its stored `uidnext` cursor and updates
/// `reports`. Returns `true` if `UIDNEXT` advanced. Marks `unit.complete` false if the
/// location has no valid cursor or its `UIDVALIDITY` changed.
async fn arrivals(
    engine: &Arc<Engine>,
    session: &mut Session,
    account: AccountId,
    id: FolderId,
    unit: &mut Unit,
    reports: &mut [FolderSyncReport],
) -> Result<bool> {
    let Some(folder) = engine.read(move |db| db.folders().sync_state(id)).await? else {
        return Ok(false);
    };
    let status = session.examine(&folder.remote_name).await?;
    let Some(uidnext) = folder
        .uidnext
        .filter(|_| status.same_generation(folder.uidvalidity))
    else {
        unit.complete = false;
        return Ok(false);
    };
    if status.uidnext == Some(uidnext) {
        return Ok(false);
    }
    let stored = engine
        .read(move |db| db.messages().uids_from(id, uidnext))
        .await?;
    let new = sorted_difference(&session.uid_search_from(uidnext).await?, &stored);
    let mut scratch = FolderSyncReport::new(id, &folder.name);
    let report = match reports.iter_mut().find(|r| r.folder == id) {
        Some(report) => report,
        None => &mut scratch,
    };
    let fetch = Fetch {
        uids: &new,
        items: unit.items(),
        arrived_from: Some(uidnext),
    };
    let complete = fetch_new(engine, session, account, id, fetch, report).await?;
    unit.complete &= complete;
    if complete {
        // Preserve the existing `highest_modseq` because this pass skipped flag checks.
        let (uidnext, modseq) = (status.uidnext, folder.highest_modseq);
        engine
            .write(move |db| db.folders().set_synced(id, uidnext, modseq, false))
            .await?;
    }
    Ok(true)
}

/// Syncs Gmail's three message locations (`ids`) as a single [`Unit`] and returns their
/// reports. Caller must hold the sync permit.
async fn sync_locations(
    engine: &Arc<Engine>,
    session: &mut Session,
    account: AccountId,
    ids: &[FolderId],
    replayed: &HashMap<FolderId, ReplayReport>,
) -> Result<Vec<FolderSyncReport>> {
    let mut unit = Unit::new(AccountMode::Gmail);
    let mut reports = Vec::new();
    for &id in ids {
        // Reload state at each location because earlier locations may have moved rows.
        let Some(location) = engine.read(move |db| db.folders().sync_state(id)).await? else {
            continue;
        };
        let replayed = replayed.get(&id);
        reports
            .push(sync_reported(engine, session, account, &location, replayed, &mut unit).await?);
    }
    finish(engine, session, account, &mut unit, ids, &mut reports).await?;
    Ok(reports)
}

/// Selects the report for `folder` if it is a location, or aggregates all location
/// reports when `folder` is a Gmail label.
fn report_on(folder: &Folder, reports: Vec<FolderSyncReport>) -> FolderSyncReport {
    let mut on = FolderSyncReport::new(folder.id, &folder.name);
    for r in reports {
        if r.folder == folder.id {
            return r;
        }
        on.added += r.added;
        on.updated += r.updated;
        on.removed += r.removed;
        on.ops_applied += r.ops_applied;
        on.ops_failed += r.ops_failed;
        on.sorted += r.sorted;
        on.uidvalidity_changed |= r.uidvalidity_changed;
        on.error = on.error.or(r.error);
    }
    on
}

fn emit_changed(engine: &Engine, account: AccountId, folders: impl IntoIterator<Item = FolderId>) {
    for folder in folders.into_iter().collect::<BTreeSet<_>>() {
        engine.emit(Event::MessagesChanged { account, folder });
    }
}

/// Syncs `folder` within `unit`, combining its queued-op replay counts into the report.
/// Server refusals (for example, if the folder was deleted after `LIST`) are captured in
/// the report so other folders still sync; fatal errors propagate.
async fn sync_reported(
    engine: &Arc<Engine>,
    session: &mut Session,
    account: AccountId,
    folder: &FolderSyncState,
    replayed: Option<&ReplayReport>,
    unit: &mut Unit,
) -> Result<FolderSyncReport> {
    let mut report = replay_report(folder, replayed);
    let all = ChangedFlags::Unknown;
    match sync_folder(engine, session, account, folder, &all, &mut report, unit).await {
        Ok(()) => {}
        Err(e) if e.is_refusal() => {
            tracing::warn!(folder = %folder.name, error = %e, "folder sync failed");
            report.error = Some((&e).into());
            unit.complete = false;
        }
        Err(e) => return Err(e),
    }
    Ok(report)
}

/// Initializes a [`FolderSyncReport`] for `folder` with any prior replay counts.
fn replay_report(folder: &FolderSyncState, replayed: Option<&ReplayReport>) -> FolderSyncReport {
    let mut report = FolderSyncReport::new(folder.id, &folder.name);
    if let Some(r) = replayed {
        (report.ops_applied, report.ops_failed) = (r.applied, r.failed);
    }
    report
}

/// Syncs `INBOX` alone on `session`, leaving it selected read-only.
///
/// Only UIDs listed in `changed_flags` (or `CONDSTORE` deltas) have their flags
/// refreshed; unless all flags are checked, the folder sync timestamp is not updated.
/// On Gmail, `INBOX` is a label, so this syncs all three message locations with full
/// flag checks (`CONDSTORE` still limits deltas) and then examines `INBOX`. Returns
/// `false` if the account has no `INBOX` yet. Caller must hold the sync permit.
pub(crate) async fn sync_inbox(
    engine: &Arc<Engine>,
    session: &mut Session,
    account_id: AccountId,
    changed_flags: &ChangedFlags,
) -> Result<bool> {
    let (inbox, mode, locations) = engine
        .read(move |db| {
            let folders = db.folders();
            let inbox = match folders.by_role(account_id, FolderRole::Inbox)? {
                Some((id, _)) => folders.sync_state(id)?,
                None => None,
            };
            let mode = db.accounts().get(account_id)?.and_then(|a| a.mode);
            Ok((inbox, mode, folders.location_ids(account_id)?))
        })
        .await?;
    let Some(inbox) = inbox else {
        return Ok(false);
    };
    if mode == Some(AccountMode::Gmail) {
        sync_locations(engine, session, account_id, &locations, &HashMap::new()).await?;
        session.examine(&inbox.remote_name).await?;
        return Ok(true);
    }
    let mut report = FolderSyncReport::new(inbox.id, &inbox.name);
    let mut unit = Unit::new(AccountMode::Standard);
    sync_folder(
        engine,
        session,
        account_id,
        &inbox,
        changed_flags,
        &mut report,
        &mut unit,
    )
    .await?;
    Ok(true)
}

/// Syncs a single location as part of `unit`.
async fn sync_folder(
    engine: &Arc<Engine>,
    session: &mut Session,
    account: AccountId,
    folder: &FolderSyncState,
    changed_flags: &ChangedFlags,
    report: &mut FolderSyncReport,
    unit: &mut Unit,
) -> Result<()> {
    let id = folder.id;
    let (gmail, items) = (unit.gmail, unit.items());
    // On Gmail, label views and Starred (`\Flagged`) reflect messages from this location.
    let changed =
        |elsewhere: Vec<FolderId>| emit_changed(engine, account, [id].into_iter().chain(elsewhere));
    let began = Instant::now();
    let status = session.examine(&folder.remote_name).await?;

    let (mut uidnext, mut modseq) = (folder.uidnext, folder.highest_modseq);
    let (mut count, mut max_uid) = (folder.message_count, folder.max_uid);
    if !status.same_generation(folder.uidvalidity) {
        // Old UIDs now refer to different messages or nothing; reset the folder.
        let uidvalidity = status.uidvalidity;
        let (touched, elsewhere) = engine
            .write(move |db| {
                let messages = db.messages();
                if gmail {
                    messages.note_folder_shown(id)?;
                }
                let touched = db.reset_uidvalidity(id, uidvalidity)?;
                Ok((touched, messages.touched_folders()))
            })
            .await?;
        // Announce conflicts so messages moved out locally disappear from target folders.
        events::announce(engine, &touched);
        report.uidvalidity_changed = folder.uidvalidity.is_some();
        if report.uidvalidity_changed {
            changed(elsewhere);
        }
        (uidnext, modseq, count, max_uid) = (None, None, 0, 0);
    }

    let (new, vanished) = new_and_vanished(engine, session, id, count, uidnext, &status).await?;
    if !vanished.is_empty() {
        let vanished = (id, status.uidvalidity, vanished);
        unit.vanish(engine, account, vanished, report).await?;
    }

    // Refresh flags on existing messages. With CONDSTORE, fetch only deltas since
    // `highest_modseq` (or skip if unchanged). Without CONDSTORE, fetch all flags unless
    // the caller supplied specific changed UIDs. Never narrow a CONDSTORE sync because
    // advancing the cursor below claims all flag changes were observed.
    let all_flags = status.highest_modseq.is_some() || *changed_flags == ChangedFlags::Unknown;
    let unchanged = modseq.is_some() && modseq == status.highest_modseq;
    if count > report.removed && !unchanged {
        let since = status.highest_modseq.and(modseq);
        // Without CHANGEDSINCE, fetch flags in windows so memory stays bounded.
        let window = engine.settings().tuning.flags_window;
        let windows: Vec<Vec<RangeInclusive<u32>>> = match (since, changed_flags) {
            (Some(_), _) => vec![vec![RangeInclusive::new(1, max_uid)]],
            (None, ChangedFlags::Uids(uids)) if !all_flags => uids
                .chunks(window)
                .map(|w| w.iter().map(|&uid| uid..=uid).collect())
                .collect(),
            (None, _) => engine
                .read(move |db| db.messages().uids(id))
                .await?
                .chunks(window)
                .map(|w| vec![RangeInclusive::new(w[0], w[w.len() - 1])])
                .collect(),
        };
        for ranges in windows {
            let states = session.fetch_flags(&ranges, since, items).await?;
            let (updated, elsewhere) = engine
                .write(move |db| {
                    let messages = db.messages();
                    let updated = messages.update_flags(id, &states)? as u32;
                    Ok((updated, messages.touched_folders()))
                })
                .await?;
            if updated > 0 {
                report.updated += updated;
                changed(elsewhere);
            }
        }
    }

    // Treat messages above the previous cursor as new mail; skip notifications on initial
    // sync or UIDVALIDITY reset when every message appears new.
    let fetch = Fetch {
        uids: &new,
        items,
        arrived_from: uidnext,
    };
    let complete = fetch_new(engine, session, account, id, fetch, report).await?;

    // Advance the cursor only when every batch stored cleanly; otherwise keep the old
    // cursor so the next sync diffs in full. `set_synced` derives a cursor when UIDNEXT
    // is absent.
    unit.complete &= complete;
    if complete {
        let (uidnext, modseq) = (status.uidnext, status.highest_modseq);
        engine
            .write(move |db| db.folders().set_synced(id, uidnext, modseq, all_flags))
            .await?;
        if all_flags {
            engine.set_folder_synced(account, id, began);
        }
    }

    // Fill missing previews after saving the cursor so servers that reject PREVIEW do not
    // block sync completion.
    match fill_previews(engine, session, account, id, status.uidvalidity).await {
        Err(e) if e.is_refusal() => {
            tracing::warn!(folder = %id, error = %e, "previews not fetched");
        }
        other => other?,
    }
    Ok(())
}

/// Fetches `PREVIEW` snippets (RFC 8970) for one newest-first batch of unpreviewed
/// messages in selected location `id`.
///
/// Queries without `LAZY` so the server generates any previews missing during initial
/// header fetch (see [`Session::fetch_summaries`]), filling in the list incrementally
/// across syncs. Does nothing if the server lacks `PREVIEW`.
async fn fill_previews(
    engine: &Arc<Engine>,
    session: &mut Session,
    account: AccountId,
    id: FolderId,
    uidvalidity: u32,
) -> Result<()> {
    if !session.supports_preview() {
        return Ok(());
    }
    let limit = engine.settings().tuning.fetch_batch;
    let uids = engine
        .read(move |db| db.messages().unpreviewed(id, limit))
        .await?;
    if uids.is_empty() {
        return Ok(());
    }
    let mut answered = session.fetch_previews(&uids).await?;
    // Mark missing or unparsable responses as previewed (`None`) so they are not
    // re-requested on every sync.
    let previews: Vec<(u32, Option<String>)> = uids
        .into_iter()
        .map(|uid| (uid, answered.remove(&uid).flatten()))
        .collect();
    let (stored, elsewhere) = engine
        .write(move |db| {
            let messages = db.messages();
            let stored = messages.store_previews(id, uidvalidity, &previews)?;
            Ok((stored, messages.touched_folders()))
        })
        .await?;
    if stored > 0 {
        emit_changed(engine, account, [id].into_iter().chain(elsewhere));
    }
    Ok(())
}

struct Fetch<'a> {
    uids: &'a [u32],
    items: Items,
    /// Previous `uidnext` cursor when known; stored messages at or above this UID emit
    /// `NewMail` events and trigger rules.
    arrived_from: Option<u32>,
}

/// Fetches summaries for `Fetch::uids` in selected location `id` newest-first in batches
/// so the top of the message list populates first.
///
/// Returns `false` if any message could not be stored (expunged mid-sync, unparsable
/// response, or held on Gmail by a pending local move).
async fn fetch_new(
    engine: &Arc<Engine>,
    session: &mut Session,
    account: AccountId,
    id: FolderId,
    Fetch {
        uids,
        items,
        arrived_from,
    }: Fetch<'_>,
    report: &mut FolderSyncReport,
) -> Result<bool> {
    let mut complete = true;
    let mut arrivals = prefetch::Arrivals::new(engine);
    // Check whether arriving mail in this folder runs rules (and if any rule reads bodies).
    let arriving = match arrived_from {
        Some(_) if !uids.is_empty() => rules::arriving(engine, account, id).await?,
        _ => None,
    };
    for batch in uids.rchunks(engine.settings().tuning.fetch_batch) {
        let fetched: Arc<Vec<NewMessage>> = Arc::new(
            session
                .fetch_summaries(batch, items)
                .await?
                .into_iter()
                .map(new_message)
                .collect(),
        );
        complete &= fetched.len() == batch.len();
        // Download bodies needed by active rules before committing headers.
        let mut ahead = match (arrived_from, arriving) {
            (Some(from), Some(true)) => {
                let wanted = rules::wanted(engine, account, id, from, fetched.clone()).await?;
                prefetch::ahead(engine, session, account, &wanted).await?
            }
            _ => prefetch::Ahead::default(),
        };
        let broke = ahead.broke.take();
        let (upserted, mut touched, new_mail, ruled) = engine
            .write(move |db| {
                let messages = db.messages();
                let upserted = messages.upsert(account, id, &fetched)?;
                ahead.store(db, &messages, account, id)?;
                // Inspect only newly inserted rows (moved rows on Gmail already existed).
                let mut new_mail = Vec::new();
                let mut ruled = RulesRun::default();
                if let Some(from) = arrived_from
                    && !upserted.added.is_empty()
                    && let Some((inbox, _)) = db.folders().by_role(account, FolderRole::Inbox)?
                {
                    // Run rules first using the latest committed rules so messages moved
                    // out of INBOX, marked read, or blocked do not trigger `NewMail`.
                    if arriving.is_some() {
                        let arrived = messages.arrived(&upserted.added, from, inbox)?;
                        let rules = db.rules().runnable(account)?;
                        ruled = db.rules().run(account, inbox, &arrived, &rules, now())?;
                    }
                    new_mail = messages.new_mail(&upserted.added, from, inbox)?;
                    new_mail.retain(|m| !ruled.blocked.contains(m));
                }
                Ok((upserted, messages.touched_folders(), new_mail, ruled))
            })
            .await?;
        complete &= upserted.held == 0;
        report.added += (upserted.added.len() + upserted.moved) as u32;
        report.sorted += ruled.sorted as u32;
        // Include affected labels and source locations on Gmail, and the folders whose rows
        // a message brought into another conversation.
        touched.extend(upserted.moved_from);
        // Claim arrivals before background prefetch sees the events.
        arrivals.claim(engine, &new_mail);
        emit_changed(engine, account, [id].into_iter().chain(touched));
        if !ruled.touched.is_empty() {
            events::announce(engine, &ruled.touched);
        }
        if !new_mail.is_empty() {
            engine.emit(Event::NewMail {
                account,
                messages: new_mail,
            });
        }
        // Propagate body-prefetch errors only after storing the fetched headers.
        if let Some(e) = broke {
            return Err(e);
        }
    }
    // Fetch arrival bodies after committing all headers and emitting `NewMail` so body
    // download errors cannot discard already-fetched headers.
    arrivals.fetch(engine, session, account).await?;
    Ok(complete)
}

/// Computes `(new_uids, vanished_uids)` for `id`, given `count` locally stored messages
/// complete below `uidnext`. Avoids loading full local/remote UID lists whenever fast
/// checks prove nothing was expunged.
async fn new_and_vanished(
    engine: &Arc<Engine>,
    session: &mut Session,
    id: FolderId,
    count: u32,
    uidnext: Option<u32>,
    status: &MailboxStatus,
) -> Result<(Vec<u32>, Vec<u32>)> {
    // Fast path: unchanged UIDNEXT and matching EXISTS mean no arrivals or expunges.
    // Skips when EXAMINE omits UIDNEXT because count alone hides simultaneous arrival + expunge.
    if uidnext.is_some() && uidnext == status.uidnext && count == status.exists {
        return Ok((Vec::new(), Vec::new()));
    }
    if let Some(uidnext) = uidnext {
        // Fast path: fetch only UIDs >= `uidnext`. If `count + new == exists`, no older
        // messages were expunged, avoiding a full `UID SEARCH ALL`.
        let stored = engine
            .read(move |db| db.messages().uids_from(id, uidnext))
            .await?;
        let new = sorted_difference(&session.uid_search_from(uidnext).await?, &stored);
        if count + new.len() as u32 == status.exists {
            return Ok((new, Vec::new()));
        }
    }
    let local = engine.read(move |db| db.messages().uids(id)).await?;
    let server = session.uid_search_all().await?;
    Ok((
        sorted_difference(&server, &local),
        sorted_difference(&local, &server),
    ))
}

/// Returns elements present in sorted slice `a` and absent from sorted slice `b`.
fn sorted_difference(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut b = b.iter().peekable();
    a.iter()
        .copied()
        .filter(|x| {
            while b.next_if(|y| *y < x).is_some() {}
            b.peek() != Some(&x)
        })
        .collect()
}

/// Resolves each mailbox's [`FolderRole`]: matches `INBOX` by name, honors `SPECIAL-USE`,
/// and falls back to common localized names for unclaimed roles. Skips name guessing on
/// Gmail because Gmail declares all special-use attributes and a user label named
/// "Trash" could otherwise shadow a hidden system Trash.
pub(crate) fn roles(listed: &[ListedMailbox], mode: AccountMode) -> Vec<Option<FolderRole>> {
    let claimed: HashSet<FolderRole> = listed.iter().filter_map(|m| m.special_use).collect();
    let mut guessed = HashSet::new();
    listed
        .iter()
        .map(|m| {
            if m.raw_name.eq_ignore_ascii_case("INBOX") {
                Some(FolderRole::Inbox)
            } else if m.special_use.is_some() || mode == AccountMode::Gmail {
                m.special_use
            } else {
                guess_role(m).filter(|r| m.selectable && !claimed.contains(r) && guessed.insert(*r))
            }
        })
        .collect()
}

/// Converts listed mailboxes into [`RemoteFolder`] records with resolved roles and kinds.
/// On Gmail, only All Mail, Trash, and Spam are [`FolderKind::Location`]; other
/// selectable mailboxes are [`FolderKind::Label`].
pub(crate) fn remote_folders(listed: Vec<ListedMailbox>, mode: AccountMode) -> Vec<RemoteFolder> {
    let roles = roles(&listed, mode);
    listed
        .into_iter()
        .zip(roles)
        .map(|(m, role)| {
            let location = matches!(
                role,
                Some(FolderRole::All | FolderRole::Trash | FolderRole::Junk)
            );
            RemoteFolder {
                remote_name: m.raw_name,
                name: m.name,
                delimiter: m.delimiter,
                role,
                kind: if mode == AccountMode::Gmail && m.selectable && !location {
                    FolderKind::Label
                } else {
                    FolderKind::Location
                },
                selectable: m.selectable,
                inferiors: m.inferiors,
            }
        })
        .collect()
}

fn guess_role(mailbox: &ListedMailbox) -> Option<FolderRole> {
    let leaf = match mailbox.delimiter {
        Some(d) => mailbox.name.rsplit(d).next().unwrap_or(&mailbox.name),
        None => &mailbox.name,
    };
    Some(match leaf.to_lowercase().as_str() {
        "sent" | "sent items" | "sent messages" | "sent mail" | "已发送" | "已发送邮件" => {
            FolderRole::Sent
        }
        "drafts" | "draft" | "草稿" | "草稿箱" => FolderRole::Drafts,
        "trash" | "deleted items" | "deleted messages" | "bin" | "已删除" | "已删除邮件" => {
            FolderRole::Trash
        }
        "junk" | "spam" | "junk e-mail" | "junk email" | "垃圾邮件" => FolderRole::Junk,
        "archive" | "archives" | "归档" => FolderRole::Archive,
        _ => return None,
    })
}

fn new_message(m: FetchedMessage) -> NewMessage {
    let h = m.headers;
    NewMessage {
        state: m.state,
        internal_date: m.internal_date,
        size: m.size,
        message_id: h.message_id,
        in_reply_to: h.in_reply_to,
        references: h.references,
        subject: h.subject,
        from: h.from,
        to: h.to,
        cc: h.cc,
        reply_to: h.reply_to,
        date: h.date,
        has_attachments: m.has_attachments,
        gm_msgid: m.gm_msgid,
        gm_thrid: m.gm_thrid,
        previewed: m.preview.is_some(),
        snippet: m.preview.flatten(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Preserve fields not yet surfaced in the UI (`date`, `internal_date`, thread IDs) so
    /// adding thread views later does not force re-fetching all message headers.
    #[test]
    fn a_new_message_keeps_its_thread_and_when_it_was_received() {
        let fetched = FetchedMessage {
            state: Default::default(),
            internal_date: Some(900),
            size: None,
            headers: catmail_proto::mime::Headers {
                date: Some(500),
                in_reply_to: vec!["parent@x".into()],
                ..Default::default()
            },
            has_attachments: false,
            gm_msgid: Some(1),
            gm_thrid: Some(2),
            preview: None,
        };
        let new = new_message(fetched);
        assert_eq!((new.date, new.internal_date), (Some(500), Some(900)));
        assert_eq!(new.in_reply_to, ["parent@x"]);
        assert_eq!((new.gm_msgid, new.gm_thrid), (Some(1), Some(2)));
    }

    fn listed(name: &str, special_use: Option<FolderRole>) -> ListedMailbox {
        ListedMailbox {
            raw_name: name.into(),
            name: name.into(),
            delimiter: Some('/'),
            selectable: true,
            inferiors: true,
            special_use,
        }
    }

    #[test]
    fn sorted_difference_works() {
        assert_eq!(
            sorted_difference(&[1, 2, 4, 7, 9], &[2, 3, 7, 10]),
            [1, 4, 9]
        );
        assert_eq!(sorted_difference(&[], &[1]), [] as [u32; 0]);
        assert_eq!(sorted_difference(&[1, 2], &[]), [1, 2]);
    }

    #[test]
    fn assigns_roles() {
        let roles: Vec<_> = remote_folders(
            vec![
                listed("INBOX", None),
                listed("Sent Items", None),
                listed("Archive/Sent", None),
                listed("Mail/Spam", None),
                listed("草稿箱", None),
                listed("Trash", None),
                listed("Bin", Some(FolderRole::Trash)),
            ],
            AccountMode::Standard,
        )
        .into_iter()
        .map(|f| (f.remote_name, f.role))
        .collect();
        assert_eq!(
            roles,
            [
                ("INBOX".into(), Some(FolderRole::Inbox)),
                ("Sent Items".into(), Some(FolderRole::Sent)),
                ("Archive/Sent".into(), None), // only the first guess per role
                ("Mail/Spam".into(), Some(FolderRole::Junk)),
                ("草稿箱".into(), Some(FolderRole::Drafts)),
                ("Trash".into(), None), // SPECIAL-USE wins over names
                ("Bin".into(), Some(FolderRole::Trash)),
            ]
        );
    }
}
