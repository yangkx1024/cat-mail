//! Outbox processing: queueing drafts, sending over SMTP, and saving copies to Sent.
//!
//! Queueing builds the complete MIME message once and stores it as a blob so every retry
//! sends the exact same bytes. Each entry advances under the account's send permit,
//! committing each state transition before starting the next step:
//!
//! - `queued` → `sending` (counts as one attempt) → `MAIL` / `RCPT` / `DATA` and body.
//!   Failures here cannot have delivered the message: transient errors return the entry
//!   to `queued` with backoff, while permanent refusals or the [`MAX_ATTEMPTS`]th failure
//!   mark it `failed`.
//! - `unknown` is durably committed *before* sending the final `.` of `DATA`. A `250`
//!   reply transitions the entry to `accepted`; an explicit SMTP refusal returns it to
//!   `queued` or `failed`; a lost connection, timeout, or crash leaves it `unknown` so
//!   only the user can decide whether to resend.
//! - `accepted` → `APPEND` to Sent (immediately, then retried with backoff up to
//!   [`MAX_ATTEMPTS`] failures before marking `unsaved`). Before appending on a retry,
//!   the engine checks whether an earlier attempt already landed in Sent. Gmail's SMTP
//!   server saves sent mail automatically, so `APPEND` is skipped there.

use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::Duration;

use catmail_proto::imap::Session;
use catmail_proto::smtp;
use catmail_store::{Db, DraftSnapshot, NewOutboxEntry, Outbox, OutboxJob, Touched};
use catmail_types::{
    Account, AccountId, Address, BlobHash, Draft, DraftId, ErrorKind, Event, Flags, FlushReport,
    FolderRole, Identity, IdentityId, OutboxEntry, OutboxId, OutboxStatus, ReportedError,
};
use futures_util::future::join_all;
use tokio::sync::Notify;

use crate::engine::connection::with_session;
use crate::engine::connection::{self, SendAs, SmtpLogin};
use crate::engine::status::Activity;
use crate::engine::{Engine, Permit};
use crate::task::{Closing, blocking, now};
use crate::{Error, Result, body, drafts, drafts::addresses, engine::events, sync};

/// Initial retry delay, doubled on consecutive failures up to [`MAX_BACKOFF`].
const FIRST_BACKOFF: i64 = 30;
const MAX_BACKOFF: i64 = 30 * 60;
/// Maximum automatic attempts per step (sending or saving to Sent) before requiring
/// user intervention, since three consecutive failures rarely self-recover immediately.
const MAX_ATTEMPTS: u32 = 3;
/// Delay before the first retry of an unreachable server after system wake (see
/// [`Failures::retry_in`](crate::engine::status::Failures::retry_in)).
const RETRY_AFTER_WAKE: i64 = 2;

/// Snapshot of a draft as queueing would send it, returned by
/// [`MailClient::preview_send`](crate::MailClient::preview_send) so the user can confirm
/// before another caller (such as an AI agent) sends it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendPreview {
    pub draft: Draft,
    pub from: Address,
    /// Revision token passed back to
    /// [`MailClient::send_previewed`](crate::MailClient::send_previewed).
    pub revision: DraftRevision,
}

/// Revision token for a draft; editing its content, attachments, or sending identity
/// produces a new revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DraftRevision(i64);

/// Returns a preview of `id` as it would be sent, failing if it is not sendable or is
/// open in an editor.
pub(crate) async fn preview(engine: &Arc<Engine>, id: DraftId) -> Result<SendPreview> {
    let (snapshot, sender) = sending(engine, id).await?;
    sendable(id, &snapshot, &sender)?;
    drafts::not_open_elsewhere(&engine.editing(), id, None)?;
    Ok(SendPreview {
        revision: DraftRevision(snapshot.revision),
        draft: snapshot.draft,
        from: sender,
    })
}

/// Loads the draft snapshot and its resolved sender address.
async fn sending(engine: &Arc<Engine>, id: DraftId) -> Result<(DraftSnapshot, Address)> {
    engine
        .read(move |db| connection::draft_sender(db, id))
        .await?
        .ok_or(Error::DraftNotFound(id))
}

/// Validates that `snapshot` can be queued and returns its deduplicated envelope
/// recipients.
fn sendable(id: DraftId, snapshot: &DraftSnapshot, sender: &Address) -> Result<Vec<String>> {
    if let Some(outbox) = snapshot.draft.outbox {
        return Err(Error::Conflict(format!(
            "draft {id} is already in the outbox (entry {outbox})"
        )));
    }
    // Validate sender because it goes into `MAIL FROM` and the `Message-ID` domain.
    addresses::check_address(&sender.email)?;
    let content = &snapshot.draft.content;
    addresses::validate(content)?;
    let recipients = envelope_recipients(content.recipients());
    if recipients.is_empty() {
        return Err(Error::InvalidInput("the draft has no recipients".into()));
    }
    Ok(recipients)
}

/// Freezes `id` into an outbox entry with a built MIME message (`Message-ID` and `Date`),
/// locking the draft until the entry finishes or is cancelled.
///
/// Rejects the request if another editor (besides `editor`) holds the draft open, or if
/// `previewed` does not match the current draft revision. Both checks repeat inside the
/// queueing transaction.
pub(crate) async fn queue_draft(
    engine: &Arc<Engine>,
    id: DraftId,
    editor: Option<DraftId>,
    previewed: Option<DraftRevision>,
    scheduled_at: Option<i64>,
) -> Result<OutboxEntry> {
    let (snapshot, sender) = sending(engine, id).await?;
    let account_id = snapshot.draft.account_id;
    if previewed.is_some_and(|r| r.0 != snapshot.revision) {
        return Err(Error::Conflict(format!(
            "draft {id} changed since it was shown; it has to be confirmed again"
        )));
    }
    let recipients = sendable(id, &snapshot, &sender)?;
    let editing = engine.editing();
    // Check edit locks before reading attachments to build the message.
    drafts::not_open_elsewhere(&editing, id, editor)?;

    let message_id = drafts::new_message_id(&sender.email);
    let (revision, subject) = (snapshot.revision, snapshot.draft.content.subject.clone());
    let envelope_from = sender.email.clone();
    let raw = blocking({
        let (storage, message_id) = (engine.storage(), message_id.clone());
        move || {
            let raw = drafts::build(
                &storage,
                &sender,
                &snapshot,
                &message_id,
                drafts::Destination::Smtp,
            )?;
            storage.put_bytes(&raw)
        }
    })
    .await?;
    let entry = NewOutboxEntry {
        account: account_id,
        draft: id,
        revision,
        raw,
        message_id,
        subject,
        envelope_from,
        recipients,
        scheduled_at,
    };
    let entry = engine
        .write(move |db| {
            drafts::not_open_elsewhere(&editing, id, editor)?;
            let id = db.outbox().queue(&entry, now())?;
            db.outbox().get(id)
        })
        .await?
        .expect("just queued");
    // Release any draft-sync debounce; the outbox now owns the draft.
    engine.draft_gone(account_id, id);
    engine.emit(Event::DraftsChanged {
        account: account_id,
    });
    engine.emit(Event::OutboxChanged {
        account: account_id,
    });
    engine.kick_outbox();
    Ok(entry)
}

/// Flushes `account`'s outbox: sends queued entries, saves each accepted message to Sent,
/// and retries earlier pending saves.
///
/// When `due_only` is true, processes only entries whose backoff has elapsed. Unreachable
/// SMTP servers postpone entries and record errors in the returned report rather than
/// failing the call.
pub(crate) async fn flush(
    engine: Arc<Engine>,
    account: AccountId,
    due_only: bool,
) -> Result<FlushReport> {
    let permit = idle_outbox(&engine, account).await?;
    permit.run(run(&engine, account, due_only)).await
}

async fn run(engine: &Arc<Engine>, account: AccountId, due_only: bool) -> Result<FlushReport> {
    let mut report = FlushReport::default();
    let outcome = pass(engine, account, due_only, &mut report).await;
    // Emit an event even on error if any entries changed earlier in the pass.
    if !report.entries.is_empty() || outcome.is_err() {
        engine.emit(Event::OutboxChanged { account });
    }
    outcome.map(|()| report)
}

/// Executes one flush pass and populates `report` as entries progress.
async fn pass(
    engine: &Arc<Engine>,
    account: AccountId,
    due_only: bool,
    report: &mut FlushReport,
) -> Result<()> {
    let pending = |status| {
        let due = due_only.then(now);
        engine.read(move |db| db.outbox().pending(account, status, due))
    };
    // Send each SMTP login's entries concurrently so one unreachable server does not block
    // the others.
    let routes = routes(engine, account, pending(OutboxStatus::Queued).await?).await?;
    let sent = join_all(routes.into_iter().map(|route| async move {
        let mut report = FlushReport::default();
        let outcome = send_route(engine, account, route, &mut report).await;
        (report, outcome)
    }))
    .await;
    let mut outcome = Ok(());
    for (part, result) in sent {
        report.entries.extend(part.entries);
        report.errors.extend(part.errors);
        outcome = outcome.and(result);
    }
    report.entries.sort_by_key(|e| e.id);
    outcome?;

    // Retry Sent saves from earlier passes; entries accepted in this pass were already tried.
    for (id, _) in pending(OutboxStatus::Accepted).await? {
        if report.entries.iter().any(|e| e.id == id) {
            continue;
        }
        let Some(job) = engine
            .write_durable(move |db| db.outbox().begin_save(id))
            .await?
        else {
            continue;
        };
        report.entries.extend(save_one(engine, job, None).await?);
    }
    Ok(())
}

/// Queued entries grouped under one SMTP login, ordered oldest first.
struct Route {
    /// SMTP login configuration, or the identity and error explaining why it is missing.
    login: std::result::Result<SmtpLogin, (SendAs, Error)>,
    entries: Vec<OutboxId>,
}

/// Groups queued entries by the SMTP login that sends them.
async fn routes(
    engine: &Arc<Engine>,
    account: AccountId,
    queued: Vec<(OutboxId, IdentityId)>,
) -> Result<Vec<Route>> {
    let mut identities: Vec<_> = queued.iter().map(|&(_, identity)| identity).collect();
    identities.sort_unstable();
    identities.dedup();
    let logins = connection::smtp_logins(engine, account, identities).await?;
    let mut route_of = HashMap::new();
    for (route, login) in logins.iter().enumerate() {
        match login {
            Ok(login) => route_of.extend(login.identities().map(|i| (i.id, route))),
            Err((identity, _)) => route_of.extend([(identity.id, route)]),
        }
    }
    let mut routes: Vec<_> = logins
        .into_iter()
        .map(|login| Route {
            login,
            entries: Vec::new(),
        })
        .collect();
    for (id, identity) in queued {
        routes[route_of[&identity]].entries.push(id);
    }
    Ok(routes)
}

/// Sends all entries in `route`, reusing one SMTP connection across messages.
async fn send_route(
    engine: &Arc<Engine>,
    account: AccountId,
    route: Route,
    report: &mut FlushReport,
) -> Result<()> {
    let mut login = match route.login {
        Ok(login) => login,
        Err((identity, e)) => {
            if let Smtp::Down(down) = connected(engine, account, &[identity], Err(e), report)? {
                for id in route.entries {
                    down.postpone(engine, id, report).await?;
                }
            }
            return Ok(());
        }
    };
    let identities: Vec<_> = login.identities().cloned().collect();
    let mut smtp = Smtp::None;
    for id in route.entries {
        if let Smtp::None = smtp {
            // Connect before incrementing attempts: connection or login errors belong to the
            // sender configuration, not this message.
            let session = login.connect(engine).await;
            smtp = connected(engine, account, &identities, session, report)?;
        }
        let session = match &mut smtp {
            Smtp::Up(session) => session,
            Smtp::Down(down) => {
                down.postpone(engine, id, report).await?;
                continue;
            }
            Smtp::None => unreachable!("connected above"),
        };
        let Some(job) = engine.write(move |db| db.outbox().begin_send(id)).await? else {
            continue; // Entry was cancelled concurrently.
        };
        let (entry, usable) = send_one(engine, session, job).await?;
        report.entries.extend(entry);
        if !usable {
            smtp = Smtp::None;
        }
    }
    if let Smtp::Up(session) = smtp {
        session.quit().await;
    }
    Ok(())
}

/// Records the connection outcome for each of `identities` and returns the resulting
/// [`Smtp`] state.
fn connected(
    engine: &Arc<Engine>,
    account: AccountId,
    identities: &[SendAs],
    connected: Result<smtp::Session>,
    report: &mut FlushReport,
) -> Result<Smtp> {
    // Shared logins inherit the longest backoff among their identities.
    let secs = |s: i64| Duration::from_secs(s as u64);
    let retry_in = identities
        .iter()
        .map(|i| engine.report(account, Activity::Send(i.id, &i.email), &connected))
        .map(|f| {
            f.retry_in(
                secs(RETRY_AFTER_WAKE),
                secs(FIRST_BACKOFF),
                secs(MAX_BACKOFF),
            )
        })
        .max()
        .unwrap_or_default();
    match connected {
        Ok(session) => Ok(Smtp::Up(session)),
        Err(e @ (Error::Cancelled | Error::AccountNotFound(_))) => Err(e),
        Err(e) => {
            let ids: Vec<_> = identities.iter().map(|i| i.id).collect();
            tracing::info!(%account, identities = ?ids, error = %e, "can't reach the SMTP server");
            let error = ReportedError::from(&e);
            for identity in identities {
                report.errors.insert(identity.id, error.clone());
            }
            Ok(Smtp::Down(Down {
                error: error.message,
                next: now() + retry_in.as_secs() as i64,
            }))
        }
    }
}

/// Acquires `account`'s send permit and recovers any interrupted `sending` entries.
///
/// Any entry still marked `sending` once the permit is held crashed or was cancelled
/// before reaching the final dot (which would have transitioned it to `unknown`), so it
/// safely returns to `queued`.
async fn idle_outbox(engine: &Arc<Engine>, account: AccountId) -> Result<Permit> {
    let permit = engine.send_permit(account).await;
    let requeued = engine
        .write(move |db| db.outbox().recover_interrupted(Some(account), now()))
        .await?;
    if requeued > 0 {
        tracing::info!(%account, requeued, "requeued sends that were left unfinished");
        engine.emit(Event::OutboxChanged { account });
    }
    Ok(permit)
}

/// SMTP connection state for a route during a single flush pass.
enum Smtp {
    /// Not yet connected, or reset after a fatal connection error.
    None,
    Up(smtp::Session),
    /// Connection failed; remaining entries on this route are postponed.
    Down(Down),
}

/// Recorded connection failure and next retry timestamp.
struct Down {
    error: String,
    next: i64,
}

impl Down {
    /// Postpones `id` using the shared failure backoff and appends it to `report`.
    async fn postpone(
        &self,
        engine: &Arc<Engine>,
        id: OutboxId,
        report: &mut FlushReport,
    ) -> Result<()> {
        let (error, next) = (self.error.clone(), self.next);
        let postponed = record(engine, id, move |o| o.postpone(id, next, &error));
        report.entries.extend(postponed.await?);
        Ok(())
    }
}

/// Result of a single SMTP send attempt.
enum Outcome {
    /// Server accepted the message; carries the raw bytes so Sent save can reuse them.
    Accepted(Vec<u8>),
    /// Failure occurred before delivery was possible; entry may be retried or failed.
    NotSent(Error),
    /// Failure occurred after sending the final dot; delivery outcome is unknown.
    Unknown(Error),
    /// Outbox entry disappeared (account removed); nothing left to record.
    Gone,
}

/// Runs `transition` and returns the updated entry, or `None` if the entry was removed.
async fn record(
    engine: &Arc<Engine>,
    id: OutboxId,
    transition: impl FnOnce(&Outbox<'_>) -> catmail_store::Result<bool> + Send + 'static,
) -> Result<Option<OutboxEntry>> {
    engine
        .write(move |db| {
            transition(&db.outbox())?;
            db.outbox().get(id)
        })
        .await
}

/// Executes one send attempt, immediately saving to Sent if accepted, and returns the
/// resulting entry alongside whether `session` remains usable.
async fn send_one(
    engine: &Arc<Engine>,
    session: &mut smtp::Session,
    job: OutboxJob,
) -> Result<(Option<OutboxEntry>, bool)> {
    let (id, account, attempts) = (job.entry.id, job.entry.account_id, job.entry.attempts);
    let now = now();
    let (outcome, usable) = attempt_send(engine, session, &job).await;
    let entry = match outcome {
        Outcome::Accepted(raw) => {
            // Durably record acceptance and increment the Sent-save attempt counter; see
            // `attempt_save`.
            let (save, replied) = engine
                .write_durable(move |db| {
                    let replied = db.mark_outbox_accepted(id, now)?.unwrap_or_default();
                    Ok((db.outbox().begin_save(id)?, replied))
                })
                .await?;
            tracing::info!(%id, %account, "message sent");
            engine.emit(Event::MessageSent {
                account,
                outbox: id,
            });
            events::announce(engine, &replied);
            match save {
                Some(job) => save_one(engine, job, Some(raw)).await,
                None => engine.read(move |db| db.outbox().get(id)).await,
            }
        }
        Outcome::NotSent(e) => {
            let error = e.to_string();
            match next_attempt(now, attempts).filter(|_| !is_permanent(&e)) {
                Some(next) => {
                    tracing::info!(%id, %error, "sending failed; will retry");
                    record(engine, id, move |o| o.requeue(id, next, &error)).await
                }
                None => {
                    tracing::warn!(%id, %attempts, %error, "message not sent; giving up");
                    record(engine, id, move |o| o.fail(id, &error)).await
                }
            }
        }
        Outcome::Unknown(e) => {
            tracing::warn!(%id, error = %e, "no answer to the end of the message; outcome unknown");
            let error = e.to_string();
            record(engine, id, move |o| o.mark_unknown(id, Some(&error))).await
        }
        Outcome::Gone => Ok(None),
    };
    Ok((entry?, usable))
}

/// Reads the queued blob and runs one SMTP transaction, returning the outcome and
/// whether `session` remains usable.
async fn attempt_send(
    engine: &Arc<Engine>,
    session: &mut smtp::Session,
    job: &OutboxJob,
) -> (Outcome, bool) {
    match read_raw(engine, job.raw.clone()).await {
        Ok(raw) => transact(engine, session, job, raw).await,
        Err(e) => (Outcome::NotSent(e), true),
    }
}

/// Runs one SMTP transaction, returning the outcome and whether `session` remains usable.
async fn transact(
    engine: &Arc<Engine>,
    session: &mut smtp::Session,
    job: &OutboxJob,
    raw: Vec<u8>,
) -> (Outcome, bool) {
    let sent = async {
        session
            .begin(&job.envelope_from, &job.entry.recipients, &raw)
            .await?;
        session.write_message(&raw).await
    };
    if let Err(e) = sent.await {
        let usable = !e.is_fatal();
        return (Outcome::NotSent(e.into()), usable);
    }
    // Past this point the server may accept the message as soon as the final dot arrives.
    let id = job.entry.id;
    // Commit `unknown` durably before sending the final dot so a power loss cannot leave
    // the entry in `sending` and cause a duplicate send.
    match engine
        .write_durable(move |db| db.outbox().mark_unknown(id, None))
        .await
    {
        Ok(true) => {}
        // Dropping the connection before the final dot causes the server to discard the
        // incomplete message.
        Ok(false) => return (Outcome::Gone, false),
        Err(e) => return (Outcome::NotSent(e), false),
    }
    match session.end_message().await {
        Ok(()) => (Outcome::Accepted(raw), true),
        // Any explicit SMTP reply (including rejection) is a definitive verdict.
        Err(e @ smtp::Error::Reply { .. }) => (Outcome::NotSent(e.into()), true),
        Err(e) => (Outcome::Unknown(e.into()), false),
    }
}

/// Attempts to save an accepted message to Sent (reusing `raw` if available) and returns
/// the updated entry, or `None` if removed.
async fn save_one(
    engine: &Arc<Engine>,
    job: OutboxJob,
    raw: Option<Vec<u8>>,
) -> Result<Option<OutboxEntry>> {
    let id = job.entry.id;
    let now = now();
    match attempt_save(engine, &job, raw).await {
        Ok(()) => {
            if !engine.write(move |db| db.finish_outbox(id)).await? {
                return Ok(None);
            }
            tracing::info!(%id, "saved to Sent");
            // Delete the server-side draft copy now that the local draft is gone.
            drafts::changed(engine, job.entry.account_id);
            Ok(Some(OutboxEntry {
                status: OutboxStatus::Done,
                next_attempt_at: None,
                scheduled_at: None,
                last_error: None,
                ..job.entry
            }))
        }
        Err(e) => {
            let (attempts, error) = (job.entry.attempts, e.to_string());
            match next_attempt(now, attempts) {
                Some(next) => {
                    tracing::info!(%id, %error, "saving to Sent failed; will retry");
                    record(engine, id, move |o| o.save_later(id, next, &error)).await
                }
                None => {
                    tracing::warn!(%id, %attempts, %error, "saving to Sent failed; giving up");
                    record(engine, id, move |o| o.give_up_saving(id, &error)).await
                }
            }
        }
    }
}

/// Appends the message to the account's Sent folder unless the server already saves sent
/// mail or an earlier attempt succeeded. Does nothing if the account has no Sent folder.
async fn attempt_save(
    engine: &Arc<Engine>,
    job: &OutboxJob,
    mut raw: Option<Vec<u8>>,
) -> Result<()> {
    let (account, identity) = (job.entry.account_id, job.entry.identity);
    let (known, mut sender) = engine
        .read(move |db| {
            let known = db.folders().by_role(account, FolderRole::Sent)?;
            let sender = db
                .accounts()
                .get(account)?
                .zip(db.identities().get(identity)?);
            Ok((known.map(|(_, remote_name)| remote_name), sender))
        })
        .await?;
    if server_saves_sent(&sender) {
        return Ok(());
    }
    // Check Sent first after the first attempt or after reconnecting within `with_session`,
    // since an earlier `APPEND` may have succeeded before the error.
    let mut may_be_there = job.entry.attempts > 1;
    let (engine2, hash, message_id) = (
        engine.clone(),
        job.raw.clone(),
        job.entry.message_id.clone(),
    );
    let saved = with_session(engine, account, async move |session| {
        // Refresh the Gmail flag from the live session for accounts added with `Verify::Skip`.
        if let Some((account, _)) = &mut sender {
            account.gmail_server = session.is_gmail();
        }
        if server_saves_sent(&sender) {
            return Ok(true);
        }
        let check_first = std::mem::replace(&mut may_be_there, true);
        let sent = match &known {
            Some(name) => Some(name.clone()),
            None => find_sent(session).await?,
        };
        let Some(sent) = sent else {
            return Ok(false);
        };
        if check_first {
            // Search by `Message-ID` regardless of `UIDVALIDITY`; a copy under a prior
            // `UIDVALIDITY` is still present in Sent.
            session.examine(&sent).await?;
            if !session.uid_search_message_id(&message_id).await?.is_empty() {
                tracing::debug!(%message_id, "already in Sent");
                return Ok(true);
            }
        }
        // Load the raw message lazily and retain it across connection retries.
        let raw = match &mut raw {
            Some(raw) => raw,
            slot @ None => slot.insert(read_raw(&engine2, hash.clone()).await?),
        };
        session.append(&sent, Flags::SEEN, raw).await?;
        Ok(true)
    })
    .await?;
    if !saved {
        tracing::info!(%account, "the account has no Sent folder; not saving a copy");
    }
    Ok(())
}

/// Returns `true` if `identity`'s outgoing server saves sent mail automatically (see
/// [`Identity::server_saves_sent`]).
fn server_saves_sent(sender: &Option<(Account, Identity)>) -> bool {
    let Some((account, identity)) = sender else {
        return false;
    };
    let saves = identity.server_saves_sent(account);
    if saves {
        tracing::debug!(account = %account.id, "the server saves sent mail to Sent itself");
    }
    saves
}

/// Finds the server's Sent folder name for an unsynced account.
pub(crate) async fn find_sent(session: &mut Session) -> Result<Option<String>> {
    let listed = session.list().await?;
    let roles = sync::roles(&listed, sync::mode_of(session, &listed));
    Ok(listed
        .into_iter()
        .zip(roles)
        .find(|(m, role)| *role == Some(FolderRole::Sent) && m.selectable)
        .map(|(m, _)| m.raw_name))
}

/// Loads the queued message blob.
async fn read_raw(engine: &Arc<Engine>, hash: BlobHash) -> Result<Vec<u8>> {
    body::read_blob(engine, hash).await?.ok_or_else(|| {
        Error::Conflict(
            "the stored message is missing; cancel this entry and send the draft again".into(),
        )
    })
}

/// Returns `true` for permanent failures (permanent server refusals, invalid input, or
/// missing blobs) where retrying cannot succeed.
fn is_permanent(e: &Error) -> bool {
    matches!(
        e.kind(),
        ErrorKind::Refused | ErrorKind::Invalid | ErrorKind::Conflict
    ) && !e.is_transient()
}

/// Returns the next retry timestamp after `attempts` failures, or `None` once
/// [`MAX_ATTEMPTS`] is reached.
fn next_attempt(now: i64, attempts: u32) -> Option<i64> {
    (attempts < MAX_ATTEMPTS).then(|| now + backoff(attempts))
}

/// Computes retry delay in seconds after `attempts` failures.
fn backoff(attempts: u32) -> i64 {
    let secs = |s: i64| Duration::from_secs(s as u64);
    crate::task::backoff(secs(FIRST_BACKOFF), attempts, secs(MAX_BACKOFF)).as_secs() as i64
}

/// Deduplicates recipient addresses case-insensitively while preserving order.
fn envelope_recipients<'a>(addresses: impl IntoIterator<Item = &'a Address>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    addresses
        .into_iter()
        .filter(|a| seen.insert(a.email.to_ascii_lowercase()))
        .map(|a| a.email.clone())
        .collect()
}

/// Schedules an immediate retry for an entry as requested by the user.
pub(crate) async fn retry(engine: &Arc<Engine>, id: OutboxId) -> Result<OutboxEntry> {
    let entry = user_decision(engine, id, move |db| {
        Ok(db.outbox().retry(id, now())?.map(|e| (e, Touched::new())))
    })
    .await?;
    engine.kick_outbox();
    Ok(entry)
}

/// Records the user's confirmation that an `unknown` outbox entry was delivered.
pub(crate) async fn mark_sent(engine: &Arc<Engine>, id: OutboxId) -> Result<OutboxEntry> {
    let entry = user_decision(engine, id, move |db| db.mark_outbox_sent(id, now())).await?;
    engine.kick_outbox();
    Ok(entry)
}

/// Cancels an outbox entry and returns its state prior to removal.
pub(crate) async fn cancel(engine: &Arc<Engine>, id: OutboxId) -> Result<OutboxEntry> {
    // Withdraw queued entries immediately instead of waiting behind earlier sends in an
    // active pass.
    let entry = match engine.write(move |db| db.withdraw_outbox(id)).await? {
        Some(entry) => {
            engine.emit(Event::OutboxChanged {
                account: entry.account_id,
            });
            entry
        }
        None => {
            user_decision(engine, id, move |db| {
                Ok(db.cancel_outbox(id)?.map(|e| (e, Touched::new())))
            })
            .await?
        }
    };
    // The draft is editable again and may differ from its server copy.
    drafts::changed(engine, entry.account_id);
    Ok(entry)
}

/// Applies a user decision to an outbox entry once no send attempt is active, emitting
/// outbox and message change events.
async fn user_decision(
    engine: &Arc<Engine>,
    id: OutboxId,
    decide: impl FnOnce(&Db<'_>) -> catmail_store::Result<Option<(OutboxEntry, Touched)>>
    + Send
    + 'static,
) -> Result<OutboxEntry> {
    let _permit = decision_permit(engine, id).await?;
    let (entry, touched) = engine
        .write(decide)
        .await?
        .ok_or(Error::OutboxNotFound(id))?;
    engine.emit(Event::OutboxChanged {
        account: entry.account_id,
    });
    events::announce(engine, &touched);
    Ok(entry)
}

/// Waits for active outbox work on the entry's account to finish so an in-flight attempt
/// (such as an `unknown` send finishing) is not overwritten mid-decision.
async fn decision_permit(engine: &Arc<Engine>, id: OutboxId) -> Result<Permit> {
    let account = engine
        .read(move |db| db.outbox().get(id))
        .await?
        .ok_or(Error::OutboxNotFound(id))?
        .account_id;
    idle_outbox(engine, account).await
}

/// Runs the background outbox loop while the engine lives, holding only a weak engine
/// reference while idle so it does not keep the data directory lock open.
pub(crate) async fn worker(engine: Weak<Engine>, kick: Arc<Notify>, mut closing: Closing) {
    loop {
        let Some(strong) = engine.upgrade() else {
            return;
        };
        let wait = match work_due(&strong).await {
            Ok(Some(next)) => (next - now()).max(1),
            Ok(None) => i64::MAX,
            Err(e) => {
                tracing::warn!(error = %e, "outbox worker failed; trying again in a minute");
                60
            }
        };
        drop(strong);
        let wait = Duration::from_secs(wait.min(MAX_BACKOFF) as u64);
        tokio::select! {
            () = kick.notified() => {}
            () = tokio::time::sleep(wait) => {}
            () = closing.closed() => return,
        }
    }
}

/// Flushes all accounts with due entries concurrently so one unreachable server does not
/// delay others, and returns the next due timestamp.
async fn work_due(engine: &Arc<Engine>) -> Result<Option<i64>> {
    // Clamp retry timestamps if the system clock jumped backward; every backoff is at most
    // `MAX_BACKOFF`.
    let (brought_forward, accounts) = engine
        .write(move |db| {
            // Read while holding the write lock so concurrent scheduling uses `<= due`.
            let due = now();
            let outbox = db.outbox();
            Ok((
                outbox.bring_forward(due, MAX_BACKOFF)?,
                outbox.accounts_due(due)?,
            ))
        })
        .await?;
    if brought_forward > 0 {
        tracing::info!(brought_forward, "retries set before the clock went back");
    }
    let mut flushes = tokio::task::JoinSet::new();
    for account in accounts {
        let engine = engine.clone();
        flushes.spawn(async move { (account, flush(engine, account, true).await) });
    }
    let mut failed = None;
    while let Some(joined) = flushes.join_next().await {
        match joined {
            Ok((_, Ok(_) | Err(Error::Cancelled | Error::AccountNotFound(_)))) => {}
            Ok((account, Err(e))) => {
                tracing::warn!(%account, error = %e, "working on the outbox failed");
                failed = Some(e);
            }
            Err(e) => failed = Some(crate::task::join_error(e)),
        }
    }
    match failed {
        Some(e) => Err(e),
        None => engine.read(|db| db.outbox().next_attempt_at()).await,
    }
}

#[cfg(test)]
mod tests {
    use secrecy::SecretString;

    use super::*;
    use crate::client::fixtures::{client_with_account, draft_to_b, open_client, queue_one};
    use crate::{MemorySecrets, SecretStore};

    #[test]
    fn backs_off_exponentially_up_to_a_cap() {
        let waits: Vec<_> = (1..=8).map(backoff).collect();
        assert_eq!(waits, [30, 60, 120, 240, 480, 960, 1800, 1800]);
        assert_eq!(backoff(0), 30);
        assert_eq!(backoff(u32::MAX), MAX_BACKOFF);
    }

    #[test]
    fn envelope_has_every_recipient_once() {
        let a = |email: &str| Address {
            name: None,
            email: email.into(),
        };
        let list = [a("x@example.com"), a("y@example.com"), a("X@Example.com")];
        assert_eq!(
            envelope_recipients(&list),
            ["x@example.com", "y@example.com"]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sends_interrupted_before_the_end_go_back_to_the_queue() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(MemorySecrets::default());
        let (client, account) =
            client_with_account(dir.path(), secrets.clone(), "a@example.com").await;
        let mut entries = Vec::new();
        for _ in 0..2 {
            entries.push(queue_one(&client, account).await.id);
        }
        // Simulate a crash while both sends are in flight: the first before the final dot,
        // the second after.
        client
            .engine()
            .unwrap()
            .storage()
            .write(|db| {
                db.outbox().begin_send(entries[0])?;
                db.outbox().begin_send(entries[1])?;
                db.outbox().mark_unknown(entries[1], None)
            })
            .unwrap();
        drop(client);

        let client = open_client(dir.path(), secrets);
        let statuses: Vec<_> = client
            .list_outbox(None)
            .await
            .unwrap()
            .into_iter()
            .map(|e| e.status)
            .collect();
        assert_eq!(
            statuses,
            [
                catmail_types::OutboxStatus::Queued,
                catmail_types::OutboxStatus::Unknown
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sends_left_unfinished_are_requeued_without_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(MemorySecrets::default());
        let (client, account) = client_with_account(dir.path(), secrets, "a@example.com").await;
        let entry = queue_one(&client, account).await;
        // Simulate an attempt that failed to record its outcome (such as a DB write failure).
        client
            .engine()
            .unwrap()
            .storage()
            .write(|db| db.outbox().begin_send(entry.id))
            .unwrap();

        let cancelled = client.cancel_outbox(entry.id).await.unwrap();
        assert_eq!(cancelled.status, catmail_types::OutboxStatus::Queued);
        assert!(client.list_outbox(None).await.unwrap().is_empty());
    }

    /// Simulates a locked Secret Service collection that succeeds once unlocked.
    #[derive(Default)]
    struct LockableSecrets {
        inner: MemorySecrets,
        locked: std::sync::atomic::AtomicBool,
    }

    impl SecretStore for LockableSecrets {
        fn set(&self, key: &str, secret: &SecretString) -> Result<()> {
            self.inner.set(key, secret)
        }
        fn get(&self, key: &str) -> Result<Option<SecretString>> {
            if self.locked.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(Error::Secrets("collection is locked".into()));
            }
            self.inner.get(key)
        }
        fn delete(&self, key: &str) -> Result<()> {
            self.inner.delete(key)
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn locked_keyring_postpones_sending() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(LockableSecrets::default());
        let (client, account) =
            client_with_account(dir.path(), secrets.clone(), "a@example.com").await;
        queue_one(&client, account).await;
        secrets
            .locked
            .store(true, std::sync::atomic::Ordering::SeqCst);

        // Fails before connecting, so the placeholder SMTP host does not matter.
        let flushed = client.flush_outbox(account).await.unwrap();
        assert_eq!(flushed.entries.len(), 1);
        assert_eq!(
            flushed.entries[0].status,
            catmail_types::OutboxStatus::Queued
        );
        let error = flushed.entries[0].last_error.as_deref().unwrap();
        assert!(error.contains("locked"));
        assert_eq!(flushed.errors.into_values().next().unwrap().message, error);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn account_address_is_checked_before_queueing() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(MemorySecrets::default());
        let (client, account) = client_with_account(dir.path(), secrets, "张三@example.com").await;
        let draft = draft_to_b(&client, account).await;
        let queued = client.send_draft(draft.id).await;
        assert!(matches!(queued, Err(Error::InvalidInput(_))), "{queued:?}");
        assert!(client.list_outbox(None).await.unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_previewed_send_goes_out_only_as_it_was_shown() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(MemorySecrets::default());
        let (client, account) = client_with_account(dir.path(), secrets, "a@example.com").await;
        let draft = draft_to_b(&client, account).await;
        let shown = client.preview_send(draft.id).await.unwrap();
        assert_eq!(shown.from.email, "a@example.com");

        // Refuse sending if the draft changed after previewing.
        let changes = catmail_types::DraftChanges {
            subject: Some("changed".into()),
            ..Default::default()
        };
        client.update_draft(draft.id, changes).await.unwrap();
        let queued = client.send_previewed(draft.id, shown.revision).await;
        assert!(matches!(queued, Err(Error::Conflict(_))), "{queued:?}");

        // Refuse previewing or sending while an editor holds the draft open.
        let shown = client.preview_send(draft.id).await.unwrap();
        let (_editor, mark, _) = client.edit_draft(draft.id).await.unwrap();
        let queued = client.send_previewed(draft.id, shown.revision).await;
        assert!(matches!(queued, Err(Error::Conflict(_))), "{queued:?}");
        let previewed = client.preview_send(draft.id).await;
        assert!(
            matches!(previewed, Err(Error::Conflict(_))),
            "{previewed:?}"
        );
        let sent = client.send_draft(draft.id).await;
        assert!(matches!(sent, Err(Error::Conflict(_))), "{sent:?}");
        assert!(client.list_outbox(None).await.unwrap().is_empty());

        drop(mark);
        let entry = client
            .send_previewed(draft.id, shown.revision)
            .await
            .unwrap();
        assert_eq!(entry.subject, "changed");
        let again = client.preview_send(draft.id).await;
        assert!(matches!(again, Err(Error::Conflict(_))), "{again:?}");
    }
}
