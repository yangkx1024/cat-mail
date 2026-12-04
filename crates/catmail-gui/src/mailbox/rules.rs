//! The commands on rules that start from a message or a search: a rule for mail like the
//! selected message, one for what a search finds, blocking the message's sender, and
//! whether that sender is blocked. The rules and their dialog are `crate::windows::rules`'.

use catmail_frontend::mailbox::commands;
use catmail_frontend::mailbox::rules::{self as model, RuleForm};
use nsh_core::prelude::untracked;

use crate::accounts::with_accounts;
use crate::form;
use crate::mailbox::listing::{self, SearchText};
use crate::shell::Window;
use crate::windows::rules::{Blocked, Request, dialog};

/// A new rule for mail like the selected message: from its sender, in its account.
pub fn filter_like_selected(w: Window) {
    if let Some(message) = untracked(|| listing::selected_message(w)) {
        dialog::open(
            w,
            Request::new(message.account_id, RuleForm::like(&message)),
        );
    }
}

/// A new rule for what the search typed finds, in the first account: the dialog offers
/// the others.
pub fn from_search(w: Window) {
    let typed = w.local::<SearchText>().with_untracked(|t| t.0.clone());
    let account = with_accounts(w, |a| a.first().map(|e| e.account.id));
    if let Some(account) = account {
        dialog::open(w, Request::new(account, RuleForm::from_search(&typed)));
    }
}

/// Blocks the selected message's senders, asking first: it moves to its account's Junk
/// folder, and the list goes on to the next.
pub fn block_selected_sender(w: Window) {
    let Some(message) = untracked(|| listing::selected_message(w)) else {
        return;
    };
    let Some(confirm) = model::block_sender(&message) else {
        return;
    };
    form::confirm_then(w, confirm, move || {
        listing::run_change(w, commands::block_sender(message.id));
    });
}

/// The entries of the block list that block the selected message's senders. Tracked.
pub fn blocking_selected(w: Window) -> Vec<String> {
    let Some(message) = listing::selected_message(w) else {
        return Vec::new();
    };
    w.local::<Blocked>()
        .with(|b| model::blocking(&b.0, &message.from))
}
