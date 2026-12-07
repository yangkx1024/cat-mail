//! Mailbox entry points for creating rules from a message or search and blocking/checking
//! senders (delegating rule storage and dialogs to `crate::windows::rules`).

use catmail_frontend::mailbox::commands;
use catmail_frontend::mailbox::rules::{self as model, RuleForm};
use nsh_core::prelude::untracked;

use crate::accounts::first_account;
use crate::form;
use crate::mailbox::listing::{self, SearchText};
use crate::shell::Window;
use crate::windows::rules::Blocked;
use crate::windows::rules::dialog::{self, Request};

/// Opens the rule editor prefilled with criteria matching the selected message.
pub fn filter_like_selected(w: Window) {
    if let Some(message) = untracked(|| listing::selected_message(w)) {
        dialog::open(
            w,
            Request::new(message.account_id, RuleForm::like(&message)),
        );
    }
}

/// Opens the rule editor prefilled from the current search query (defaulting to the first account).
pub fn from_search(w: Window) {
    let typed = w.local::<SearchText>().with_untracked(|t| t.0.clone());
    if let Some(account) = first_account(w) {
        dialog::open(w, Request::new(account, RuleForm::from_search(&typed)));
    }
}

/// Confirms and blocks the selected message's senders, moving the message to Junk and advancing selection.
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

/// Returns block-list entries matching the selected message's senders (reactive).
pub fn blocking_selected(w: Window) -> Vec<String> {
    let Some(message) = listing::selected_message(w) else {
        return Vec::new();
    };
    w.local::<Blocked>()
        .with(|b| model::blocking(&b.0, &message.from))
}
