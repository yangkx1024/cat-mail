//! Main mailbox window containing the sidebar, message list, and active detail pane.
//!
//! Window state lives in `shell::local` (one signal per type, per window). Async
//! `MailClient` calls are awaited in nsh tasks on the nsh engine thread while the mail
//! engine executes work on its own runtime.

pub mod commands;
pub mod compose;
mod draft;
mod drag;
mod folder_commands;
pub mod list;
mod listing;
mod opened;
mod outbox;
pub mod panes;
mod picker;
mod reader;
mod rules;
pub mod sidebar;
mod update;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use catmail_core::{DraftId, Event, OutboxId, RecvError};
use catmail_frontend::composer::{ComposeFrom, UNDO_SEND_SECONDS};
use catmail_frontend::mailbox::refresh::{Refresh, Throttle};
use catmail_frontend::mailbox::{Ask, REFRESH_INTERVAL, Source};
use futures_util::StreamExt as _;
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::accounts::{self, Accounts};
use crate::engine::client;
use crate::shell::Window;
use crate::shell::i18n;
use crate::shell::theme::SelectableText as _;
use crate::toast::{self, Level};
use crate::windows::login::{self, SignIn};
use crate::{form, shell, shell::chrome, windows::settings};
use catmail_frontend::mailbox::list::Listing;
use listing::{Selected, SelectedPlace};

/// Pending refresh flags coalesced from engine events between reload intervals (not reactive).
#[derive(Clone, Default)]
struct Throttled(Rc<RefCell<Throttle>>);

#[derive(Clone, PartialEq)]
enum Opening {
    Waiting,
    Open,
    Failed(crate::engine::Failure),
}

/// Builds the main window view: blank while the engine opens, then either the mailbox or an error page.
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
        // Mounted above all pages so backup and restore dialogs work from any state.
        .child(crate::windows::backup::options_dialog(w))
        .child(crate::windows::backup::progress_dialog(w))
        .child(form::name_dialog(w))
        .children(form::window_layers(w))
}

/// Displays the startup failure reason and, when the store is restorable, a backup restore button (Settings is unavailable without an open engine).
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
                move || crate::windows::backup::restore(w),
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
}

/// Shows a sent / scheduled toast with Undo in the main window, restoring the draft if
/// clicked before the SMTP attempt begins.
fn show_sent_notice(w: Window, draft: DraftId, outbox: OutboxId, scheduled: bool) {
    let key = if scheduled {
        "toast.message_scheduled"
    } else {
        "toast.message_sent"
    };
    toast::notify_offering_for(
        w,
        Level::Info,
        i18n::key(key),
        i18n::key("common.undo"),
        Duration::from_secs(UNDO_SEND_SECONDS as u64),
        move || {
            w.spawn(async move {
                match client().cancel_outbox(outbox).await {
                    Ok(_) => compose::open(w, ComposeFrom::Draft(draft)),
                    Err(e) => toast::report(w, i18n::key("error.undo_send"), e),
                }
            });
        },
    );
}

fn mailbox(w: Window) -> impl IntoElement {
    shell::set_sent_notice_handler(show_sent_notice);
    shell::flush_sent_notices(w);
    sidebar::load(w);
    // Report any server-refused changes that settled while no window was open.
    commands::report_refused_changes(w);
    crate::windows::rules::load(w);
    spawn(watch_events(w));
    // Before the first list is read: it is read the way the setting says.
    effect(move || {
        let on = crate::windows::settings::group_conversations(w);
        untracked(|| listing::group_conversations(w, on));
    });
    effect(move || {
        let place = w.local::<SelectedPlace>().with(|s| s.0.clone());
        // Clear any active search when switching to a sidebar place.
        untracked(|| {
            listing::clear_search(w);
            listing::show(w, place.map(Source::Place));
        });
    });
    effect(move || reader::follow_open(w));
    // Remember the selected place so the next main window reopens here.
    effect(move || shell::left_at(w.local::<SelectedPlace>().with(|s| s.0.clone())));
    // Handle requests ([`Ask`]) queued before or arriving after the mailbox opens.
    let (asked, mut asks) = shell::follow_asks();
    for ask in asked {
        // What was asked for before the window was there: steps of their own, as those the
        // task below takes, not values that follow what the window is built from.
        untracked(|| on_ask(w, ask));
    }
    spawn(async move {
        while let Some(ask) = asks.next().await {
            on_ask(w, ask);
        }
    });
    // Show the non-cancellable sign-in page when no accounts exist.
    effect(move || {
        let none = w
            .local::<Accounts>()
            .with(|a| a.0.as_ref().is_some_and(Vec::is_empty));
        // The last account going is what opens the page; it stays until it is left.
        if none {
            untracked(|| {
                if w.local::<SignIn>().get().0.is_none() {
                    login::add_account(w, false);
                }
            });
        }
    });
    form::keys_unless_asked(w, move || {
        compose::bind_keys(w);
        settings::bind_keys(w, true);
        on_key("mod+shift+n", move |_| accounts::sync(w));
        on_key("F5", move |_| accounts::sync(w));
        on_key("mod+f", move |_| list::focus_search(w));
    });
    // Open Settings immediately when requested via environment variable (for automated screenshots).
    if std::env::var_os("CATMAIL_GUI_SETTINGS").is_some() {
        settings::open(w);
    }
    // Clear selection on Escape when no modal dialog consumes the key.
    form::keys_without_dialog(w, move || {
        on_key("escape", move |_| w.local::<Selected>().set(Selected(None)));
    });
    view()
        .flex_1()
        .child(dynamic(move || match w.local::<SignIn>().get().0 {
            // Render the sign-in page with its own header bar and back action.
            Some(cancellable) => login::sign_in_page(w, cancellable).into_element(),
            None => panes::panes(w).into_element(),
        }))
        .child(settings::dialog(w))
        .child(login::identity_dialog(w))
        .child(login::sign_in_again_dialog(w))
        .child(crate::windows::rules::dialog::dialog(w))
}

fn on_ask(w: Window, ask: Ask) {
    match ask {
        Ask::GoTo(to) => sidebar::go_to(w, to),
        Ask::Compose => sidebar::compose(w),
        Ask::Settings if !form::question_open(w) => settings::open(w),
        Ask::Settings => {}
    }
}

/// Subscribes to engine events and throttles UI reloads per `REFRESH_INTERVAL` during sync bursts.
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
    let shown = w.local::<Listing>().with_untracked(|l| l.source().cloned());
    let refresh = Refresh::after(event, shown.as_ref(), &sidebar::shown_folders(w));
    let refresh = throttle(w).borrow_mut().ask(refresh);
    read_again(w, refresh);
    opened::on_event(w, event);
    match event {
        Some(&Event::AccountStatusChanged { account }) => sidebar::status_changed(w, account),
        Some(&Event::DraftsChanged { account }) => sidebar::count_drafts(w, account),
        // A lagged stream may have dropped a `ChangesRefused` event.
        Some(Event::ChangesRefused { .. }) | None => commands::report_refused_changes(w),
        _ => {}
    }
}

fn throttle(w: Window) -> Rc<RefCell<Throttle>> {
    w.local::<Throttled>().with_untracked(|t| t.0.clone())
}

/// Reloads the sections flagged by [`Throttle::ask`] or [`Throttle::elapsed`], then waits one `REFRESH_INTERVAL` before flushing deferred refreshes.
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
