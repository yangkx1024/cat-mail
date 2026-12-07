//! Low-level primitives for engine tasks: shutdown and cancellation signals, blocking work,
//! locks, and time.
//!
//! This module does not depend on the engine, so any submodule can use it.

use std::future::Future;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use catmail_types::AccountId;
use tokio::sync::watch;
use tokio::task::JoinError;

use crate::{Error, Result};

/// Signals to tasks holding a weak engine reference that the engine has shut down.
#[derive(Clone)]
pub(crate) struct Closing(watch::Receiver<()>);

impl Closing {
    /// Creates a watcher from the engine's sender, which closes when the engine drops.
    pub fn new(receiver: watch::Receiver<()>) -> Self {
        Self(receiver)
    }

    pub async fn closed(&mut self) {
        // The sender never sends a value; `changed` resolves when the engine drops it.
        let _ = self.0.changed().await;
    }
}

/// Signals to account tasks that the account is being removed.
pub(crate) struct Cancellation {
    removed: watch::Receiver<bool>,
    account: AccountId,
}

impl Cancellation {
    /// Creates a cancellation token from the account's removal watch channel.
    pub fn new(removed: watch::Receiver<bool>, account: AccountId) -> Self {
        Self { removed, account }
    }

    pub fn is_cancelled(&self) -> bool {
        *self.removed.borrow()
    }

    /// Runs `work` for the account.
    ///
    /// Returns [`Error::AccountNotFound`] if removal already started, or [`Error::Cancelled`]
    /// if removal starts while `work` runs.
    pub async fn run<T>(mut self, work: impl Future<Output = Result<T>>) -> Result<T> {
        if self.is_cancelled() {
            return Err(Error::AccountNotFound(self.account.to_string()));
        }
        tokio::select! {
            result = work => result,
            () = self.cancelled() => Err(Error::Cancelled),
        }
    }

    /// Resolves when account removal starts (immediately if already started) or when the
    /// engine shuts down.
    pub async fn cancelled(&mut self) {
        // An `Err` means the engine dropped the sender.
        let _ = self.removed.wait_for(|c| *c).await;
    }
}

/// Tracks a cutoff timestamp before which older work is ignored (such as the last system
/// wake or full-account sync request).
#[derive(Default)]
pub(crate) struct Cutoff(Mutex<Option<Instant>>);

impl Cutoff {
    pub fn set(&self, at: Instant) {
        *lock(&self.0) = Some(at);
    }

    pub fn since(&self, at: Instant) -> bool {
        lock(&self.0).is_none_or(|cutoff| at > cutoff)
    }

    /// Returns the completion timestamp if work that started at `began` still counts against
    /// the cutoff.
    ///
    /// Calls `now` before checking [`since`](Self::since) so a cutoff set concurrently cannot
    /// slip in between and validate stale work.
    pub fn finished(&self, began: Instant, now: impl FnOnce() -> Instant) -> Option<Instant> {
        let finished = now();
        self.since(began).then_some(finished)
    }
}

/// Acquires a mutex, recovering the inner value if a previous holder panicked.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs blocking work (such as SQLite or keyring access) on the current runtime's blocking
/// thread pool.
pub(crate) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(f).await.map_err(join_error)?
}

/// Converts a panicked or aborted tokio `JoinError` into [`Error::Task`].
pub(crate) fn join_error(e: JoinError) -> Error {
    if e.is_panic() {
        let payload = e.into_panic();
        let msg = payload
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".into());
        Error::Task(format!("panicked: {msg}"))
    } else {
        Error::Task(e.to_string())
    }
}

/// Computes exponential backoff starting at `first`, doubling on each consecutive failure
/// up to `max`.
pub(crate) fn backoff(first: Duration, failures: u32, max: Duration) -> Duration {
    first
        .saturating_mul(1 << failures.saturating_sub(1).min(16))
        .min(max)
}

/// Returns the current wall-clock time in Unix seconds.
pub(crate) fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Work begun before a wake never counts, regardless of when the wake cutoff is recorded.
    #[test]
    fn work_begun_before_a_wake_never_counts() {
        let began = Instant::now();
        let later = |by| began + Duration::from_secs(by);

        // Cutoff set while reading `now`.
        let woke = Cutoff::default();
        let finished = woke.finished(began, || {
            woke.set(later(1));
            later(2)
        });
        assert!(finished.is_none_or(|at| !woke.since(at)));

        // Cutoff set between `finished` and `since`.
        let woke = Cutoff::default();
        let finished = woke.finished(began, || later(1));
        woke.set(later(2));
        assert!(finished.is_none_or(|at| !woke.since(at)));

        // Work begun after the cutoff counts.
        let woke = Cutoff::default();
        woke.set(began);
        let finished = woke.finished(later(1), || later(2));
        assert!(finished.is_some_and(|at| woke.since(at)));
    }
}
