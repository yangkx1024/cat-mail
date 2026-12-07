//! Tracks recent server connection results ([`AccountStatus`]) and consecutive failure
//! counts used by background sync and the outbox to schedule retries. The engine stores
//! one `Status` per account behind a mutex and emits events on changes (see
//! `Engine::report`).

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use catmail_types::{
    AccountStatus, ErrorKind, IdentityId, ReportedError, SendProblem, ServerProblem,
};

use crate::Error;
use crate::task::{backoff, now};

/// Wraps [`AccountStatus`] with per-identity send errors and per-server failure counts
/// since the last system wake.
#[derive(Debug)]
pub(crate) struct Status {
    syncing: bool,
    sync: Option<ServerProblem>,
    send: BTreeMap<IdentityId, SendProblem>,
    sync_after_wake: AfterWake,
    send_after_wake: BTreeMap<IdentityId, AfterWake>,
    /// Time the account state was initialized, acting as the initial baseline check.
    made: Instant,
}

/// Tracks consecutive failures to reach a server since the last system wake (see
/// [`Failures::after_wake`]).
#[derive(Debug)]
struct AfterWake {
    /// Timestamp of the last wake check.
    checked: Instant,
    failures: Option<u32>,
}

impl AfterWake {
    fn new(checked: Instant) -> Self {
        Self {
            checked,
            failures: None,
        }
    }

    /// Updates post-wake failure count after an attempt. `reached` is true if the attempt
    /// contacted the server, and `woke_after(at)` reports whether the system woke after
    /// `at`. Returns the current post-wake failure count.
    fn saw(&mut self, reached: bool, woke_after: impl FnOnce(Instant) -> bool) -> Option<u32> {
        // Sample `now` before checking `woke_after` so a concurrent wake is caught next time.
        let now = Instant::now();
        if woke_after(self.checked) {
            self.failures = Some(0);
        }
        self.checked = now;
        self.failures = if reached {
            None
        } else {
            self.failures.map(|n| n + 1)
        };
        self.failures
    }
}

/// Consecutive failure counts recorded by [`Status::record`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Failures {
    /// Total consecutive failures including the latest attempt, or `0` on success.
    pub in_a_row: u32,
    /// Consecutive network failures since the last system wake, if no attempt reached the
    /// server since then. These use a shorter retry delay because network interfaces
    /// often come up a few seconds after wake; pre-wake failures do not reflect the
    /// post-wake network state.
    pub after_wake: Option<u32>,
}

impl Failures {
    /// Computes the retry delay, doubling from `first` up to `max`. If post-wake
    /// failures are tracked, starts from `soon` and doubles while still under `first`
    /// (and `max`), then continues backing off from `first`.
    pub fn retry_in(self, soon: Duration, first: Duration, max: Duration) -> Duration {
        let Some(failures) = self.after_wake else {
            return backoff(first, self.in_a_row, max);
        };
        let cap = first.min(max);
        let quick = |n| backoff(soon, n, cap);
        // Bound the iteration when `soon` is zero and never reaches `cap`.
        let quick_tries = (1..=u32::BITS).take_while(|&n| quick(n) < cap).count() as u32;
        if failures <= quick_tries {
            quick(failures)
        } else {
            backoff(first, failures - quick_tries, max)
        }
    }
}

/// Activity that produced an attempt passed to [`Status::record`].
#[derive(Debug, Clone, Copy)]
pub(crate) enum Activity<'a> {
    Sync,
    /// Full-folder sync started at the given `Instant` (by background sync or
    /// `sync_account`). Clears [`AccountStatus::syncing`] when it started after the most
    /// recent sync request (see [`Status::begin_syncing`]), or when any sync reports a
    /// rejected login.
    SyncBegun(Instant),
    /// Outbound send for an identity and its sender email address.
    Send(IdentityId, &'a str),
}

/// Summary of state changes returned by [`Status::record`].
pub(crate) struct Recorded {
    /// True if [`AccountStatus`] changed.
    pub changed: bool,
    /// True if the reported problem or its error kind changed (triggers logging).
    pub problem_changed: bool,
    /// True if a success cleared a failure that background sync waits out (auth rejection
    /// or download limit).
    pub waited: bool,
    pub failures: Failures,
}

impl Status {
    pub fn new() -> Self {
        let made = Instant::now();
        Self {
            syncing: false,
            sync: None,
            send: BTreeMap::new(),
            sync_after_wake: AfterWake::new(made),
            send_after_wake: BTreeMap::new(),
            made,
        }
    }

    /// Records the result of an attempt for `activity` (`e` is `None` on success).
    /// `answered(began)` reports whether a full sync started at `began` satisfies the
    /// latest sync request (see [`begin_syncing`](Self::begin_syncing)), and
    /// `woke_after(at)` reports whether the system woke after `at`.
    pub fn record(
        &mut self,
        activity: Activity,
        e: Option<&Error>,
        answered: impl FnOnce(Instant) -> bool,
        woke_after: impl FnOnce(Instant) -> bool,
    ) -> Recorded {
        let made = self.made;
        let after_wake = match activity {
            Activity::Sync | Activity::SyncBegun(_) => &mut self.sync_after_wake,
            Activity::Send(identity, _) => self
                .send_after_wake
                .entry(identity)
                .or_insert_with(|| AfterWake::new(made)),
        };
        // Auth and over-limit errors mean the server was reached, so do not use quick
        // post-wake retries that could trigger account lockouts or extend rate limits.
        let reached = e.is_none_or(|e| matches!(e.kind(), ErrorKind::Auth | ErrorKind::OverLimit));
        let after_wake = after_wake.saw(reached, woke_after);
        let (changed, waited, in_a_row, problem_changed) = match activity {
            Activity::Sync | Activity::SyncBegun(_) => {
                let (changed, waited, failures) = record(&mut self.sync, e);
                let answered = match activity {
                    Activity::SyncBegun(began) => answered(began),
                    _ => false,
                };
                // Also clear `syncing` on rejected logins because background sync stops
                // retrying on wakes until credentials are updated (see `Engine::wake`).
                let done = self.syncing && (answered || self.login_rejected());
                if done {
                    self.syncing = false;
                }
                (changed || done, waited, failures, changed)
            }
            Activity::Send(identity, email) => {
                let mut slot = self.send.remove(&identity).map(|p| p.problem);
                let recorded = record(&mut slot, e);
                if let Some(problem) = slot {
                    let email = email.to_owned();
                    let problem = SendProblem {
                        identity,
                        email,
                        problem,
                    };
                    self.send.insert(identity, problem);
                }
                let (changed, waited, failures) = recorded;
                (changed, waited, failures, changed)
            }
        };
        Recorded {
            changed,
            problem_changed,
            waited,
            failures: Failures {
                in_a_row,
                after_wake,
            },
        }
    }

    /// Marks the account as syncing until a subsequent full sync finishes. Returns `false`
    /// if already syncing or if the server currently rejects login (which must wait out).
    pub fn begin_syncing(&mut self) -> bool {
        if self.syncing || self.login_rejected() {
            return false;
        }
        self.syncing = true;
        true
    }

    /// Clears stored send errors for a deleted identity. Returns whether
    /// [`AccountStatus`] changed.
    pub fn forget_identity(&mut self, identity: IdentityId) -> bool {
        self.send_after_wake.remove(&identity);
        self.send.remove(&identity).is_some()
    }

    /// Clears rejected-login errors for sync and send after the user re-authenticates the
    /// account, preserving errors on `own_logins` (identities with separate credentials).
    /// Returns whether [`AccountStatus`] changed.
    pub fn forget_rejected_login(&mut self, own_logins: &[IdentityId]) -> bool {
        let sync = self
            .sync
            .take_if(|problem| problem.login_rejected())
            .is_some();
        let sending = self.send.len();
        self.send.retain(|identity, sent| {
            own_logins.contains(identity) || !sent.problem.login_rejected()
        });
        sync || self.send.len() != sending
    }

    /// Clears a rejected-login send error for `identity` after the user updates its
    /// dedicated password. Returns whether [`AccountStatus`] changed.
    pub fn forget_rejected_send(&mut self, identity: IdentityId) -> bool {
        let rejected = self
            .send
            .get(&identity)
            .is_some_and(|sent| sent.problem.login_rejected());
        rejected && self.send.remove(&identity).is_some()
    }

    /// Returns whether the latest sync attempt failed with a rejected login.
    pub fn login_rejected(&self) -> bool {
        self.sync
            .as_ref()
            .is_some_and(ServerProblem::login_rejected)
    }

    /// Returns whether the latest sync attempt hit a problem that background sync waits
    /// out ([`ServerProblem::waited_out`]).
    pub fn waits_out(&self) -> bool {
        self.sync.as_ref().is_some_and(ServerProblem::waited_out)
    }

    /// Returns whether background sync currently ignores wakes (see `Engine::ignores_wakes`).
    pub fn ignores_wakes(&self, logged_in: bool) -> bool {
        self.sync.as_ref().is_some_and(|problem| {
            (problem.login_rejected() && !logged_in) || (problem.over_limit() && !self.syncing)
        })
    }

    /// Builds the public [`AccountStatus`] snapshot for frontends.
    pub fn shown(&self) -> AccountStatus {
        AccountStatus {
            syncing: self.syncing,
            sync: self.sync.clone(),
            send: self.send.values().cloned().collect(),
        }
    }
}

/// Updates `slot` with an attempt outcome (`None` on success). Returns `(changed,
/// waited_out_cleared, consecutive_failures)`.
fn record(slot: &mut Option<ServerProblem>, e: Option<&Error>) -> (bool, bool, u32) {
    match e {
        None => {
            let cleared = slot.take();
            let waited = cleared.as_ref().is_some_and(ServerProblem::waited_out);
            (cleared.is_some(), waited, 0)
        }
        Some(e) => {
            let error = ReportedError::from(e);
            // Only signal a status change when the displayed error itself changes.
            match slot {
                Some(problem) => {
                    let changed = problem.error != error;
                    problem.failures += 1;
                    problem.error = error;
                    (changed, false, problem.failures)
                }
                None => {
                    *slot = Some(ServerProblem {
                        error,
                        since: now(),
                        failures: 1,
                    });
                    (true, false, 1)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_after_a_wake_are_tried_again_soon_then_as_usual() {
        let secs = Duration::from_secs;
        let retry_in = |after_wake| {
            let failures = Failures {
                in_a_row: 9,
                after_wake,
            };
            failures.retry_in(secs(2), secs(30), secs(900))
        };
        let mut after_wake = AfterWake::new(Instant::now());
        // Failure before the computer slept uses normal backoff.
        assert_eq!(after_wake.saw(false, |_| false), None);
        assert_eq!(retry_in(None), secs(900));

        let mut woke = true;
        let delays: Vec<_> = (0..7)
            .map(|_| retry_in(after_wake.saw(false, |_| std::mem::take(&mut woke))))
            .collect();
        assert_eq!(delays, [2, 4, 8, 16, 30, 60, 120].map(secs));

        // Once an attempt reaches the server, later failures resume normal backoff.
        assert_eq!(after_wake.saw(true, |_| false), None);
        assert_eq!(after_wake.saw(false, |_| false), None);

        // Retry delay is always capped at `max`, even when `max < first`.
        let failures = Failures {
            in_a_row: 1,
            after_wake: Some(1),
        };
        assert_eq!(failures.retry_in(secs(2), secs(30), secs(1)), secs(1));
    }
}
