//! The rules that sort arriving mail and the blocked senders, as the main window last
//! read them: Settings › Rules lists them, the reader says whether the open message's
//! sender is blocked, and a draft an AI agent proposes meanwhile is told about. And a
//! rule's dialog ([`dialog`]), which the mailbox and Settings open. What they say is
//! `catmail_frontend::mailbox::rules`'.

pub mod dialog;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use catmail_core::{BlockedSender, Event, Rule, RuleId};
use catmail_frontend::mailbox::rules::Proposals;
use dialog::Request;

use crate::engine::client;
use crate::shell::Window;
use crate::shell::i18n;
use crate::toast::{Level, notify_offering, report};

/// The rules of every account: the active ones in the order they run, then the drafts.
#[derive(Clone, Default)]
pub struct Rules(pub Vec<Rule>);

/// The senders blocked, in every account.
#[derive(Clone, Default)]
pub struct Blocked(pub Vec<BlockedSender>);

/// The reads under way, and the drafts told about. Not reactive.
#[derive(Default)]
struct Reads {
    /// The last read of each started: an older one that ends later is dropped.
    rules: Cell<u64>,
    blocked: Cell<u64>,
    told: RefCell<Proposals>,
}

#[derive(Clone, Default)]
struct State(Rc<Reads>);

fn reads(w: Window) -> Rc<Reads> {
    w.local::<State>().with_untracked(|s| s.0.clone())
}

/// Reads both, as the mailbox opens.
pub fn load(w: Window) {
    load_rules(w);
    load_blocked(w);
}

/// Reads again what `event` may have changed; everything after missed events (`None`).
pub fn on_event(w: Window, event: Option<&Event>) {
    match event {
        // A folder deleted leaves the rules that moved mail to it unable to run.
        Some(
            Event::RulesChanged { .. }
            | Event::AccountRemoved { .. }
            | Event::FoldersChanged { .. },
        ) => load_rules(w),
        Some(Event::BlockedChanged) => load_blocked(w),
        Some(_) => {}
        None => load(w),
    }
}

fn load_rules(w: Window) {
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

fn load_blocked(w: Window) {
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

/// Makes a change to the rules, saying under `failure` if it couldn't be made: the
/// engine's event shows one that was.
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

/// Opens the draft `id` for review, as the window has it now; nothing if it is gone.
pub fn review(w: Window, id: RuleId) {
    let request = w.local::<Rules>().with_untracked(|rules| {
        let draft = rules.0.iter().find(|r| r.id == id)?;
        Some(Request::review(draft, &rules.0))
    });
    if let Some(request) = request {
        dialog::open(w, request);
    }
}

/// Takes `entries` off the block list.
pub fn unblock(w: Window, entries: Vec<String>) {
    w.spawn(async move {
        for entry in entries {
            if let Err(e) = client().unblock_address(entry).await {
                return report(w, i18n::key("error.unblock"), e);
            }
        }
    });
}
