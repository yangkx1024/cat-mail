//! Left sidebar pane displaying accounts, folders, labels, connection status, and update controls.
//!
//! - Group ordering, folding state, and refresh diffs live in `catmail_frontend::mailbox::sidebar`.
//! - Folder context-menu actions (create, rename, delete) live in `folder_commands.rs`.
//! - Bottom bar hosts Settings, AI-proposed rule draft badges, connection error remedies, and
//!   the app update button.

use std::cell::RefCell;
use std::rc::Rc;

use catmail_core::{AccountId, FolderId};
use catmail_frontend::mailbox::sidebar::{
    Folds, Group, Heading, Item, Loaded, Selection, SidebarModel, sidebar_groups,
};
use catmail_frontend::mailbox::{
    self, AccountEntry, ConnectionNote, Destination, Place, Remedy, SYNC_ON_OPEN_AFTER, Source,
};
use nsh_base::theme;
use nsh_core::ContextMenuEvent;
use nsh_core::prelude::*;

use crate::accounts::{Accounts, has_accounts, with_accounts};
use crate::buttons::{
    Size, fold_button, fold_label, icon_button, menu_item, menu_item_background, primary_button,
    text_button, tooltip,
};
use crate::engine::client;
use crate::icons::{Icon, icon};
use crate::mailbox::compose;
use crate::mailbox::drag;
use crate::mailbox::folder_commands::{folder_menu, rename_selected, unified_menu};
use crate::mailbox::listing::{self, SelectedPlace};
use crate::mailbox::update::update_button;
use crate::motion;
use crate::shell::Window;
use crate::shell::i18n::{self, Label};
use crate::toast::report;
use crate::windows::login;
use crate::{form, shell::chrome, windows::settings};

/// Non-reactive wrapper around [`SidebarModel`] tracking sidebar reload generation state.
#[derive(Clone, Default)]
struct Reads(Rc<RefCell<SidebarModel>>);

fn reads(w: Window) -> Rc<RefCell<SidebarModel>> {
    w.local::<Reads>().with_untracked(|r| r.0.clone())
}

/// Reloads accounts, folders, drafts, and outbox counts, coalescing overlapping requests.
pub fn load(w: Window) {
    let reads = reads(w);
    let Some(read) = reads.borrow_mut().start_read() else {
        return;
    };
    w.spawn(async move {
        let loaded = client().overview().await;
        let again = reads.borrow_mut().finish_read();
        match loaded {
            Ok(overviews) => {
                let place = listing::selected_place(w);
                let loaded = w.local::<Accounts>().with_untracked(|shown| {
                    let status = |id| client().account_status(id);
                    let shown = shown.0.as_deref();
                    reads
                        .borrow_mut()
                        .loaded(read, overviews, status, shown, place)
                });
                if let Some(loaded) = loaded {
                    show(w, loaded);
                }
            }
            Err(e) => report(w, i18n::key("error.load_folders"), e),
        }
        if again {
            load(w);
        }
    });
}

fn show(w: Window, loaded: Loaded) {
    w.local::<Accounts>().set(Accounts(Some(loaded.accounts)));
    listing::set_labels(w);
    match loaded.selection {
        Selection::Keep => {}
        Selection::KeepAndRefresh => listing::refresh(w),
        Selection::Go(place) => select(w, place),
    }
    if let Some(message) = loaded.reveal {
        listing::reveal(w, message);
    }
    if loaded.compose {
        compose::new_message(w);
    }
}

/// Navigates to `to` (restoring the previous window place or opening a notified message) once accounts are loaded.
pub fn go_to(w: Window, to: Destination) {
    let Some((place, message)) = with_accounts(w, |a| reads(w).borrow_mut().go_to(to, a)) else {
        return;
    };
    select(w, Some(place));
    if let Some(message) = message {
        listing::reveal(w, message);
    }
}

/// Opens a new composer from the active account once accounts are loaded.
pub fn compose(w: Window) {
    if reads(w).borrow_mut().compose() {
        compose::new_message(w);
    }
}

/// Updates only `account`'s draft count in place after draft auto-saves.
pub fn count_drafts(w: Window, account: AccountId) {
    let change = reads(w).borrow_mut().drafts_changed(account);
    w.spawn(async move {
        let counted = client().count_drafts(account).await;
        if !reads(w).borrow().is_latest_count(account, change) {
            return; // Ignore stale result because a newer count request is already in flight.
        }
        match counted {
            Ok(drafts) => update_account(w, account, |entry| entry.drafts = drafts),
            // Fall back to a full sidebar reload on error so counts recover and errors surface.
            Err(e) => {
                tracing::warn!(%account, error = %e, "couldn't count the drafts");
                load(w);
            }
        }
    });
}

pub fn status_changed(w: Window, account: AccountId) {
    let status = client().account_status(account);
    update_account(w, account, |entry| entry.status = status);
}

fn update_account(w: Window, account: AccountId, change: impl FnOnce(&mut AccountEntry)) {
    let accounts = w.local::<Accounts>();
    let shown = |a: &Accounts| {
        a.0.iter()
            .flatten()
            .find(|e| e.account.id == account)
            .cloned()
    };
    let Some(mut entry) = accounts.with_untracked(shown) else {
        return;
    };
    change(&mut entry);
    let unchanged = accounts.with_untracked(|a| {
        a.0.iter()
            .flatten()
            .any(|e| e.account.id == account && *e == entry)
    });
    if unchanged {
        return;
    }
    accounts.update(|a| {
        if let Some(shown) = a.0.iter_mut().flatten().find(|e| e.account.id == account) {
            *shown = entry;
        }
    });
}

/// Selects `place`, expands its owning account or unified row, and syncs what it lists if that is stale.
pub fn select(w: Window, place: Option<Place>) {
    let selected = w.local::<SelectedPlace>();
    if place.is_some() && selected.with_untracked(|p| p.0 == place) {
        // Re-clicking the already selected place during a search clears the search and restores that place.
        if matches!(listing::source(w), Some(Source::Search(_))) {
            listing::clear_search(w);
            listing::show(w, place.map(Source::Place));
        }
        return;
    }
    if let Some(place) = &place {
        let shown = w.local::<Folds>();
        let mut folds = shown.with_untracked(Clone::clone);
        with_accounts(w, |accounts| folds.reveal(place, accounts));
        // Setting the signal rebuilds the sidebar, so leave it when nothing unfolds.
        if shown.with_untracked(|shown| *shown != folds) {
            shown.set(folds);
        }
    }
    if place.as_ref().is_some_and(Place::spans_folders) {
        w.spawn(async move {
            if let Err(error) = client().sync_if_older(SYNC_ON_OPEN_AFTER).await {
                tracing::warn!(%error, "couldn't sync for the opened place");
            }
        });
    }
    selected.set(SelectedPlace(place));
    for folder in shown_folders(w) {
        w.spawn(async move {
            let error = match client().sync_folder(folder, SYNC_ON_OPEN_AFTER).await {
                Ok(report) => report.and_then(|r| r.error).map(|e| e.message),
                Err(e) => Some(e.to_string()),
            };
            if let Some(error) = error {
                tracing::warn!(%folder, %error, "couldn't sync the opened folder");
            }
        });
    }
}

/// Returns the IDs of the folders the selected place lists ([`Place::folders`]; untracked).
pub fn shown_folders(w: Window) -> Vec<FolderId> {
    let Some(place) = listing::selected_place(w) else {
        return Vec::new();
    };
    with_accounts(w, |accounts| {
        place.folders(accounts).iter().map(|f| f.id).collect()
    })
}

/// Expands or collapses `item` if it has subfolders.
fn toggle_folder(w: Window, item: ReadSignal<Item>) {
    let (key, open) = item.with_untracked(|i| (i.key.clone(), i.open));
    if let Some(open) = open {
        w.local::<Folds>()
            .update(|f| f.set_folder_open(&key, !open));
    }
}

pub fn sidebar(w: Window) -> impl IntoElement {
    // Expand every account automatically when `CATMAIL_GUI_UNFOLD` is set (for automated screenshots).
    if std::env::var_os("CATMAIL_GUI_UNFOLD").is_some() {
        w.local::<Folds>().update(Folds::unfold_all);
    }
    let groups = computed(move || {
        w.local::<Folds>().with(|folds| {
            w.local::<Accounts>()
                .with(|a| sidebar_groups(a.list(), folds))
        })
    });
    let note = computed(move || {
        w.local::<Accounts>()
            .with(|a| mailbox::connection_note(a.list()))
    });
    let text_of_note =
        move || note.with(|n| n.as_ref().map(|n| i18n::text(n.text())).unwrap_or_default());
    let remedy = computed(move || note.with(|n| n.as_ref().and_then(ConnectionNote::remedy)));
    form::keys_without_dialog(w, move || on_key("F2", move |_| rename_selected(w)));
    // Fill the resizable sidebar container width.
    view()
        .flex_1()
        .bg(move || theme().sidebar)
        // Reserve top drag/button clearance on platforms with integrated window controls.
        .child(when(chrome::has_window_buttons, chrome::move_row))
        // Add 8 px bottom padding below Compose plus 12 px top padding on the scroll view below for a 20 px gap.
        .child(
            view()
                .px(px(12.0))
                .pt(move || {
                    px(if chrome::has_window_buttons() {
                        0.0
                    } else {
                        12.0
                    })
                })
                .pb(px(8.0))
                .child(primary_button(
                    Icon::PencilSquare,
                    i18n::key("sidebar.compose"),
                    || i18n::tf("sidebar.compose_hint", &[("shortcut", &key_label("mod+n"))]),
                    move || has_accounts(w),
                    move || compose::new_message(w),
                )),
        )
        .child(
            scroll()
                .flex_1()
                .child(view().px(px(12.0)).py(px(12.0)).child(each(
                    move || groups.get(),
                    |group| group.key.clone(),
                    move |g, _| group(w, g),
                ))),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .px(px(6.0))
                .py(px(4.0))
                .child(icon_button(
                    || Icon::Cog6Tooth,
                    || {
                        i18n::tf(
                            "sidebar.settings_hint",
                            &[("shortcut", &key_label("mod+,"))],
                        )
                    },
                    || true,
                    Size::Bar,
                    move || settings::open(w),
                ))
                .child(drafts_button(w))
                // Mount the status note only when non-empty so an empty text element never shows a blank tooltip.
                .child(view().flex_1().child(when(
                    move || note.with(Option::is_some),
                    move || {
                        text(text_of_note)
                            .test_id("sidebar-note")
                            .number_of_lines(1)
                            .text_xs()
                            .text_color(move || theme().muted_foreground)
                            // Show the full note in a tooltip when truncated (for example, multiple failing addresses).
                            .tooltip(tooltip(text_of_note))
                    },
                )))
                // Show the actionable recovery button (re-sign-in or enter password) when available.
                .child(when(
                    move || remedy.get().is_some(),
                    move || {
                        let label = move || {
                            let label = remedy.get().map(|r| i18n::text(&r.label()));
                            label.unwrap_or_default()
                        };
                        text_button(label, true, move || match remedy.get_untracked() {
                            Some(Remedy::SignInAgain(account)) => login::sign_in_again(w, account),
                            Some(Remedy::Password(of)) => login::enter_password(w, of),
                            None => {}
                        })
                    },
                ))
                .child(update_button(w)),
        )
}

/// Renders a sidebar group (the unified folders or an account), adding 8 px vertical spacing around account headings and collapsing its folders smoothly.
fn group(w: Window, group: ReadSignal<Group>) -> AnyElement {
    let headed = group.with_untracked(|g| g.heading.is_some());
    let open = move || group.with(|g| g.heading.as_ref().is_none_or(|h| h.open));
    let places = view()
        .child(when(
            move || group.with(|g| !g.items.is_empty()),
            move || {
                menu(w, move || group.with(|g| g.items.to_vec())).pt(px(if headed {
                    8.0
                } else {
                    0.0
                }))
            },
        ))
        .child(when(
            move || group.with(|g| !g.labels.is_empty()),
            move || {
                view()
                    .child(title(i18n::key("sidebar.labels")))
                    .child(menu(w, move || group.with(|g| g.labels.to_vec())))
            },
        ));
    motion::fold(open)
        .child(
            when(move || headed, move || heading(w, group))
                .otherwise(|| title(i18n::key("sidebar.unified_folders"))),
        )
        .content(places)
        .into_element()
}

fn title(label: impl Label) -> View {
    view().h(px(32.0)).px(px(8.0)).justify_center().child(
        text(label.into_label())
            .text_xs()
            .text_color(move || theme().sidebar_foreground.opacity(0.7)),
    )
}

fn menu(w: Window, items: impl Fn() -> Vec<Item> + 'static) -> View {
    view().gap(px(8.0)).child(each(
        items,
        |item| item.key.clone(),
        move |item, _| menu_entry(w, item),
    ))
}

fn heading(w: Window, group: ReadSignal<Group>) -> View {
    let heading =
        move |f: fn(&Heading) -> bool| move || group.with(|g| g.heading.as_ref().is_some_and(f));
    let account = move || group.with(|g| g.heading.as_ref().map(|h| h.account));
    let note = move || {
        group.with(|g| {
            g.heading
                .as_ref()
                .and_then(|h| h.note.as_ref().map(i18n::text))
        })
    };
    let email = move || {
        group
            .with(|g| g.heading.as_ref().map(|h| h.email.clone()))
            .unwrap_or_default()
    };
    let open = heading(|h| h.open);
    let first = heading(|h| h.first);
    let toggle = move || {
        if let Some(account) = account() {
            let open = !open();
            w.local::<Folds>()
                .update(|f| f.set_account_open(account, open));
        }
    };
    view()
        .pt(move || px(if first() { 0.0 } else { 8.0 }))
        .child(when(first, || title(i18n::key("sidebar.accounts"))))
        .child(
            view()
                .h(px(32.0))
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .px(px(8.0))
                .rounded(px(6.0))
                .hover(|s| s.bg(menu_item_background(|| false, true)))
                // Clicking anywhere on the account header toggles folding; its chevron aligns with folder chevrons.
                .on_press(toggle)
                // The keyboard reaches the fold button alone, which says what it folds and whether
                // it is open.
                .focusable(false)
                .on_context_menu(move |_: &ContextMenuEvent| {
                    if let Some(account) = account() {
                        folder_menu(w, account, None);
                    }
                })
                .child(
                    text(email)
                        .number_of_lines(1)
                        .flex_1()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().sidebar_foreground),
                )
                .child(
                    fold_button(
                        open,
                        move || fold_label(open(), &email()),
                        Size::Row,
                        toggle,
                    )
                    .mr(px(-4.0)),
                ),
        )
        .child(when(
            move || note().is_some(),
            move || {
                text(move || note().unwrap_or_default())
                    .text_xs()
                    .px(px(8.0))
                    .text_color(move || theme().muted_foreground)
            },
        ))
}

/// Renders a sidebar item and its collapsible subfolder tree with 4 px vertical gaps and a left guide border.
fn menu_entry(w: Window, item: ReadSignal<Item>) -> AnyElement {
    let subfolders = when(
        move || item.with(|i| !i.children.is_empty()),
        move || {
            view()
                .ml(px(14.0))
                .border_l_1()
                .border_color(move || theme().sidebar_border)
                .pl(px(10.0))
                .py(px(2.0))
                .gap(px(4.0))
                .child(each(
                    move || item.with(|i| i.children.to_vec()),
                    |item| item.key.clone(),
                    move |item, _| menu_entry(w, item),
                ))
        },
    );
    motion::fold(move || item.with(|i| i.open == Some(true)))
        .child(place_row(w, item))
        .content(subfolders)
        .into_element()
}

fn place_row(w: Window, item: ReadSignal<Item>) -> View {
    let place = move || item.with(|i| i.place.clone());
    let selected = move || {
        let place = place();
        place.is_some() && w.local::<SelectedPlace>().with(|p| p.0 == place)
    };
    let open = move || item.with(|i| i.open == Some(true));
    let folder = move || item.with_untracked(|i| i.folder);
    // A folder that would take the messages dragged over it is lit as the selected one is.
    let lit = move || selected() || drag::over(w, item.with(|i| i.folder));
    let row = menu_item(
        move || item.with(|i| i.icon).into(),
        move || item.with(|i| i18n::text(&i.label)),
        lit,
    )
    // Single-click selects the place; double-click also toggles its subfolder disclosure. A row
    // that only holds others has nothing to select, so any click toggles it.
    .on_press(move |press: &PressEvent| {
        let place = place();
        let toggles = place.is_none() || press.clicks == 2;
        if place.is_some() {
            select(w, place);
        }
        if toggles {
            toggle_folder(w, item);
        }
    })
    .on_context_menu(move |_: &ContextMenuEvent| {
        let (account, folder, place) = item.with(|i| (i.account, i.folder, i.place.clone()));
        if let (Some(account), Some(folder)) = (account, folder) {
            folder_menu(w, account, Some(folder));
        } else if let Some(place @ Place::Unified(_)) = place {
            unified_menu(w, place);
        }
    })
    .child(when(
        move || item.with(|i| i.attention),
        || icon(|| Icon::ExclamationTriangle, 12.0).text_color(crate::shell::theme::warning),
    ))
    .child(
        text(move || match item.with(|i| i.count) {
            0 => String::new(),
            n => n.to_string(),
        })
        .text_xs()
        .text_color(move || theme().muted_foreground),
    )
    // Handle disclosure toggle independently from row selection (nsh dispatches press only to the innermost target).
    .child(when(
        move || item.with(|i| i.open.is_some()),
        move || {
            fold_button(
                open,
                move || fold_label(open(), &item.with(|i| i18n::text(&i.label))),
                Size::Row,
                move || toggle_folder(w, item),
            )
            .mr(px(-4.0))
        },
    ));
    // The row of a unified folder that only some accounts have tells which. It has them from
    // the start: a row is made for what some account lists.
    let row = if item.with_untracked(|i| i.listed_by.is_empty()) {
        row
    } else {
        row.tooltip(tooltip(move || item.with(|i| i.listed_by.join("\n"))))
    };
    drag::destination(row, w, folder)
}

/// Shows a badge beside Settings with the count of unreviewed AI-proposed rule drafts, opening Settings › Rules on click.
fn drafts_button(w: Window) -> impl IntoElement {
    let waiting = computed(move || {
        w.local::<crate::windows::rules::Rules>()
            .with(|r| catmail_frontend::mailbox::rules::waiting(&r.0))
    });
    when(move || waiting.get() > 0, move || drafts_pill(w, waiting))
}

fn drafts_pill(w: Window, waiting: Memo<usize>) -> impl IntoElement {
    let name = move || i18n::tf("sidebar.rules_to_review", &[("count", &waiting.get())]);
    view()
        .flex_row()
        .items_center()
        .flex_shrink_0()
        .gap(px(4.0))
        .h(px(22.0))
        .px(px(8.0))
        .rounded(px(11.0))
        .bg(move || theme().primary)
        .label(name)
        .tooltip(tooltip(name))
        .on_press(move || settings::open_rules(w))
        .child(icon(|| Icon::Sparkles, 12.0).text_color(move || theme().primary_foreground))
        .child(
            text(move || waiting.get().to_string())
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().primary_foreground),
        )
}
