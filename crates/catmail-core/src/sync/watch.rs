//! Background sync worker
//! ([`MailClientBuilder::sync_in_background`](crate::MailClientBuilder::sync_in_background)).
//!
//! Spawns one long-lived task per account with a dedicated connection when the engine
//! starts or an account is added. Each worker periodically runs a full folder sync,
//! monitors INBOX in between (via `IDLE` if supported, or periodic polling), and replays
//! queued local changes immediately when woken. Draft edits wait until they remain
//! untouched for `draft_upload_delay`.
//!
//! Workers acquire the account's sync permit only during active sync steps—never while
//! waiting—so explicit user syncs or replays run promptly on their own connections.
//! Explicit [`MailClient::sync_now`](crate::MailClient::sync_now) requests also drive
//! full syncs through these workers.
//!
//! Across system sleep ([`Engine::resume`]), each worker discards pre-sleep connections
//! without waiting for `DONE`, triggers a full sync, and retries with shorter post-wake
//! backoff ([`SyncSchedule::retry_after_wake`]) while the network reconnects. Workers hold
//! weak `Engine` references and exit when the last client drops.

use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use catmail_proto::imap::{ChangedFlags, Session};
use catmail_types::AccountId;
use tokio::sync::Notify;

use crate::drafts::draft_sync::Uploads;
use crate::engine::Engine;
use crate::engine::pool::{self, Pinged};
use crate::engine::settings::SyncSchedule;
use crate::engine::status::Activity;
use crate::task::{Cancellation, backoff};
use crate::{Error, Result, engine::connection, sync, sync::ops};

/// Spawns the background sync task for `account` if background sync is enabled. Must be
/// called on the engine runtime.
pub(crate) fn spawn(engine: &Arc<Engine>, account: AccountId) {
    if let Some(schedule) = engine.settings().sync_in_background {
        tokio::spawn(task(engine, account, schedule));
    }
}

/// Builds the background sync future for `account` and marks it syncing for its initial
/// full sync.
pub(crate) fn task(
    engine: &Arc<Engine>,
    account: AccountId,
    schedule: SyncSchedule,
) -> impl Future<Output = ()> + Send + 'static {
    engine.begin_syncing(account);
    run(Arc::downgrade(engine), account, schedule)
}

/// Duration threshold below which an `IDLE` drop or immediate update counts toward
/// backoff/throttling.
const SHORT_IDLE: Duration = Duration::from_secs(60);

/// Number of consecutive rapid `IDLE` updates or early `NOOP` wakeups before throttling
/// INBOX syncs, preventing tight sync loops when a server emits updates or unparsable
/// lines continuously.
const BUSY: u32 = 10;

/// Number of consecutive immediate server-terminated `IDLE` commands before falling back
/// to interval polling.
const CUT_SHORT: u32 = 3;

enum Idled {
    /// Server reported mailbox updates; includes any specific flag-changed UIDs.
    Changed(ChangedFlags),
    /// Interrupted by queued local changes, account/engine shutdown, or a scheduled full
    /// sync or draft upload.
    Stopped,
    /// Server terminated `IDLE` immediately without reporting changes.
    CutShort,
}

/// Wait strategy between sync steps.
enum Wait {
    /// Enter `IDLE` on the currently selected INBOX.
    Idle,
    /// Sleep until the next poll interval with INBOX selected.
    Poll,
    /// Account has no INBOX; sleep until the next scheduled step.
    NoInbox,
    /// Like `Poll`, except INBOX sync failed, so pending flag changes remain un-fetched.
    InboxFailed,
}

impl Wait {
    /// Returns whether INBOX was synced and left selected so keepalive `NOOP`s can poll
    /// it for changes.
    fn watches_inbox(&self) -> bool {
        matches!(self, Self::Idle | Self::Poll)
    }
}

enum KeepAlive {
    /// Connection answered and stays open; `changed` holds INBOX flag updates when polling.
    Alive { changed: Option<ChangedFlags> },
    /// Connection died, came from before system sleep, or was cancelled.
    Closed,
    /// Server reported the account exceeded its download limit.
    OverLimit(catmail_proto::imap::Error),
}

/// Runs the background sync loop for `account` until the account is removed or the engine
/// drops.
async fn run(engine: Weak<Engine>, account: AccountId, schedule: SyncSchedule) {
    // Reuse a pooled connection if available (such as the one left by account setup).
    let Some((wake, resume, mut cancellation, mut session)) = engine.upgrade().map(|e| {
        let session = e.pool(account).take();
        (
            e.wake_signal(account),
            e.resume_signal(account),
            e.cancellation(account),
            session,
        )
    }) else {
        return;
    };
    // Consecutive IDLE runs that dropped shortly after starting.
    let mut idle_losses = 0;
    // Consecutive short IDLE updates or keepalive NOOP wakeups.
    let mut busy = 0;
    // Set false if the server rejects IDLE or terminates it immediately.
    let mut idle_works = true;
    // INBOX flag changes reported during IDLE/poll that have not been fetched yet.
    let mut changed_flags = ChangedFlags::default();
    loop {
        let Some(strong) = engine.upgrade() else {
            return;
        };
        if cancellation.is_cancelled() {
            return;
        }
        let began = Instant::now();
        let result = step(&strong, &mut session, account, schedule, &changed_flags).await;
        if matches!(result, Ok(Wait::Idle | Wait::Poll | Wait::NoInbox)) {
            changed_flags = ChangedFlags::default();
        }
        let failures = strong.report(account, Activity::SyncBegun(began), &result);
        // Schedule the next step for either the full sync interval or the earliest held
        // draft that settles first.
        let full = full_sync_in(&strong, account, &schedule);
        let due = strong
            .next_draft_due(account)
            .map_or(full, |drafts| full.min(drafts));
        drop(strong);

        // Only poll INBOX in keepalive NOOPs during normal polling, not during backoff,
        // after INBOX sync failure, or when no INBOX exists.
        let (pause, poll_inbox) = match result {
            Ok(_) if due.is_zero() => continue,
            Ok(wait) => match (wait, session.as_mut()) {
                (Wait::Idle, Some(s)) if idle_works => {
                    let (start, opened) = (Instant::now(), s.opened());
                    let idled = tokio::select! {
                        idled = idle(s, &engine, account, &wake, &mut cancellation, &schedule, due) => Some(idled),
                        () = slept_through(&engine, &resume, opened) => None,
                    };
                    // Drop pre-sleep connections directly without sending DONE, which could hang.
                    let Some(idled) = idled else {
                        tracing::debug!(%account, "IDLE connection from before a sleep; starting over");
                        session = None;
                        (idle_losses, busy) = (0, 0);
                        continue;
                    };
                    match idled {
                        Ok(Idled::Stopped) => {
                            (idle_losses, busy) = (0, 0);
                            continue;
                        }
                        Ok(Idled::Changed(reported)) => {
                            add_changed_flags(&mut changed_flags, reported);
                            idle_losses = 0;
                            busy = if start.elapsed() < SHORT_IDLE {
                                busy + 1
                            } else {
                                0
                            };
                            if busy <= BUSY {
                                continue;
                            }
                            let delay = backoff(schedule.retry, busy - BUSY, schedule.poll);
                            tracing::debug!(%account, ?delay, "INBOX keeps changing; slowing down");
                            (delay, false)
                        }
                        Ok(Idled::CutShort) => {
                            tracing::info!(%account,
                                "server ends IDLE at once; checking INBOX at intervals");
                            idle_works = false;
                            continue;
                        }
                        // Over-limit replies require waiting out the penalty just like a failed step.
                        Err(e) if e.is_over_limit() => {
                            session = None;
                            (went_over_limit(&engine, account, e, &schedule), false)
                        }
                        Err(catmail_proto::imap::Error::Command { text, .. }) => {
                            tracing::info!(%account, %text,
                                "server refused IDLE; checking INBOX at intervals");
                            idle_works = false;
                            continue;
                        }
                        // Reconnect immediately after a normal idle timeout, but back off if
                        // connections repeatedly drop right after starting IDLE.
                        Err(e) => {
                            session = None;
                            let short = start.elapsed() < SHORT_IDLE;
                            idle_losses = if short { idle_losses + 1 } else { 1 };
                            if idle_losses == 1 {
                                tracing::info!(%account, error = %e, "IDLE connection lost");
                                continue;
                            }
                            let delay =
                                backoff(schedule.retry, idle_losses - 1, schedule.full_sync);
                            tracing::warn!(%account, error = %e, ?delay,
                                "IDLE connection keeps getting lost; trying again later");
                            (delay, false)
                        }
                    }
                }
                (wait, _) => (schedule.poll.min(due), wait.watches_inbox()),
            },
            Err(Error::AccountNotFound(_) | Error::Cancelled) => return,
            Err(e) => {
                session = None;
                let delay = match e {
                    // Avoid repeating failed logins (which can lock accounts) or retrying
                    // expired OAuth grants until the user re-authenticates.
                    _ if e.login_rejected() => schedule.full_sync,
                    Error::OverLimit(_) => schedule.over_limit,
                    _ => failures.retry_in(
                        schedule.retry_after_wake,
                        schedule.retry,
                        schedule.full_sync,
                    ),
                };
                tracing::warn!(%account, error = %e, ?delay,
                    "background sync failed; trying again later");
                (delay, false)
            }
        };
        let mut until = tokio::time::Instant::now() + pause;
        loop {
            let next = tokio::time::Instant::now() + schedule.keepalive;
            let noop = session.is_some() && next < until;
            tokio::select! {
                () = cancellation.cancelled() => break,
                () = unless(&engine, &wake, |e| e.ignores_wakes(account, false)) => break,
                () = unless(&engine, &resume, |e| e.login_rejected(account)) => break,
                () = tokio::time::sleep_until(if noop { next } else { until }) => {}
            }
            if !noop {
                break;
            }
            match keep_alive(
                &engine,
                account,
                &mut session,
                poll_inbox,
                &mut cancellation,
            )
            .await
            {
                KeepAlive::Alive {
                    changed: Some(reported),
                } => {
                    add_changed_flags(&mut changed_flags, reported);
                    busy = busy.saturating_add(1);
                    if busy <= BUSY {
                        break;
                    }
                    if busy == BUSY + 1 {
                        tracing::debug!(%account, "INBOX keeps changing; slowing down");
                    }
                }
                KeepAlive::Alive { changed: None } => {
                    if poll_inbox {
                        busy = 0;
                    }
                }
                KeepAlive::Closed => {}
                KeepAlive::OverLimit(e) => {
                    let delay = went_over_limit(&engine, account, e, &schedule);
                    until = tokio::time::Instant::now() + delay;
                }
            }
        }
    }
}

/// Logs and reports a download-limit error encountered outside a sync step (during
/// `IDLE` or keepalive `NOOP`) and returns the over-limit backoff duration.
fn went_over_limit(
    engine: &Weak<Engine>,
    account: AccountId,
    e: catmail_proto::imap::Error,
    schedule: &SyncSchedule,
) -> Duration {
    tracing::warn!(%account, error = %e, delay = ?schedule.over_limit,
        "background sync failed; trying again later");
    if let Some(engine) = engine.upgrade() {
        let failed = Err::<(), _>(Error::from(e));
        engine.report(account, Activity::Sync, &failed);
    }
    schedule.over_limit
}

/// Sends a keepalive `NOOP` so servers with short idle timeouts (like NetEase's 1-minute
/// limit when `IDLE` is unavailable) keep the connection open between polls.
///
/// With `poll_inbox` enabled, checks the response for INBOX updates ([`pool::poll`]).
/// Closes dead or pre-sleep sessions ([`Engine::usable`]) and reports over-limit errors.
/// Wakes and sleep signals do not interrupt an in-flight `NOOP` (which would leave the
/// response unread); instead, the wait loop exits immediately afterward.
async fn keep_alive(
    engine: &Weak<Engine>,
    account: AccountId,
    slot: &mut Option<Session>,
    poll_inbox: bool,
    cancellation: &mut Cancellation,
) -> KeepAlive {
    let Some(session) = slot.as_mut() else {
        return KeepAlive::Closed;
    };
    // Exit on the next loop check if the engine already dropped.
    let Some(usable) = engine.upgrade().map(|e| e.usable(session)) else {
        return KeepAlive::Closed;
    };
    if !usable {
        tracing::debug!(%account, "waiting connection from before a sleep; closed");
        *slot = None;
        return KeepAlive::Closed;
    }
    let stop = cancellation.cancelled();
    let pinged = if poll_inbox {
        pool::poll(account, session, "background sync", stop).await
    } else {
        pool::ping(account, session, "background sync", stop).await
    };
    match pinged {
        Some(Pinged::Alive { changed }) => KeepAlive::Alive { changed },
        Some(Pinged::OverLimit(e)) => {
            *slot = None;
            KeepAlive::OverLimit(e)
        }
        Some(Pinged::Died) | None => {
            *slot = None;
            KeepAlive::Closed
        }
    }
}

/// Waits until `signal` fires while `ignored` is `false` (or the engine drops), ensuring
/// queued wakes do not trigger extra rejected logins or over-limit requests even if
/// notified before the restriction took effect.
async fn unless(engine: &Weak<Engine>, signal: &Notify, ignored: impl Fn(&Engine) -> bool) {
    loop {
        signal.notified().await;
        if engine.upgrade().is_none_or(|e| !ignored(&e)) {
            return;
        }
    }
}

/// Resolves when the system wakes from sleep after `opened` (see [`Engine::resume`]) or
/// when the engine drops.
async fn slept_through(engine: &Weak<Engine>, resume: &Notify, opened: Instant) {
    loop {
        resume.notified().await;
        if engine.upgrade().is_none_or(|e| !e.since_woke(opened)) {
            return;
        }
    }
}

/// Runs `IDLE` until the server reports a change, queued local changes wake sync (unless
/// [`Engine::ignores_wakes`] applies), the account or engine stops, or `due` elapses.
/// Restarts `IDLE` cleanly when the server or `schedule.idle` ends it quietly.
async fn idle(
    session: &mut Session,
    engine: &Weak<Engine>,
    account: AccountId,
    wake: &Notify,
    cancellation: &mut Cancellation,
    schedule: &SyncSchedule,
    due: Duration,
) -> catmail_proto::imap::Result<Idled> {
    let start = Instant::now();
    let mut cut_short = 0;
    loop {
        let left = due.saturating_sub(start.elapsed());
        let mut stop = false;
        let stopping = async {
            stopped(engine, account, wake, cancellation).await;
            stop = true;
        };
        let (began, max) = (Instant::now(), schedule.idle.min(left));
        if let Some(reported) = session.idle(stopping, max).await? {
            return Ok(Idled::Changed(reported));
        }
        if stop || start.elapsed() >= due {
            return Ok(Idled::Stopped);
        }
        // Track IDLE commands terminated early by the server with no changes.
        cut_short = if began.elapsed() < SHORT_IDLE.min(max / 2) {
            cut_short + 1
        } else {
            0
        };
        if cut_short >= CUT_SHORT {
            return Ok(Idled::CutShort);
        }
    }
}

/// Resolves when an unignored wake arrives, the account is removed, or the engine drops.
async fn stopped(
    engine: &Weak<Engine>,
    account: AccountId,
    wake: &Notify,
    cancellation: &mut Cancellation,
) {
    tokio::select! {
        () = unless(engine, wake, |e| e.ignores_wakes(account, true)) => {}
        () = cancellation.cancelled() => {}
    }
}

/// Merges `reported` flag updates into `pending`.
fn add_changed_flags(pending: &mut ChangedFlags, reported: ChangedFlags) {
    match (&mut *pending, reported) {
        (ChangedFlags::Uids(uids), ChangedFlags::Uids(more)) => {
            uids.extend(more);
            uids.sort_unstable();
            uids.dedup();
        }
        (_, ChangedFlags::Unknown) => *pending = ChangedFlags::Unknown,
        (ChangedFlags::Unknown, ChangedFlags::Uids(_)) => {}
    }
}

/// Returns how long until the next full sync is due, or zero if due now.
fn full_sync_in(engine: &Engine, account: AccountId, schedule: &SyncSchedule) -> Duration {
    engine.synced(account).map_or(Duration::ZERO, |t| {
        schedule.full_sync.saturating_sub(t.elapsed())
    })
}

/// Runs one background sync step on `session` (reconnecting via
/// [`on_session`](connection::on_session) if needed): syncs all folders if due, otherwise
/// replays queued local changes and settled drafts, then syncs INBOX with `changed_flags`.
async fn step(
    engine: &Arc<Engine>,
    session: &mut Option<Session>,
    account: AccountId,
    schedule: SyncSchedule,
    changed_flags: &ChangedFlags,
) -> Result<Wait> {
    // Connect before acquiring the sync permit so unreachable servers do not block
    // user-initiated syncs.
    connection::on_session(engine, account, session, {
        let (engine, changed_flags) = (engine.clone(), changed_flags.clone());
        async move |s| work(&engine, s, account, &schedule, &changed_flags).await
    })
    .await
}

async fn work(
    engine: &Arc<Engine>,
    session: &mut Session,
    account: AccountId,
    schedule: &SyncSchedule,
    changed_flags: &ChangedFlags,
) -> Result<Wait> {
    // Upload drafts that already settled; newer edits stay held for a subsequent step.
    engine.forget_settled_drafts(account);
    let full = full_sync_in(engine, account, schedule).is_zero();
    if full {
        // Acquires the sync permit folder-by-folder so explicit syncs can interleave.
        sync::run(engine, session, account, Uploads::Settled).await?;
    }
    let permit = engine.sync_permit(account).await;
    permit
        .run(async {
            // Full sync already replayed queued ops before syncing folders.
            if !full {
                let mut replayed = Default::default();
                ops::replay_queued(engine, session, account, Uploads::Settled, &mut replayed)
                    .await?;
            }
            // Sync INBOX last so it stays selected for IDLE or NOOP polling. Fetch only
            // reported flag changes when CONDSTORE is absent to avoid scanning all flags.
            match sync::sync_inbox(engine, session, account, changed_flags).await {
                Ok(true) if session.can_idle() => Ok(Wait::Idle),
                Ok(true) => Ok(Wait::Poll),
                Ok(false) => Ok(Wait::NoInbox),
                Err(e) if e.is_refusal() => {
                    tracing::warn!(%account, error = %e, "can't sync INBOX");
                    Ok(Wait::InboxFailed)
                }
                Err(e) => Err(e),
            }
        })
        .await
}
