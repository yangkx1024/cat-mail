//! Per-account pool of idle IMAP connections reused across on-demand requests
//! according to the rules in [`connection`](crate::engine::connection).
//!
//! Each pooled connection receives a `NOOP` every
//! [`EngineTuning::keepalive`](crate::EngineTuning) so servers and NAT gateways do not
//! drop it as idle, and dead connections are discarded immediately instead of failing
//! the next request. Connections stay pooled for the lifetime of the engine. Background
//! sync keeps its own connection alive the same way via [`ping`] and [`poll`].

use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use catmail_proto::imap::{self, ChangedFlags, Session};
use catmail_types::AccountId;
use tokio::task::AbortHandle;

use crate::task::{Closing, Cutoff, lock};

/// Capacity to serve a message view and one attachment download concurrently.
const PER_ACCOUNT: usize = 2;

/// Pool of idle IMAP connections for one account.
pub(crate) struct Pool {
    account: AccountId,
    /// Idle period before sending a keepalive `NOOP`
    /// ([`EngineTuning::keepalive`](crate::EngineTuning)).
    every: Duration,
    /// Engine shutdown signal that stops keepalive tasks when the engine drops.
    closing: Closing,
    /// Timestamp of the last system wake; connections opened earlier are dropped rather
    /// than kept alive.
    woke: Arc<Cutoff>,
    idle: Mutex<Idle>,
}

#[derive(Default)]
struct Idle {
    /// Sorted by `used` ascending, so the most recently used session sits at the end.
    sessions: Vec<Pooled>,
    /// True once account removal starts, rejecting any connections returned later.
    closed: bool,
}

struct Pooled {
    session: Session,
    /// Last time a request returned this session (keepalives do not update this). Taking
    /// the most recently used session increases the chance it still has the needed folder
    /// selected.
    used: Instant,
    /// Keepalive task handle ([`keep_alive`]), which also uniquely identifies this entry.
    keepalive: AbortHandle,
}

impl Pool {
    pub fn new(account: AccountId, every: Duration, closing: Closing, woke: Arc<Cutoff>) -> Self {
        Self {
            account,
            every,
            closing,
            woke,
            idle: Mutex::default(),
        }
    }

    /// Takes the most recently used idle connection from the pool, if any.
    pub fn take(&self) -> Option<Session> {
        let account = self.account;
        let mut idle = lock(&self.idle);
        let Some(pooled) = idle.sessions.pop() else {
            tracing::debug!(%account, "no idle connection");
            return None;
        };
        // Safe if keepalive already took it: aborting a waiting task cancels its next NOOP.
        pooled.keepalive.abort();
        tracing::debug!(%account, idle = ?pooled.used.elapsed(),
            age = ?pooled.session.opened().elapsed(), left = idle.sessions.len(),
            "reusing an idle connection");
        Some(pooled.session)
    }

    /// Returns a finished connection to the pool unless the account is being removed or
    /// the pool is full. Must be called on the engine runtime.
    pub fn put(self: &Arc<Self>, session: Session) {
        self.keep(session, Instant::now());
    }

    /// Inserts `session` into the pool with its last-used timestamp `used`.
    fn keep(self: &Arc<Self>, session: Session, used: Instant) {
        let account = self.account;
        let mut idle = lock(&self.idle);
        if idle.closed {
            tracing::debug!(%account, "account being removed; connection closed");
            return;
        }
        if idle.sessions.len() >= PER_ACCOUNT {
            tracing::debug!(%account, "enough idle connections; connection closed");
            return;
        }
        // Spawn while holding the lock so the task always sees its entry in `idle`.
        let keepalive = tokio::spawn(keep_alive(
            Arc::downgrade(self),
            account,
            self.every,
            self.closing.clone(),
        ))
        .abort_handle();
        let i = idle.sessions.partition_point(|p| p.used <= used);
        idle.sessions.insert(
            i,
            Pooled {
                session,
                used,
                keepalive,
            },
        );
        tracing::debug!(%account, kept = idle.sessions.len(), "kept an idle connection");
    }

    /// Removes and returns the session owned by the calling keepalive task, along with
    /// its last-used timestamp.
    fn take_own(&self) -> Option<(Session, Instant)> {
        let task = tokio::task::id();
        let mut idle = lock(&self.idle);
        let i = idle
            .sessions
            .iter()
            .position(|p| p.keepalive.id() == task)?;
        let pooled = idle.sessions.remove(i);
        Some((pooled.session, pooled.used))
    }

    /// Closes all idle connections and rejects future returns during account removal.
    /// Acquires the same lock as `keep` so no connection can slip back in afterward.
    pub fn close(&self) {
        let mut idle = lock(&self.idle);
        idle.closed = true;
        let closed = idle.sessions.len();
        for pooled in idle.sessions.drain(..) {
            pooled.keepalive.abort();
        }
        if closed > 0 {
            tracing::info!(account = %self.account, closed,
                "account being removed; idle connections closed");
        }
    }
}

/// Returns whether `session` was opened after the last system wake (`woke`). Older
/// connections are likely dead and would only stall until a network timeout. Callers
/// check this via `Engine::usable`.
pub(crate) fn usable(woke: &Cutoff, session: &Session) -> bool {
    woke.since(session.opened())
}

/// Returns whether a session remains usable after a command fails with `e`. Server
/// refusals leave the session in a clean state (matching
/// [`Error::is_refusal`](crate::Error::is_refusal)).
fn survives(e: &imap::Error) -> bool {
    !e.is_fatal()
}

/// Waits `every`, checks the session with a `NOOP`, and returns it to the pool with a
/// new keepalive task if it stays alive. Aborts if another caller takes the session
/// first, stops when the engine or pool drops, and drops connections opened before a
/// system sleep without sending `NOOP`.
async fn keep_alive(pool: Weak<Pool>, account: AccountId, every: Duration, mut closing: Closing) {
    tokio::select! {
        () = tokio::time::sleep(every) => {}
        () = closing.closed() => return,
    }
    let Some((mut session, used)) = pool.upgrade().and_then(|pool| {
        let (session, used) = pool.take_own()?;
        if usable(&pool.woke, &session) {
            return Some((session, used));
        }
        tracing::info!(%account, "idle connection from before a sleep; closed");
        None
    }) else {
        return;
    };
    // Release the `Arc<Pool>` during the NOOP so we do not keep the pool alive past engine shutdown.
    if !matches!(
        ping(account, &mut session, "pooled", closing.closed()).await,
        Some(Pinged::Alive { .. })
    ) {
        return;
    }
    if let Some(pool) = pool.upgrade() {
        pool.keep(session, used);
    }
}

pub(crate) enum Pinged {
    /// Connection responded (with `changed` flags if polling a selected mailbox reported
    /// updates) or refused the command (`changed: None`), remaining usable either way.
    Alive { changed: Option<ChangedFlags> },
    /// Connection died and was dropped.
    Died,
    /// Server reported the account is over its download limit (either by refusing `NOOP`
    /// or closing the connection). The connection is closed either way because nothing on
    /// the account can proceed until the limit clears.
    OverLimit(imap::Error),
}

/// Sends a keepalive `NOOP` to an idle connection so servers and NAT gateways keep it
/// open, returning whether it remains usable. Returns `None` if `stop` resolves first,
/// leaving the response partially read. `whose` identifies the connection in logs.
pub(crate) async fn ping(
    account: AccountId,
    session: &mut Session,
    whose: &'static str,
    stop: impl Future<Output = ()>,
) -> Option<Pinged> {
    let opened = session.opened();
    let noop = async { session.noop().await.map(|()| None) };
    answered(account, whose, opened, noop, stop).await
}

/// Like [`ping`], but uses [`Session::poll`] to collect mailbox flag changes reported in
/// the `NOOP` response.
pub(crate) async fn poll(
    account: AccountId,
    session: &mut Session,
    whose: &'static str,
    stop: impl Future<Output = ()>,
) -> Option<Pinged> {
    let opened = session.opened();
    answered(account, whose, opened, session.poll(), stop).await
}

/// Runs `noop` against `stop` and classifies the connection outcome.
async fn answered(
    account: AccountId,
    whose: &'static str,
    opened: Instant,
    noop: impl Future<Output = imap::Result<Option<ChangedFlags>>>,
    stop: impl Future<Output = ()>,
) -> Option<Pinged> {
    let began = Instant::now();
    let result = tokio::select! {
        result = noop => result,
        () = stop => return None,
    };
    let (took, age) = (began.elapsed(), opened.elapsed());
    Some(match result {
        Ok(changed) => {
            tracing::debug!(%account, whose, changed = changed.is_some(), ?took, ?age,
                "kept an idle connection alive");
            Pinged::Alive { changed }
        }
        Err(e) if e.is_over_limit() => {
            tracing::info!(%account, whose, error = %e, "idle connection over the limit; closed");
            Pinged::OverLimit(e)
        }
        Err(e) if survives(&e) => {
            tracing::debug!(%account, whose, error = %e, ?took, "keepalive NOOP refused");
            Pinged::Alive { changed: None }
        }
        Err(e) => {
            tracing::info!(%account, whose, error = %e, ?took, ?age,
                "idle connection died; closed");
            Pinged::Died
        }
    })
}

#[cfg(test)]
mod tests {
    use catmail_proto::{Credentials, TlsConfig};
    use catmail_testkit::{FakeImap, FakeMailbox, ServerState};
    use catmail_types::{Security, ServerConfig};
    use tokio::sync::watch;

    use super::*;
    use crate::EngineTuning;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_keepalive_leaves_a_connection_where_it_was() {
        let mut state = ServerState::new("alice", "pw");
        state.inbox().append_simple("In");
        let mut archive = FakeMailbox::new("Archive");
        archive.append_simple("Archived");
        state.mailboxes.push(archive);
        let fake = FakeImap::start(state).await;
        let examining = async |name: &str| {
            let server = ServerConfig {
                host: "127.0.0.1".into(),
                port: fake.port(),
                security: Security::Plain,
            };
            let tls = TlsConfig::with_roots_only([]).unwrap();
            let mut session = Session::connect(&server, &tls, Duration::from_secs(10))
                .await
                .unwrap();
            let credentials = Credentials::password("alice", "pw".into());
            session.login(&credentials).await.unwrap();
            session.examine(name).await.unwrap();
            session
        };

        let (_engine, closing) = watch::channel(());
        let pool = Arc::new(Pool::new(
            AccountId(1),
            EngineTuning::default().keepalive,
            Closing::new(closing),
            Arc::default(),
        ));
        let before = Instant::now();
        pool.put(examining("INBOX").await);
        // Used before "INBOX", then returned after it by its keepalive.
        pool.keep(examining("Archive").await, before);
        assert!(pool.take().unwrap().examined("INBOX", 1).is_some());
        assert!(pool.take().unwrap().examined("Archive", 1).is_some());
        assert!(pool.take().is_none());
    }
}
