//! Holds each account's dedicated IMAP connection for server-side text searches and
//! caches what those searches learned about the server (used by [`search`](crate::search)).

use std::time::Instant;

use catmail_proto::imap::{Session, needs_charset};
use catmail_types::{AccountId, SearchTerm};
use tokio::sync::MutexGuard;

use crate::Error;

/// Mutex-protected search connection and capability state for one account.
#[derive(Default)]
pub(crate) struct SearchSlot(tokio::sync::Mutex<Held>);

impl SearchSlot {
    /// Waits for any active search to finish and locks the slot.
    pub async fn lock(&self) -> MutexGuard<'_, Held> {
        self.0.lock().await
    }

    /// Locks the slot immediately if no search is using it.
    pub fn try_lock(&self) -> Option<MutexGuard<'_, Held>> {
        self.0.try_lock().ok()
    }

    /// Closes the stored connection if no search is currently using it.
    pub fn close_idle(&self) {
        if let Some(mut held) = self.try_lock() {
            held.take();
        }
    }

    /// Closes the connection if it is idle and no search started after `uses`
    /// ([`Held::begin`]). Returns whether a connection was closed.
    pub fn close_unused(&self, uses: u64) -> bool {
        self.try_lock()
            .is_some_and(|mut held| held.unused_since(uses) && held.take().is_some())
    }
}

#[derive(Default)]
pub(crate) struct Held {
    session: Option<Session>,
    /// Number of searches that used `session` so far, so idle cleanup skips active or
    /// newer sessions.
    uses: u64,
    /// Timestamp when a search hit a rejected login or download-limit error that sync may
    /// not have observed yet (see `Engine::waits_out`). Further searches skip the server
    /// until a full sync succeeds afterward, because each attempt counts against account
    /// limits.
    refused: Option<Instant>,
    /// Highest level of text-search limitation observed on this server so far. Servers
    /// known at connect time not to search text skip connecting altogether (see
    /// `Folders::searched_on_server`); this field tracks limitations discovered later
    /// during searches.
    searches: Searches,
}

/// Text-search capability discovered for a server. Variants are ordered from least to most
/// restrictive so `max` preserves the strictest limitation seen so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Searches {
    #[default]
    Any,
    /// Only US-ASCII works; the server rejected `CHARSET UTF-8` (`BADCHARSET`), as
    /// Exchange does.
    Ascii,
    /// Server cannot search text or ignores search terms.
    Nothing,
}

impl Held {
    /// Returns whether a search may query the server for `terms`, logging why if skipped.
    /// `waits_out` indicates whether sync is backing off from an auth or over-limit error;
    /// `synced` is when a full sync last succeeded. Clears a recorded refusal if a full
    /// sync succeeded after it.
    pub fn may_ask(
        &mut self,
        account: AccountId,
        terms: &[SearchTerm],
        waits_out: bool,
        synced: Option<Instant>,
    ) -> bool {
        match self.searches {
            Searches::Any => {}
            Searches::Ascii if !needs_charset(terms) => {}
            Searches::Ascii => {
                tracing::debug!(%account, "not asking the server: it only searches ASCII text");
                return false;
            }
            Searches::Nothing => {
                tracing::debug!(%account, "not asking the server: it can't search text");
                return false;
            }
        }
        let synced_since = |at| synced.is_some_and(|synced| synced > at);
        if waits_out || self.refused.is_some_and(|at| !synced_since(at)) {
            tracing::debug!(%account, "not asking the server: it rejects the login, or the account is over its limit");
            return false;
        }
        self.refused = None;
        true
    }

    /// Takes the held connection for a search. The caller returns it via
    /// [`ended`](Self::ended), which keeps it unless it broke.
    pub fn take(&mut self) -> Option<Session> {
        self.session.take()
    }

    /// Increments and returns the search counter for [`close_unused`](SearchSlot::close_unused).
    pub fn begin(&mut self) -> u64 {
        self.uses += 1;
        self.uses
    }

    /// Returns whether no search started after the one numbered `uses`.
    fn unused_since(&self, uses: u64) -> bool {
        self.uses == uses
    }

    /// Returns a connection after a search ends, recording any `error` and discovered
    /// `searches` capability. Drops the connection if it broke, was cancelled mid-command,
    /// or cannot search text at all.
    pub fn ended(&mut self, session: Option<Session>, error: Option<&Error>, searches: Searches) {
        // Keep connections that still support ASCII searches.
        let mut keep = searches != Searches::Nothing;
        if let Some(e) = error {
            // Drop connections left mid-command or broken at the transport layer.
            if matches!(e, Error::Cancelled) || e.breaks_connection() {
                keep = false;
            }
            self.note_refusal(e);
        }
        self.searches = self.searches.max(searches);
        self.session = session.filter(|_| keep);
    }

    /// Records the current time if `e` is a login rejection or over-limit error.
    fn note_refusal(&mut self, e: &Error) {
        if e.login_rejected() || matches!(e, Error::OverLimit(_)) {
            self.refused = Some(Instant::now());
        }
    }
}
