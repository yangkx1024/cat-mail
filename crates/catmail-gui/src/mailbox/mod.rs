//! The window: the sidebar, the list, and the message open in a web view.
//!
//! State is the window's own (`shell::local`: one signal per type, per window). The
//! client's futures are awaited in nsh tasks on nsh's engine thread; the engine does the
//! work on its own runtime.

pub mod commands;
pub mod compose;
mod draft;
mod folder_commands;
pub mod list;
mod listing;
mod outbox;
pub mod panes;
mod picker;
mod reader;
mod rules;
pub mod sidebar;
mod update;

use std::cell::RefCell;
use std::rc::Rc;

use catmail_core::{Event, RecvError};
use catmail_frontend::mailbox::refresh::{Refresh, Throttle};
use catmail_frontend::mailbox::{Ask, Place, REFRESH_INTERVAL};
use futures_util::StreamExt as _;
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::accounts::{self, Accounts};
use crate::engine::client;
use crate::shell::Window;
use crate::shell::theme::SelectableText as _;
use crate::windows::login::{self, SignIn};
use crate::{form, shell, shell::chrome, toast, windows::settings};
use catmail_frontend::mailbox::list::Listing;
use listing::{Selected, SelectedPlace};

/// What the engine's events ask to read again, held back between reads. Not reactive.
#[derive(Clone, Default)]
struct Throttled(Rc<RefCell<Throttle>>);

#[derive(Clone, PartialEq)]
enum Opening {
    Waiting,
    Open,
    Failed(crate::engine::Failure),
}

/// The main window's view: empty while the engine opens (usually a moment), then the
/// mailbox, or why there is none.
pub fn window(w: Window) -> impl IntoElement {
    settings::follow(w);
    chrome::unified();
    let opening = signal(Opening::Waiting);
    spawn(async move {
        opening.set(match crate::engine::opened().await {
            Ok(client) => {
                crate::windows::backup::tell_restored(w, &client);
                Opening::Open
            }
            Err(e) => Opening::Failed(e),
        });
    });
    view()
        .flex_1()
        .bg(move || theme().background)
        .child(dynamic(move || match opening.get() {
            Opening::Waiting => chrome::page(view()).into_element(),
            Opening::Open => mailbox(w).into_element(),
            Opening::Failed(failure) => chrome::page(failed(w, failure)).into_element(),
        }))
        .child(toast::toasts(w))
}

/// Why there is no mailbox and, where a backup can take the place of what couldn't be
/// opened (damaged, or a later catmail's), the way to restore one: the settings, where
/// restoring otherwise is, need the engine.
fn failed(w: Window, failure: crate::engine::Failure) -> impl IntoElement {
    let restore = failure.restorable.then(|| {
        view()
            .items_center()
            .gap(px(12.0))
            .pt(px(8.0))
            .child(
                text(|| crate::shell::i18n::t("error.open_mail_data_restore_help"))
                    .text_sm()
                    .text_center()
                    .max_w(px(460.0))
                    .text_color(move || theme().muted_foreground),
            )
            .child(crate::buttons::text_button(
                crate::shell::i18n::key("error.open_mail_data_restore"),
                true,
                move || crate::windows::backup::restore(w, || {}),
            ))
    });
    view()
        .flex_1()
        .items_center()
        .justify_center()
        .gap(px(8.0))
        .p(px(24.0))
        .child(
            text(|| crate::shell::i18n::t("error.open_mail_data"))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().foreground),
        )
        .child(
            text(failure.reason)
                .text_sm()
                .selectable_text()
                .text_color(move || theme().muted_foreground),
        )
        .children(restore)
        // Which an encrypted backup's passphrase is asked for with, and what a long
        // restore is followed in.
        .child(form::name_dialog(w))
        .child(crate::windows::backup::progress_dialog(w))
}

fn mailbox(w: Window) -> impl IntoElement {
    sidebar::load(w);
    // Those refused while no window was open.
    commands::report_refused_changes(w);
    crate::windows::rules::load(w);
    spawn(watch_events(w));
    effect(move || {
        let place = w.local::<SelectedPlace>().with(|s| s.0);
        // Leaving a search for a place: the place's rows, not the results.
        untracked(|| {
            listing::clear_search(w);
            listing::show(w, place.map(Place::source));
        });
    });
    effect(move || reader::follow_selection(w));
    // The next main window opens where this one was.
    effect(move || shell::left_at(w.local::<SelectedPlace>().with(|s| s.0)));
    // The tray's and the notifications': before this mailbox opened, and from now on.
    let (asked, mut asks) = shell::follow_asks();
    for ask in asked {
        on_ask(w, ask);
    }
    spawn(async move {
        while let Some(ask) = asks.next().await {
            on_ask(w, ask);
        }
    });
    // No account: the sign-in page, which can't be left.
    effect(move || {
        let none = w
            .local::<Accounts>()
            .with(|a| a.0.as_ref().is_some_and(Vec::is_empty));
        if none && untracked(|| w.local::<SignIn>().get().0.is_none()) {
            login::add_account(w, false);
        }
    });
    compose::bind_keys(w);
    settings::bind_keys(w);
    on_key("mod+shift+n", move |_| accounts::sync(w));
    on_key("F5", move |_| accounts::sync(w));
    on_key("mod+f", move |_| list::focus_search(w));
    // Open at once, for looking at it without a mouse (screenshots).
    if std::env::var_os("CATMAIL_GUI_SETTINGS").is_some() {
        settings::open(w);
    }
    // Escape closes what is open: a dialog first, which takes it then.
    form::keys_without_dialog(w, move || {
        on_key("escape", move |_| w.local::<Selected>().set(Selected(None)));
    });
    view()
        .flex_1()
        .child(dynamic(move || match w.local::<SignIn>().get().0 {
            // Its own bar at the top, with its way out.
            Some(cancellable) => login::sign_in_page(w, cancellable).into_element(),
            None => panes::panes(w).into_element(),
        }))
        .child(settings::dialog(w))
        .child(login::identity_dialog(w))
        .child(login::sign_in_again_dialog(w))
        .child(crate::windows::rules::dialog::dialog(w))
        .child(crate::windows::backup::options_dialog(w))
        .child(crate::windows::backup::progress_dialog(w))
        .child(form::name_dialog(w))
}

fn on_ask(w: Window, ask: Ask) {
    match ask {
        Ask::GoTo(to) => sidebar::go_to(w, to),
        Ask::Compose => sidebar::compose(w),
    }
}

/// Follows the engine's events (`Refresh::after`): what they change is
/// read again, a burst of them (a sync sends one per batch of messages) a read per
/// interval.
async fn watch_events(w: Window) {
    let mut events = client().subscribe();
    loop {
        let event = match events.recv().await {
            Ok(event) => Some(event),
            Err(RecvError::Lagged(_)) => None,
            Err(RecvError::Closed) => return,
        };
        on_event(w, event.as_ref());
    }
}

fn on_event(w: Window, event: Option<&Event>) {
    if event.is_none() {
        // Before reading the sidebar again, so the read isn't taken for an old one.
        sidebar::missed_events(w);
    }
    let shown = w.local::<Listing>().with_untracked(|l| l.source().cloned());
    let refresh = Refresh::after(event, shown.as_ref(), &sidebar::shown_folders(w));
    let refresh = throttle(w).borrow_mut().ask(refresh);
    read_again(w, refresh);
    match event {
        Some(&Event::AccountStatusChanged { account }) => sidebar::status_changed(w, account),
        Some(&Event::DraftsChanged { account }) => sidebar::count_drafts(w, account),
        // Missed events may have been some.
        Some(Event::ChangesRefused { .. }) | None => commands::report_refused_changes(w),
        _ => {}
    }
}

fn throttle(w: Window) -> Rc<RefCell<Throttle>> {
    w.local::<Throttled>().with_untracked(|t| t.0.clone())
}

/// Reads the sidebar, the list, the rules or the blocked senders again, as
/// [`Throttle::ask`] or [`Throttle::elapsed`] said, and waits out an interval after that.
fn read_again(w: Window, refresh: Refresh) {
    if refresh.is_empty() {
        return;
    }
    if refresh.sidebar {
        sidebar::load(w);
    }
    if refresh.list {
        listing::refresh(w);
    }
    if refresh.rules {
        crate::windows::rules::load_rules(w);
    }
    if refresh.blocked {
        crate::windows::rules::load_blocked(w);
    }
    w.spawn(async move {
        timer(REFRESH_INTERVAL).await;
        let held = throttle(w).borrow_mut().elapsed();
        read_again(w, held);
    });
}
