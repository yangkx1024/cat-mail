//! Background body prefetching so full-text local search covers unopened messages
//! ([`MailClientBuilder::prefetch_bodies`](crate::MailClientBuilder::prefetch_bodies)).
//!
//! Architecture and scheduling:
//! - One task per account runs on a dedicated connection so pooled connections remain free
//!   for user-opened messages. It starts once all folders sync (and re-sync after sleep),
//!   fetches newest messages first (deferring Trash and Junk until last), and idles until
//!   new account events arrive.
//! - Small messages download whole; larger ones fetch only text parts (deferring
//!   attachments until opened; see [`body`]).
//! - Each account tracks daily downloaded bytes in SQLite against a budget (stricter when
//!   server limits are unknown). If the server reports an over-limit error (such as Gmail
//!   or NetEase), prefetch pauses for 24 hours across restarts.
//! - Individual message refusals are backed off per message; [`REFUSED_IN_A_ROW`]
//!   consecutive refusals pause the task for [`IDLE`]. Like background sync, the task
//!   holds only a weak engine reference so dropping the last client stops it cleanly.
//! - Newly synced mail uses [`Arrivals`] on sync's own connection (within the same daily
//!   budget), and rule evaluation fetches needed bodies even earlier via [`ahead`].
//!   Concurrent prefetch and sync passes may overshoot the daily budget by at most one
//!   batch before the next check reads the updated total.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use catmail_proto::imap::{self, Session};
use catmail_store::{Db, Messages, NewBody, Usage};
use catmail_types::{AccountId, Event, FolderId, MessageId};
use tokio::sync::broadcast::{
    self,
    error::{RecvError, TryRecvError},
};

use crate::body::content;
use crate::body::{self, Limits};
use crate::engine::Engine;
use crate::engine::downloading::{Claim, Claimed};
use crate::engine::settings::BodyPrefetch;
use crate::task::{Cancellation, backoff, blocking, now};
use crate::{Error, Result, engine::connection};

const MAX_RETRY: Duration = Duration::from_secs(30 * 60);

/// Idle wait duration before retrying previously refused messages when no account events
/// arrive.
const IDLE: Duration = Duration::from_secs(60 * 60);

/// Consecutive server refusals before pausing prefetch for [`IDLE`].
const REFUSED_IN_A_ROW: u32 = 3;

/// Pause duration after an over-limit alert, matching Gmail and NetEase lockout windows.
const OVER_LIMIT: Duration = Duration::from_secs(24 * 60 * 60);

/// Spawns the background prefetch task for `account` if enabled; must run on the engine
/// runtime.
pub(crate) fn spawn(engine: &Arc<Engine>, account: AccountId) {
    if let Some(settings) = engine.settings().prefetch {
        tokio::spawn(task(engine, account, settings));
    }
}

pub(crate) fn task(
    engine: &Arc<Engine>,
    account: AccountId,
    settings: BodyPrefetch,
) -> impl Future<Output = ()> + Send + 'static {
    run(Arc::downgrade(engine), account, settings)
}

/// Next scheduling action after a prefetch iteration.
enum Next {
    Now,
    /// Wait until a full-account sync completes or an account event arrives.
    Synced,
    /// Wait for an account event or until the timeout elapses.
    News(Duration),
    Sleep(Duration),
}

/// Outcome of a single prefetch batch.
enum Batch {
    /// More eligible messages may remain.
    More,
    Done,
    /// Daily download budget exhausted.
    Spent,
    /// Paused after repeated refusals or a server download-limit alert.
    Paused(Duration),
}

/// Runs the background body prefetch loop for `account` until removed or engine shutdown.
async fn run(engine: Weak<Engine>, account: AccountId, settings: BodyPrefetch) {
    let Some((mut events, synced, mut cancellation, mut closing)) = engine.upgrade().map(|e| {
        (
            e.subscribe(),
            e.synced_signal(account),
            e.cancellation(account),
            e.closing(),
        )
    }) else {
        return;
    };
    let mut session = None;
    // Folders whose `UIDVALIDITY` changed; skipped until the next sync rebuilds them.
    let mut skip = HashSet::new();
    // Timestamp of the last rejected login; waits for a full sync after this time.
    let mut rejected_at = None;
    let mut failures = 0;
    // Consecutive message refusals tracked across batches.
    let mut refused = 0;
    // Tracks whether any body was fetched since last reporting completion.
    let mut busy = false;
    tracing::info!(%account, whole_limit = settings.whole_limit,
        gmail_daily_budget = settings.gmail_daily_budget,
        daily_budget = settings.daily_budget, "prefetching bodies in the background");
    loop {
        // Drain pending events so we only react to events emitted after this check.
        while !matches!(
            events.try_recv(),
            Err(TryRecvError::Empty | TryRecvError::Closed)
        ) {}
        let synced = synced.notified();
        tokio::pin!(synced);
        synced.as_mut().enable();
        let Some(strong) = engine.upgrade() else {
            return;
        };
        if cancellation.is_cancelled() {
            return;
        }
        let next = if !may_start(&strong, account, rejected_at) {
            tracing::debug!(%account, "prefetch waits for every folder to be synced");
            session = None;
            Next::Synced
        } else {
            let result = batch(
                &strong,
                account,
                &settings,
                &mut session,
                &mut skip,
                &mut refused,
                &mut cancellation,
            )
            .await;
            if !matches!(result, Ok(Batch::More)) {
                // Close the dedicated connection while idle or paused.
                session = None;
            }
            if result.is_ok() {
                failures = 0;
            }
            match result {
                Ok(Batch::More) => {
                    busy = true;
                    Next::Now
                }
                Ok(Batch::Done) => {
                    if std::mem::take(&mut busy) {
                        tracing::info!(%account, "every body there is to prefetch is here");
                    }
                    Next::News(IDLE)
                }
                Ok(Batch::Spent) => Next::News(until_tomorrow()),
                Ok(Batch::Paused(wait)) => Next::Sleep(wait),
                Err(Error::AccountNotFound(_) | Error::Cancelled) => return,
                // Stop retrying rejected credentials until a sync succeeds.
                Err(e) if e.login_rejected() => {
                    tracing::warn!(%account, error = %e,
                        "login rejected; prefetch waits for a sync that gets through");
                    rejected_at = Some(Instant::now());
                    Next::Synced
                }
                Err(e) => {
                    failures += 1;
                    let delay = backoff(settings.retry, failures, MAX_RETRY);
                    tracing::warn!(%account, error = %e, kind = ?e.kind(), failures, ?delay,
                        "prefetch failed; trying again later");
                    Next::Sleep(delay)
                }
            }
        };
        drop(strong);
        let (wait, news, waiting_for_sync) = match next {
            Next::Now => continue,
            // Also wake on status events: after a rejected login, sync emits a status
            // update when login succeeds before `synced` fires.
            Next::Synced => (IDLE, true, true),
            Next::News(wait) => (wait, true, false),
            Next::Sleep(wait) => (wait, false, false),
        };
        tokio::select! {
            () = cancellation.cancelled() => return,
            () = closing.closed() => return,
            () = tokio::time::sleep(wait) => {}
            () = news_of(&mut events, account), if news => {}
            () = &mut synced, if waiting_for_sync => {}
        }
        // Retry skipped folders after waking, as sync may have refreshed them.
        skip.clear();
    }
}

/// Returns `true` if `account` finished a full sync since wake (and after `rejected_at`)
/// and is not waiting out a rejected login or rate limit.
fn may_start(engine: &Engine, account: AccountId, rejected_at: Option<Instant>) -> bool {
    !engine.waits_out(account)
        && engine
            .synced(account)
            .is_some_and(|at| rejected_at.is_none_or(|rejected| at > rejected))
}

/// Waits for a message or status event on `account`, or returns immediately on lag/close.
async fn news_of(events: &mut broadcast::Receiver<Event>, account: AccountId) {
    loop {
        match events.recv().await {
            Ok(
                Event::MessagesChanged { account: a, .. }
                | Event::AccountStatusChanged { account: a },
            ) if a == account => return,
            Ok(_) => {}
            Err(RecvError::Lagged(_) | RecvError::Closed) => return,
        }
    }
}

/// Batch fetch accumulator committed together.
#[derive(Default)]
struct Fetched {
    bodies: Vec<(MessageId, FolderId, NewBody)>,
    failed: Vec<MessageId>,
    bytes: u64,
    /// True if the server reported an over-limit alert during this batch.
    over_limit: bool,
}

/// Outcome of fetching a single message.
enum One {
    Body {
        folder: FolderId,
        body: NewBody,
        bytes: u64,
    },
    /// Already downloaded concurrently, claimed, or deleted.
    Skipped,
    /// Folder `UIDVALIDITY` changed on the server.
    Rebuilt(FolderId),
    /// Server refused to return this message.
    Refused(Error),
    /// Server reported the account exceeded its download limit.
    OverLimit(Error),
}

/// Daily prefetch allowance state for an account.
enum Allowance {
    /// Paused until the recorded lockout expires.
    Paused(Duration),
    /// Active until `used` reaches `budget`.
    Open { used: u64, budget: u64, gmail: bool },
}

impl Allowance {
    /// Computes today's [`Allowance`] from `settings`, `usage`, and `gmail` at `now`.
    fn of(settings: &BodyPrefetch, usage: &Usage, gmail: bool, now: i64) -> Self {
        if let Some(until) = usage.paused_until.filter(|&until| until > now) {
            return Self::Paused(Duration::from_secs((until - now) as u64));
        }
        let budget = if gmail {
            settings.gmail_daily_budget
        } else {
            settings.daily_budget
        };
        Self::Open {
            used: usage.bytes,
            budget,
            gmail,
        }
    }
}

/// Returns prefetch [`Limits`], capping whole-message downloads at `settings.whole_limit`
/// and text parts at the engine's interactive `whole_message_limit`.
fn limits(settings: &BodyPrefetch, engine: &Engine) -> Limits {
    Limits {
        whole: settings.whole_limit,
        text: engine.settings().tuning.whole_message_limit,
    }
}

/// Fetches the next batch of missing bodies on `session` and commits them.
///
/// Skips folders in `skip`, records rebuilt folders into `skip`, updates consecutive
/// `refused` counts, and still persists partial progress if a later fetch errors.
async fn batch(
    engine: &Arc<Engine>,
    account: AccountId,
    settings: &BodyPrefetch,
    session: &mut Option<Session>,
    skip: &mut HashSet<FolderId>,
    refused: &mut u32,
    cancellation: &mut Cancellation,
) -> Result<Batch> {
    let (now, day) = (now(), today());
    let (limit, skipped) = (settings.batch, skip.iter().copied().collect::<Vec<_>>());
    let (mut next, usage, gmail) = engine
        .read(move |db| {
            let prefetch = db.prefetch();
            let gmail = db.accounts().get(account)?.map(|a| a.gmail_server);
            Ok((
                prefetch.next(account, &skipped, now, limit)?,
                prefetch.usage(account, day)?,
                gmail,
            ))
        })
        .await?;
    let Some(gmail) = gmail else {
        return Err(Error::AccountNotFound(account.to_string()));
    };
    let (used, budget) = match Allowance::of(settings, &usage, gmail, now) {
        Allowance::Paused(wait) => {
            tracing::info!(%account, until = usage.paused_until, ?wait,
                "prefetch paused: the server said the account went over its download limit");
            return Ok(Batch::Paused(wait));
        }
        Allowance::Open { used, budget, .. } => (used, budget),
    };
    // Skip messages currently claimed by on-demand open or arrival fetch so the batch
    // does not spin on them repeatedly.
    next.retain(|&(id, _)| !engine.body_claimed(id));
    if next.is_empty() {
        return Ok(Batch::Done);
    }
    // Group the batch by folder to minimize `EXAMINE` switches while keeping newest-first
    // selection.
    next.sort_by_key(|&(_, folder)| folder);
    if used >= budget {
        tracing::debug!(%account, used, budget, "today's budget for prefetching is used up");
        return Ok(Batch::Spent);
    }
    let limits = limits(settings, engine);
    let began = Instant::now();
    let mut fetched = Fetched::default();
    let mut result = Ok(Batch::More);
    for (id, _) in next {
        if used + fetched.bytes >= budget {
            result = Ok(Batch::Spent);
            break;
        }
        match one(engine, account, session, id, limits, cancellation).await {
            Ok(One::Body {
                folder,
                body,
                bytes,
            }) => {
                fetched.bodies.push((id, folder, body));
                fetched.bytes += bytes;
                *refused = 0;
            }
            Ok(One::Skipped) => {
                tracing::debug!(%account, message_id = %id, "downloaded meanwhile, or gone");
            }
            Ok(One::Rebuilt(folder)) => {
                tracing::info!(%account, %folder,
                    "folder rebuilt on the server; left out until synced again");
                skip.insert(folder);
            }
            Ok(One::Refused(e)) => {
                tracing::warn!(%account, message_id = %id, error = %e, refused_in_a_row = *refused + 1,
                    "can't prefetch the body; trying it again later");
                fetched.failed.push(id);
                *refused += 1;
                if *refused >= REFUSED_IN_A_ROW {
                    *refused = 0;
                    tracing::warn!(%account, refused = REFUSED_IN_A_ROW, wait = ?IDLE,
                        "the server refuses message after message; prefetch paused");
                    result = Ok(Batch::Paused(IDLE));
                    break;
                }
            }
            Ok(One::OverLimit(e)) => {
                over_limit(account, id, &e, used + fetched.bytes, budget, gmail);
                fetched.over_limit = true;
                result = Ok(Batch::Paused(OVER_LIMIT));
                break;
            }
            Err(e) => {
                tracing::debug!(%account, message_id = %id, error = %e,
                    "prefetch stopped at a failure that isn't the message's");
                result = Err(e);
                break;
            }
        }
    }
    let (count, bytes, failed) = (fetched.bodies.len(), fetched.bytes, fetched.failed.len());
    store(engine, account, now, day, fetched).await?;
    if count > 0 || failed > 0 {
        tracing::info!(%account, count, failed, bytes, used_today = used + bytes, budget,
            took = ?began.elapsed(), "prefetched bodies");
    }
    if matches!(result, Ok(Batch::Spent)) {
        tracing::info!(%account, used_today = used + bytes, budget, gmail,
            "today's budget for prefetching bodies is used up; going on tomorrow (UTC)");
    }
    result
}

fn over_limit(account: AccountId, id: MessageId, e: &Error, used: u64, budget: u64, gmail: bool) {
    tracing::warn!(%account, message_id = %id, error = %e, wait = ?OVER_LIMIT,
        used_today = used, budget, gmail,
        "the server says the account went over its download limit; prefetch paused");
}

/// Fetches and parses a single body, dropping `session` if an error breaks the connection.
async fn one(
    engine: &Arc<Engine>,
    account: AccountId,
    session: &mut Option<Session>,
    id: MessageId,
    limits: Limits,
    cancellation: &mut Cancellation,
) -> Result<One> {
    let Some(location) = engine.read(move |db| db.messages().location(id)).await? else {
        return Ok(One::Skipped);
    };
    // Skip if downloaded or claimed while building the batch.
    if location.downloaded || engine.body_claimed(id) {
        return Ok(One::Skipped);
    }
    let folder = location.folder;
    let result = tokio::select! {
        result = connection::on_session(engine, account, session, {
            let engine = engine.clone();
            async move |s| body::fetch_body(&engine, s, &location, limits).await
        }) => result,
        () = cancellation.cancelled() => Err(Error::Cancelled),
    };
    if let Err(e) = &result
        && e.breaks_connection()
    {
        *session = None;
    }
    outcome(engine, account, id, folder, result).await
}

/// Parses a fetched payload into [`One`], separating per-message errors from account or
/// connection failures.
async fn outcome(
    engine: &Arc<Engine>,
    account: AccountId,
    id: MessageId,
    folder: FolderId,
    fetched: Result<(content::Fetched, body::Took)>,
) -> Result<One> {
    match fetched {
        Ok((fetched, took)) => {
            let bytes = fetched.len();
            tracing::debug!(%account, message_id = %id, %folder, bytes,
                whole = matches!(fetched, content::Fetched::Whole(_)), examine = ?took.examine,
                fetch = ?took.fetch, "prefetched a body");
            let storage = engine.storage();
            let body = blocking(move || content::parse(&storage, fetched)).await?;
            Ok(One::Body {
                folder,
                body,
                bytes,
            })
        }
        Err(e @ Error::OverLimit(_)) => Ok(One::OverLimit(e)),
        Err(e) if body::folder_rebuilt(&e) => Ok(One::Rebuilt(folder)),
        Err(Error::OutOfSync(_) | Error::MessageNotFound(_)) => Ok(One::Skipped),
        // Server refused the message or omitted its body despite reporting it present.
        Err(e) if e.is_refusal() || matches!(e.imap(), Some(imap::Error::Protocol(_))) => {
            Ok(One::Refused(e))
        }
        Err(e) => Err(e),
    }
}

/// Claims newly arrived messages (`Event::NewMail`) so sync can fetch their bodies
/// immediately on its already-open connection via [`fetch`](Self::fetch) instead of
/// waiting for the background task to connect.
///
/// Claims up to one batch (newest first) before emitting notifications, so user opens
/// wait on this fetch and background prefetch skips them. Empty when prefetch is disabled.
pub(crate) struct Arrivals {
    claimed: Vec<(MessageId, Claimed)>,
    room: usize,
}

impl Arrivals {
    pub fn new(engine: &Engine) -> Self {
        Self {
            claimed: Vec::new(),
            room: engine
                .settings()
                .prefetch
                .map_or(0, |settings| settings.batch),
        }
    }

    /// Claims up to `self.room` messages before they are announced.
    pub fn claim(&mut self, engine: &Engine, messages: &[MessageId]) {
        for &id in messages {
            if self.claimed.len() >= self.room {
                return;
            }
            if let Claim::Mine(claimed) = engine.claim_body(id) {
                self.claimed.push((id, claimed));
            }
        }
    }

    /// Fetches and stores claimed bodies on sync's open `session` within the daily
    /// prefetch budget, returning an error only if the connection becomes unusable.
    pub async fn fetch(
        self,
        engine: &Arc<Engine>,
        session: &mut Session,
        account: AccountId,
    ) -> Result<()> {
        let Some(settings) = engine.settings().prefetch else {
            return Ok(());
        };
        if self.claimed.is_empty() || engine.waits_out(account) {
            return Ok(());
        }
        let (now, day) = (now(), today());
        let (usage, gmail) = engine
            .read(move |db| {
                let gmail = db.accounts().get(account)?.map(|a| a.gmail_server);
                Ok((db.prefetch().usage(account, day)?, gmail))
            })
            .await?;
        let Some(gmail) = gmail else {
            return Ok(());
        };
        let Allowance::Open {
            mut used,
            budget,
            gmail,
        } = Allowance::of(&settings, &usage, gmail, now)
        else {
            return Ok(());
        };
        let limits = limits(&settings, engine);
        for (id, _claimed) in self.claimed {
            if used >= budget {
                tracing::debug!(%account, used, budget,
                    "today's budget for prefetching is used up; new mail waits to be opened");
                return Ok(());
            }
            let Some(location) = engine.read(move |db| db.messages().location(id)).await? else {
                continue;
            };
            if location.downloaded {
                continue;
            }
            let folder = location.folder;
            let result = body::fetch_body(engine, session, &location, limits).await;
            let mut fetched = Fetched::default();
            // Return connection-breaking errors so sync tears down the session.
            let broke = match outcome(engine, account, id, folder, result).await {
                Ok(One::Body {
                    folder,
                    body,
                    bytes,
                }) => {
                    fetched.bodies.push((id, folder, body));
                    fetched.bytes = bytes;
                    None
                }
                Ok(One::Skipped | One::Rebuilt(_)) => None,
                Ok(One::Refused(e)) => {
                    tracing::warn!(%account, message_id = %id, error = %e,
                        "can't fetch new mail's body; trying it again later");
                    fetched.failed.push(id);
                    e.breaks_connection().then_some(e)
                }
                Ok(One::OverLimit(e)) => {
                    over_limit(account, id, &e, used, budget, gmail);
                    fetched.over_limit = true;
                    Some(e)
                }
                Err(e) if e.breaks_connection() => Some(e),
                Err(e) => {
                    tracing::info!(%account, message_id = %id, error = %e,
                        "couldn't fetch new mail's body; left to the prefetch");
                    None
                }
            };
            let bytes = fetched.bytes;
            let stored = !fetched.bodies.is_empty();
            store(engine, account, now, day, fetched).await?;
            used += bytes;
            if stored {
                tracing::info!(%account, message_id = %id, bytes, used_today = used, budget,
                    "fetched new mail's body as it arrived");
            }
            if let Some(e) = broke {
                return Err(e);
            }
        }
        Ok(())
    }
}

/// Arriving message bodies pre-fetched by [`ahead`] so sync rules can inspect body text
/// when committing headers via [`store`](Self::store).
#[derive(Default)]
pub(crate) struct Ahead {
    bodies: Vec<(u32, NewBody)>,
    bytes: u64,
    /// True if the server reported an over-limit alert.
    over_limit: bool,
    /// Connection-breaking error encountered after partial fetches; sync commits stored
    /// bodies first, then returns this error.
    pub broke: Option<Error>,
}

/// Fetches bodies for `wanted` `(uid, RFC822.SIZE)` messages on sync's open `session`
/// within the daily budget (using default limits even if background prefetch is off so
/// server download limits are still respected).
///
/// Skips refused or over-budget messages; stores any connection-breaking error in
/// [`Ahead::broke`] and propagates only database failures.
pub(crate) async fn ahead(
    engine: &Arc<Engine>,
    session: &mut Session,
    account: AccountId,
    wanted: &[(u32, Option<u32>)],
) -> Result<Ahead> {
    let mut ahead = Ahead::default();
    if wanted.is_empty() {
        return Ok(ahead);
    }
    let settings = engine.settings().prefetch.unwrap_or_default();
    let day = today();
    let (usage, gmail) = engine
        .read(move |db| {
            let gmail = db.accounts().get(account)?.map(|a| a.gmail_server);
            Ok((db.prefetch().usage(account, day)?, gmail))
        })
        .await?;
    let Some(gmail) = gmail else {
        return Ok(ahead);
    };
    let (mut used, budget, gmail) = match Allowance::of(&settings, &usage, gmail, now()) {
        Allowance::Open {
            used,
            budget,
            gmail,
        } => (used, budget, gmail),
        Allowance::Paused(wait) => {
            tracing::info!(%account, ?wait, messages = wanted.len(),
                "the server's download limit was reached; rules go without arriving mail's bodies");
            return Ok(ahead);
        }
    };
    let (limits, began) = (limits(&settings, engine), Instant::now());
    for &(uid, size) in wanted {
        if used >= budget {
            tracing::info!(%account, used, budget,
                "today's budget for bodies is used up; rules go without arriving mail's bodies");
            break;
        }
        match body::fetch(session, uid, size, limits).await {
            Ok(Some(fetched)) => {
                let bytes = fetched.len();
                let storage = engine.storage();
                let body = blocking(move || content::parse(&storage, fetched)).await?;
                ahead.bodies.push((uid, body));
                (ahead.bytes, used) = (ahead.bytes + bytes, used + bytes);
            }
            // Expunged before fetch; header sync skips it as well.
            Ok(None) => {}
            Err(e @ Error::OverLimit(_)) => {
                tracing::warn!(%account, uid, error = %e, wait = ?OVER_LIMIT,
                    used_today = used, budget, gmail,
                    "the server says the account went over its download limit; prefetch paused");
                ahead.over_limit = true;
                ahead.broke = Some(e);
                break;
            }
            Err(e) if e.breaks_connection() => {
                ahead.broke = Some(e);
                break;
            }
            Err(e) => {
                tracing::warn!(%account, uid, error = %e,
                    "can't fetch arriving mail's body; rules go without it");
            }
        }
    }
    tracing::info!(%account, wanted = wanted.len(), fetched = ahead.bodies.len(),
        bytes = ahead.bytes, took = ?began.elapsed(), "fetched arriving mail's bodies for the rules");
    Ok(ahead)
}

impl Ahead {
    /// Stores pre-fetched bodies alongside newly inserted message rows in `folder` and
    /// records daily budget usage in the same transaction.
    pub fn store(
        &self,
        db: &Db<'_>,
        messages: &Messages<'_>,
        account: AccountId,
        folder: FolderId,
    ) -> catmail_store::Result<()> {
        let uids: Vec<u32> = self.bodies.iter().map(|(uid, _)| *uid).collect();
        let rows: HashMap<u32, MessageId> = messages.at_uids(folder, &uids)?.into_iter().collect();
        for (uid, body) in &self.bodies {
            if let Some(&id) = rows.get(uid) {
                messages.store_body(id, body)?;
            }
        }
        if self.bytes > 0 || self.over_limit {
            let now = now();
            db.prefetch()
                .add_used(account, now.div_euclid(DAY), self.bytes)?;
            if self.over_limit {
                db.prefetch()
                    .pause(account, now + OVER_LIMIT.as_secs() as i64)?;
            }
        }
        Ok(())
    }
}

/// Commits a batch in one write transaction and emits folder change events.
async fn store(
    engine: &Arc<Engine>,
    account: AccountId,
    now: i64,
    day: i64,
    fetched: Fetched,
) -> Result<()> {
    if fetched.bodies.is_empty() && fetched.failed.is_empty() && !fetched.over_limit {
        return Ok(());
    }
    let changed = engine
        .write(move |db| {
            let messages = db.messages();
            let mut changed = BTreeSet::new();
            for (id, folder, body) in &fetched.bodies {
                // Skip if opened concurrently or deleted.
                if messages.store_body(*id, body)? {
                    changed.insert(*folder);
                }
            }
            // Include Gmail labels (and Starred) that display these messages.
            changed.extend(messages.touched_labels());
            for &id in &fetched.failed {
                db.prefetch().failed(id, now)?;
            }
            db.prefetch().add_used(account, day, fetched.bytes)?;
            if fetched.over_limit {
                let until = now + OVER_LIMIT.as_secs() as i64;
                db.prefetch().pause(account, until)?;
            }
            Ok(changed)
        })
        .await?;
    for folder in changed {
        // Snippets and attachment flags updated.
        engine.emit(Event::MessagesChanged { account, folder });
    }
    Ok(())
}

const DAY: i64 = 24 * 60 * 60;

/// Returns the current UTC day number since the Unix epoch.
fn today() -> i64 {
    now().div_euclid(DAY)
}

/// Returns the duration remaining until the next UTC midnight.
fn until_tomorrow() -> Duration {
    Duration::from_secs((DAY - now().rem_euclid(DAY)) as u64)
}
