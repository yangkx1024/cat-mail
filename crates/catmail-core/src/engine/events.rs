//! Emits post-commit change events using only IDs from a [`Touched`] summary (see
//! `docs/architecture.md`). Local mutations, sync, sending, and op replay all report
//! their committed changes through this module.

use std::collections::BTreeSet;

use catmail_store::Touched;
use catmail_types::{AccountId, Event};

use crate::engine::Engine;

/// Emits events for `touched` and wakes background sync for each affected account to
/// replay queued ops. Returns the affected accounts.
pub(crate) fn announce(engine: &Engine, touched: &Touched) -> Vec<AccountId> {
    emit_lists(engine, touched);
    let accounts: BTreeSet<AccountId> = touched
        .lists()
        .map(|(a, _)| a)
        .chain(touched.refused.iter().copied())
        .collect();
    for &account in &accounts {
        engine.emit(Event::PendingOpsChanged { account });
        // Sync conflicts also pass through here; waking triggers a rare extra queue check.
        engine.wake(account);
    }
    emit_refused(engine, touched);
    emit_rules(engine, touched);
    accounts.into_iter().collect()
}

fn emit_lists(engine: &Engine, touched: &Touched) {
    for (account, folder) in touched.lists() {
        engine.emit(Event::MessagesChanged { account, folder });
    }
}

/// Emits `ChangesRefused` after list events have shown the reverted local state.
fn emit_refused(engine: &Engine, touched: &Touched) {
    for &account in &touched.refused {
        engine.emit(Event::ChangesRefused { account });
    }
}

/// Emits `RulesChanged` for accounts whose rules changed (rules do not queue server ops).
fn emit_rules(engine: &Engine, touched: &Touched) {
    for &account in &touched.rules {
        engine.emit(Event::RulesChanged { account });
    }
}

/// Emits events for changes committed during op replay. Unlike [`announce`], this does
/// not wake background sync because replay itself is what a wake requests.
pub(crate) fn replayed(engine: &Engine, account: AccountId, touched: &Touched) {
    emit_lists(engine, touched);
    engine.emit(Event::PendingOpsChanged { account });
    emit_refused(engine, touched);
}
