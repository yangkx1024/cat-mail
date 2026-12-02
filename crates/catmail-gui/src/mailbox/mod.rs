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
use crate::shell::local;
use crate::shell::tasks::in_view;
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
    Failed(String),
}

/// The main window's view: empty while the engine opens (usually a moment), then the
/// mailbox, or why there is none.
pub fn window() -> impl IntoElement {
    settings::follow();
    chrome::unified();
    let opening = signal(Opening::Waiting);
    spawn(async move {
        opening.set(match crate::engine::opened().await {
            Ok(_) => Opening::Open,
            Err(e) => Opening::Failed(e),
        });
    });
    view()
        .flex_1()
        .bg(move || theme().background)
        .child(dynamic(move || match opening.get() {
            Opening::Waiting => chrome::page(view()).into_element(),
            Opening::Open => mailbox().into_element(),
            Opening::Failed(reason) => chrome::page(failed(reason)).into_element(),
        }))
        .child(toast::toasts())
}

fn failed(reason: String) -> impl IntoElement {
    view()
        .flex_1()
        .items_center()
        .justify_center()
        .gap(px(8.0))
        .p(px(24.0))
        .child(
            text("Couldn't open the mail data")
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().foreground),
        )
        .child(
            text(reason)
                .text_sm()
                .selectable_text()
                .text_color(move || theme().muted_foreground),
        )
}

fn mailbox() -> impl IntoElement {
    sidebar::load();
    // Those refused while no window was open.
    commands::report_refused_changes();
    spawn(watch_events());
    effect(move || {
        let place = local::<SelectedPlace>().with(|s| s.0);
        // Leaving a search for a place: the place's rows, not the results.
        untracked(|| {
            listing::clear_search();
            listing::show(place.map(Place::source));
        });
    });
    effect(reader::follow_selection);
    // The next main window opens where this one was.
    effect(|| shell::left_at(local::<SelectedPlace>().with(|s| s.0)));
    // The tray's and the notifications': before this mailbox opened, and from now on.
    let (asked, mut asks) = shell::follow_asks();
    asked.into_iter().for_each(on_ask);
    spawn(async move {
        while let Some(ask) = asks.next().await {
            on_ask(ask);
        }
    });
    // No account: the sign-in page, which can't be left.
    effect(|| {
        let none = local::<Accounts>().with(|a| a.0.as_ref().is_some_and(Vec::is_empty));
        if none && untracked(|| local::<SignIn>().get().0.is_none()) {
            login::add_account(false);
        }
    });
    compose::bind_keys();
    settings::bind_keys(true);
    on_key("mod+shift+n", |_| accounts::sync());
    on_key("F5", |_| accounts::sync());
    on_key("mod+f", |_| list::focus_search());
    // Open at once, for looking at it without a mouse (screenshots).
    if std::env::var_os("CATMAIL_GUI_SETTINGS").is_some() {
        settings::open();
    }
    // Escape closes what is open: a dialog first, which takes it then.
    form::keys_without_dialog(|| {
        on_key("escape", |_| local::<Selected>().set(Selected(None)));
    });
    view()
        .flex_1()
        .child(dynamic(move || match local::<SignIn>().get().0 {
            // Its own bar at the top, with its way out.
            Some(cancellable) => login::sign_in_page(cancellable).into_element(),
            None => panes::panes().into_element(),
        }))
        .child(settings::dialog())
        .child(login::identity_dialog())
        .child(login::sign_in_again_dialog())
        .child(form::name_dialog())
}

fn on_ask(ask: Ask) {
    match ask {
        Ask::GoTo(to) => sidebar::go_to(to),
        Ask::Compose => sidebar::compose(),
    }
}

/// Follows the engine's events (`Refresh::after`): what they change is
/// read again, a burst of them (a sync sends one per batch of messages) a read per
/// interval.
async fn watch_events() {
    let mut events = client().subscribe();
    loop {
        let event = match events.recv().await {
            Ok(event) => Some(event),
            Err(RecvError::Lagged(_)) => None,
            Err(RecvError::Closed) => return,
        };
        on_event(event.as_ref());
    }
}

fn on_event(event: Option<&Event>) {
    if event.is_none() {
        // Before reading the sidebar again, so the read isn't taken for an old one.
        sidebar::missed_events();
    }
    let shown = local::<Listing>().with_untracked(|l| l.source().cloned());
    let refresh = Refresh::after(event, shown.as_ref(), &sidebar::shown_folders());
    let refresh = throttle().borrow_mut().ask(refresh);
    read_again(refresh);
    match event {
        Some(&Event::AccountStatusChanged { account }) => sidebar::status_changed(account),
        Some(&Event::DraftsChanged { account }) => sidebar::count_drafts(account),
        // Missed events may have been some.
        Some(Event::ChangesRefused { .. }) | None => commands::report_refused_changes(),
        _ => {}
    }
}

fn throttle() -> Rc<RefCell<Throttle>> {
    local::<Throttled>().with_untracked(|t| t.0.clone())
}

/// Reads the sidebar or the list again, as [`Throttle::ask`] or [`Throttle::elapsed`]
/// said, and waits out an interval after that.
fn read_again(refresh: Refresh) {
    if refresh.is_empty() {
        return;
    }
    if refresh.sidebar {
        sidebar::load();
    }
    if refresh.list {
        listing::refresh();
    }
    in_view(async {
        timer(REFRESH_INTERVAL).await;
        let held = throttle().borrow_mut().elapsed();
        read_again(held);
    });
}
