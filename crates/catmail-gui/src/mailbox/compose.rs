//! Actions that launch a composer window (`crate::windows::composer`) from the mailbox for a new
//! message, reply, forward, or existing draft.

use catmail_frontend::composer::{ComposeFrom, new_message_account};
use nsh_core::element::desktop::MenuItem;
use nsh_core::prelude::*;

use crate::accounts::with_accounts;
use crate::engine::client;
use crate::mailbox::listing::{self, SelectedPlace};
use crate::shell;
use crate::shell::Window;
use crate::shell::i18n;
use crate::toast::report;
use crate::windows::composer;

/// Creates or loads the draft for `from` and opens its composer window, reporting errors in the mailbox window.
pub fn open(w: Window, from: ComposeFrom) {
    w.spawn(async move {
        if !shell::begin_opening(from) {
            return;
        }
        let opened = from.start(&client()).await;
        if let Err(e) = &opened {
            report(w, i18n::key("error.start_message"), e);
        }
        shell::opened(from, opened.ok(), composer::view);
    });
}

/// Starts a new message using the currently selected place's account, or the first account.
pub fn new_message(w: Window) {
    let place = w.local::<SelectedPlace>().with_untracked(|p| p.0);
    let account = with_accounts(w, |accounts| new_message_account(place, accounts));
    if let Some(account) = account {
        open(w, ComposeFrom::New(account));
    }
}

/// Replies to the currently selected message (to the sender only, or to all recipients when `all` is `true`).
pub fn reply(w: Window, all: bool) {
    if let Some(message) = untracked(move || listing::selected_id(w)) {
        open(w, ComposeFrom::Reply { message, all });
    }
}

/// Forwards the currently selected message inline or as an attachment when `as_attachment` is `true`.
pub fn forward(w: Window, as_attachment: bool) {
    if let Some(message) = untracked(move || listing::selected_id(w)) {
        open(
            w,
            ComposeFrom::Forward {
                message,
                as_attachment,
            },
        );
    }
}

pub fn choose_forward(w: Window) {
    let items = vec![
        MenuItem::new(i18n::t_now("command.forward")).on_select(move || forward(w, false)),
        MenuItem::new(i18n::t_now("command.forward_as_attachment"))
            .on_select(move || forward(w, true)),
    ];
    w.open_menu(items);
}

pub fn bind_keys(w: Window) {
    on_key("mod+n", move |_| new_message(w));
    on_key("mod+r", move |_| reply(w, false));
    on_key("mod+shift+r", move |_| reply(w, true));
    on_key("mod+shift+f", move |_| forward(w, false));
}
