//! Window-local cache of sorting rules, blocked senders, and rule review dialogs.
//!
//! - [`Rules`] and [`Blocked`]: Latest lists loaded from the engine for Settings › Rules,
//!   the reader's blocked-sender indicator, and AI agent proposal notifications.
//! - [`dialog`]: Modal editor for creating, editing, and reviewing proposed rules.
//!
//! `catmail_frontend::mailbox::rules` provides the form model and localized copy.

pub mod dialog;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use catmail_core::{BlockedSender, Rule, RuleId};
use catmail_frontend::mailbox::rules::Proposals;
use dialog::Request;
pub use dialog::review;

use crate::engine::client;
use crate::shell::Window;
use crate::shell::i18n;
use crate::toast::{Level, notify_offering, report};

/// Rules across all accounts: active rules in execution order followed by drafts.
#[derive(Clone, Default)]
pub struct Rules(pub Vec<Rule>);

/// Blocked sender addresses and domains across all accounts.
#[derive(Clone, Default)]
pub struct Blocked(pub Vec<BlockedSender>);

/// Non-reactive tracking for in-flight loads and previously announced draft proposals.
#[derive(Default)]
struct Reads {
    /// Sequence numbers for the latest loads so stale responses are discarded.
    rules: Cell<u64>,
    blocked: Cell<u64>,
    told: RefCell<Proposals>,
}

#[derive(Clone, Default)]
struct State(Rc<Reads>);

fn reads(w: Window) -> Rc<Reads> {
    w.local::<State>().with_untracked(|s| s.0.clone())
}

/// Loads both rules and blocked senders when the mailbox window opens.
pub fn load(w: Window) {
    load_rules(w);
    load_blocked(w);
}

/// Reloads rules from the engine and notifies the user of new agent draft proposals.
pub fn load_rules(w: Window) {
    let reads = reads(w);
    let read = reads.rules.get() + 1;
    reads.rules.set(read);
    w.spawn(async move {
        let rules = match client().rules(None).await {
            Ok(rules) => rules,
            Err(e) => return report(w, i18n::key("error.read_rules"), e),
        };
        if reads.rules.get() != read {
            return;
        }
        let news = reads.told.borrow_mut().news(&rules);
        w.local::<Rules>().set(Rules(rules));
        for (draft, said) in news {
            let review = move || review(w, draft);
            notify_offering(
                w,
                Level::Info,
                said,
                i18n::key("rule.review.review"),
                review,
            );
        }
    });
}

/// Reloads blocked senders from the engine.
pub fn load_blocked(w: Window) {
    let reads = reads(w);
    let read = reads.blocked.get() + 1;
    reads.blocked.set(read);
    w.spawn(async move {
        let blocked = match client().blocked_senders().await {
            Ok(blocked) => blocked,
            Err(e) => return report(w, i18n::key("error.read_rules"), e),
        };
        if reads.blocked.get() == read {
            w.local::<Blocked>().set(Blocked(blocked));
        }
    });
}

/// Runs a rule mutation in the background and reports errors under `failure`.
pub fn attempt<T>(
    w: Window,
    failure: &'static str,
    change: impl Future<Output = catmail_core::Result<T>> + 'static,
) {
    w.spawn(async move {
        if let Err(e) = change.await {
            report(w, i18n::key(failure), e);
        }
    });
}

/// Opens the review dialog for draft `id` if it still exists in [`Rules`] (see [`review`]).
fn open_review(w: Window, id: RuleId) {
    let request = w.local::<Rules>().with_untracked(|rules| {
        let draft = rules.0.iter().find(|r| r.id == id)?;
        Some(Request::review(draft, &rules.0))
    });
    if let Some(request) = request {
        dialog::open(w, request);
    }
}

/// Removes `entries` from the blocked senders list.
pub fn unblock(w: Window, entries: Vec<String>) {
    w.spawn(async move {
        for entry in entries {
            if let Err(e) = client().unblock_address(entry).await {
                return report(w, i18n::key("error.unblock"), e);
            }
        }
    });
}
