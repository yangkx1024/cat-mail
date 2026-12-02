//! Starting a message from the mailbox: a new one, a reply, a forward, a draft opened
//! again. These run in the mailbox's view; the window they open is
//! `crate::windows::composer`'s.

use catmail_frontend::composer::{ComposeFrom, new_message_account};
use nsh_core::element::desktop::{MenuItem, popup_menu};
use nsh_core::prelude::*;

use crate::accounts::with_accounts;
use crate::engine::client;
use crate::mailbox::listing::{self, SelectedPlace};
use crate::shell;
use crate::shell::Window;
use crate::shell::i18n;
use crate::toast::report;
use crate::windows::composer;

/// Opens a composer window for `from`, from the mailbox. The draft is made (or read)
/// first; failures are reported in the mailbox.
pub fn open(w: Window, from: ComposeFrom) {
    w.spawn(async move {
        if !shell::begin_opening(from) {
            return;
        }
        let opened = from.start(&client()).await;
        if let Err(e) = &opened {
            report(w, i18n::Text::key("error.start_message"), e);
        }
        shell::opened(from, opened.ok(), composer::view);
    });
}

/// A new message, from the account of the place shown (or else the first).
pub fn new_message(w: Window) {
    let place = w.local::<SelectedPlace>().with_untracked(|p| p.0);
    let account = with_accounts(w, |accounts| new_message_account(place, accounts));
    if let Some(account) = account {
        open(w, ComposeFrom::New(account));
    }
}

/// A reply to the message open, to its sender or to everyone it went to.
pub fn reply(w: Window, all: bool) {
    if let Some(message) = untracked(move || listing::selected_id(w)) {
        open(w, ComposeFrom::Reply { message, all });
    }
}

/// A forward of the message open: quoting it, or with `as_attachment` attaching it
/// whole.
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
    // Nothing waits on it closing.
    drop(popup_menu(items));
}

pub fn bind_keys(w: Window) {
    on_key("mod+n", move |_| new_message(w));
    on_key("mod+r", move |_| reply(w, false));
    on_key("mod+shift+r", move |_| reply(w, true));
    on_key("mod+shift+f", move |_| forward(w, false));
}
