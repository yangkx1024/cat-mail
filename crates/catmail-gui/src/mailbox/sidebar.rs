//! Left sidebar pane displaying accounts, folders, labels, connection status, and update controls.
//!
//! - Group ordering, folding state, and refresh diffs live in `catmail_frontend::mailbox::sidebar`.
//! - Folder, account, and account-group context-menu actions (create, rename, delete, mark
//!   all read, empty trash, membership) live in `folder_commands.rs`.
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
use catmail_frontend::settings::sidebar::RootSection;
use nsh_base::theme;
use nsh_core::prelude::*;
use nsh_core::{ContextMenuEvent, DragEvent, DragValue};

use crate::accounts::{Accounts, has_accounts, with_accounts};
use crate::buttons::{
    Size, fold_button, fold_label, icon_button, menu_item, menu_item_background, primary_button,
    text_button, tooltip,
};
use crate::engine::client;
use crate::icons::{Icon, icon};
use crate::mailbox::compose;
use crate::mailbox::drag;
use crate::mailbox::folder_commands::group_menu;
use crate::mailbox::folder_commands::{folder_menu, rename_selected, unified_menu};
use crate::mailbox::listing::{self, SelectedPlace};
use crate::mailbox::update::update_button;
use crate::motion;
use crate::shell::i18n::{self, Label};
use crate::shell::{self, Window};
use crate::toast::report;
use crate::windows::login;
use crate::{form, shell::chrome, windows::settings};

/// Non-reactive wrapper around [`SidebarModel`] tracking sidebar reload generation state.
#[derive(Clone, Default)]
struct Reads(Rc<RefCell<SidebarModel>>);

/// Value carried while dragging a root section (a custom account group) to reorder it.
#[derive(Clone, Copy)]
struct RootDrag(RootSection);

/// Root section currently under a reorder drag and whether the drop line is below it.
#[derive(Clone, Copy, Default, PartialEq)]
struct RootGap(Option<(RootSection, bool)>);

/// Sidebar item key under the pointer, so non-unread counts show for the hovered row only.
#[derive(Clone, Default)]
struct HoveredItem(Option<String>);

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
                    let sidebar = shell::settings().sidebar;
                    reads
                        .borrow_mut()
                        .loaded(read, overviews, status, shown, place, &sidebar)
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
    // Drop accounts that no longer exist from user groups.
    let known: Vec<AccountId> = loaded
        .accounts
        .iter()
        .map(|entry| entry.account.id)
        .collect();
    let mut sidebar = shell::settings().sidebar;
    if sidebar.retain_accounts(&known) {
        shell::update_settings(|settings| settings.sidebar = sidebar);
    }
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
    let sidebar = shell::settings().sidebar;
    let Some((place, message)) = with_accounts(w, |a| reads(w).borrow_mut().go_to(to, a, &sidebar))
    else {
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

/// Selects `place`, expands what it is in, and syncs what it lists if that is stale.
pub fn select(w: Window, place: Option<Place>) {
    let selected = w.local::<SelectedPlace>();
    if place.is_some() && selected.with_untracked(|p| p.0.clone()) == place {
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
    let sidebar = shell::settings().sidebar;
    with_accounts(w, |accounts| {
        place
            .folders(accounts, &sidebar)
            .iter()
            .map(|f| f.id)
            .collect()
    })
}

/// Expands or collapses `item`, storing root sections in settings and folders in [`Folds`].
fn toggle_item(w: Window, key: &str, place: Option<&Place>, open: bool) {
    match place {
        Some(Place::Inboxes) => shell::update_settings(|settings| {
            settings.sidebar.all_inboxes_open = !open;
        }),
        Some(Place::GroupInboxes(group)) => shell::update_settings(|settings| {
            settings.sidebar.set_group_open(*group, !open);
        }),
        _ => w.local::<Folds>().update(|f| f.set_folder_open(key, !open)),
    }
}

pub fn sidebar(w: Window) -> impl IntoElement {
    // Expand every account automatically when `CATMAIL_GUI_UNFOLD` is set (for automated screenshots).
    if std::env::var_os("CATMAIL_GUI_UNFOLD").is_some() {
        w.local::<Folds>().update(Folds::unfold_all);
    }
    let groups = computed(move || {
        w.local::<settings::Prefs>().with(|prefs| {
            w.local::<Folds>().with(|folds| {
                w.local::<Accounts>()
                    .with(|a| sidebar_groups(a.list(), folds, &prefs.0.sidebar))
            })
        })
    });
    let roots = computed(move || {
        groups
            .get()
            .into_iter()
            .filter(|group| group.heading.is_none())
            .collect::<Vec<_>>()
    });
    let accounts = computed(move || {
        groups
            .get()
            .into_iter()
            .filter(|group| group.heading.is_some())
            .collect::<Vec<_>>()
    });
    let accounts_open = computed(move || {
        w.local::<settings::Prefs>()
            .with(|prefs| prefs.0.sidebar.accounts_open)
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
                .test_id("sidebar-scroll")
                .on_context_menu(move |_: &ContextMenuEvent| group_menu(w, None))
                .child(
                    view()
                        .px(px(12.0))
                        .py(px(12.0))
                        .child(each(
                            move || roots.get(),
                            |group| group.key.clone(),
                            move |g, _| root_group(w, g),
                        ))
                        .child(when(
                            move || !accounts.get().is_empty(),
                            move || {
                                motion::fold(move || accounts_open.get())
                                    .child(accounts_header(w))
                                    .content(view().pl(px(12.0)).child(each(
                                        move || accounts.get(),
                                        |group| group.key.clone(),
                                        move |g, _| sidebar_group(w, g),
                                    )))
                            },
                        )),
                ),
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

/// Renders a root section (All Inboxes or a custom account group).
fn root_group(w: Window, group: ReadSignal<Group>) -> AnyElement {
    view().child(sidebar_group(w, group)).into_element()
}

/// Renders a sidebar group (the unified folders, a custom account group, or an account),
/// collapsing its content smoothly.
fn sidebar_group(w: Window, group: ReadSignal<Group>) -> AnyElement {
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
        .child(when(move || headed, move || heading(w, group)))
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

/// Header of the Accounts section with a fold button that hides or shows every account.
fn accounts_header(w: Window) -> View {
    let open = move || {
        w.local::<settings::Prefs>()
            .with(|prefs| prefs.0.sidebar.accounts_open)
    };
    let toggle = move || {
        shell::update_settings(|settings| {
            settings.sidebar.accounts_open = !settings.sidebar.accounts_open;
        });
    };
    view()
        .mt(px(8.0))
        .h(px(32.0))
        .px(px(8.0))
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .rounded(px(6.0))
        .hover(|s| s.bg(menu_item_background(|| false, true)))
        .on_press(toggle)
        .focusable(false)
        .child(
            text(|| i18n::t("sidebar.accounts"))
                .flex_1()
                .text_xs()
                .text_color(move || theme().sidebar_foreground.opacity(0.7)),
        )
        .child(
            fold_button(
                open,
                move || fold_label(open(), &i18n::t("sidebar.accounts")),
                Size::Row,
                toggle,
            )
            .mr(px(-4.0)),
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
    let root = item.with_untracked(|i| root_section(i.place.as_ref()));
    let row = place_row(w, item);
    let row = match root {
        Some(root) => orderable_root(row, w, root, item),
        None => row,
    };
    motion::fold(move || item.with(|i| i.open == Some(true)))
        .child(row)
        .content(subfolders)
        .into_element()
}

fn root_section(place: Option<&Place>) -> Option<RootSection> {
    match place? {
        Place::Inboxes => Some(RootSection::AllInboxes),
        Place::GroupInboxes(group) => Some(RootSection::Group(*group)),
        _ => None,
    }
}

/// Makes a root row (a custom account group) draggable and a drop target that reorders the
/// reorderable sidebar roots.
fn orderable_root(row: View, w: Window, root: RootSection, item: ReadSignal<Item>) -> View {
    let gap = w.local::<RootGap>();
    let leave = move || {
        if gap.with_untracked(|g| g.0.is_some_and(|(at, _)| at == root)) {
            gap.set(RootGap(None));
        }
    };
    let line = move |after: bool| {
        when(
            move || gap.with(|g| g.0 == Some((root, after))),
            move || insertion_line(after),
        )
    };
    row.relative()
        .drag_value(move || DragValue::new(RootDrag(root)))
        .drag_preview(root_preview(item))
        .can_drop(move |value: &DragValue| {
            let Some(dragged) = value.downcast_ref::<RootDrag>() else {
                return false;
            };
            let sidebar = shell::settings().sidebar;
            [false, true]
                .into_iter()
                .any(|after| sidebar.dropped(dragged.0, root, after).is_some())
        })
        .on_drag_over(move |over: &DragEvent| {
            let Some(dragged) = over.value.downcast_ref::<RootDrag>() else {
                gap.set(RootGap(None));
                return;
            };
            let after = lower_half(over);
            let sidebar = shell::settings().sidebar;
            let to = sidebar.dropped(dragged.0, root, after).is_some();
            gap.set(RootGap(to.then_some((root, after))));
        })
        .on_drag_leave(move |_: &DragEvent| leave())
        .on_drop(move |drop: &DragEvent| {
            leave();
            drop_root(w, &drop.value, root, lower_half(drop));
        })
        .child(line(false))
        .child(line(true))
}

/// Applies a dropped root drag onto `onto` at the pointer's half.
fn drop_root(_w: Window, value: &DragValue, onto: RootSection, after: bool) {
    let Some(dragged) = value.downcast_ref::<RootDrag>() else {
        return;
    };
    let dragged = dragged.0;
    shell::update_settings(|settings| {
        if let Some(next) = settings.sidebar.dropped(dragged, onto, after) {
            settings.sidebar = next;
        }
    });
}

/// Whether the pointer is in the lower half of the row it is over.
fn lower_half(event: &DragEvent) -> bool {
    event.position.y.0 >= event.size.height.0 / 2.0
}

/// Line across a root row's edge showing where the dragged section would land.
fn insertion_line(after: bool) -> View {
    let line = view()
        .test_id("group-gap")
        .absolute()
        .left(px(0.0))
        .right(px(0.0))
        .h(px(2.0))
        .rounded(px(1.0))
        .bg(move || theme().primary);
    match after {
        true => line.bottom(px(-1.0)),
        false => line.top(px(-1.0)),
    }
}

/// What follows the pointer while dragging a root section.
fn root_preview(item: ReadSignal<Item>) -> impl IntoElement {
    view().pl(px(12.0)).pt(px(12.0)).child(
        view()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .h(px(28.0))
            .max_w(px(280.0))
            .px(px(10.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(move || theme().border)
            .bg(move || theme().popover)
            .shadow_lg()
            .child(
                icon(move || item.with(|i| i.icon).into(), 14.0)
                    .text_color(move || theme().muted_foreground),
            )
            .child(
                text(move || item.with(|i| i18n::text(&i.label)))
                    .number_of_lines(1)
                    .text_sm()
                    .text_color(move || theme().popover_foreground),
            ),
    )
}

fn place_row(w: Window, item: ReadSignal<Item>) -> View {
    let place = move || item.with(|i| i.place.clone());
    let selected = move || {
        let place = place();
        place.is_some() && w.local::<SelectedPlace>().with(|p| p.0.clone()) == place
    };
    let hovered = move || {
        let key = item.with(|i| i.key.clone());
        w.local::<HoveredItem>()
            .with(|h| h.0.as_deref() == Some(key.as_str()))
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
    .on_mouse_enter(move |_: &MouseEvent| {
        let key = item.with_untracked(|i| i.key.clone());
        w.local::<HoveredItem>().set(HoveredItem(Some(key)));
    })
    .on_mouse_leave(move |_: &MouseEvent| {
        let key = item.with_untracked(|i| i.key.clone());
        let hovered = w.local::<HoveredItem>();
        if hovered.with_untracked(|h| h.0.as_deref() == Some(key.as_str())) {
            hovered.set(HoveredItem(None));
        }
    })
    // Single-click selects the place; a row that only holds others toggles on any click, and
    // double-click also toggles a place's disclosure.
    .on_press(move |press: &PressEvent| {
        let place = place();
        let toggles = place.is_none() || press.clicks == 2;
        if let Some(place) = place {
            select(w, Some(place));
        }
        if toggles && item.with_untracked(|i| i.open.is_some()) {
            let (key, place, open) =
                item.with_untracked(|i| (i.key.clone(), i.place.clone(), i.open == Some(true)));
            toggle_item(w, &key, place.as_ref(), open);
        }
    })
    .on_context_menu(move |_: &ContextMenuEvent| {
        let (account, folder, place) = item.with(|i| (i.account, i.folder, i.place.clone()));
        match place {
            Some(Place::Inboxes) => group_menu(w, None),
            Some(Place::GroupInboxes(group)) => group_menu(w, Some(group)),
            Some(Place::Folder(_)) => {
                if let (Some(account), Some(folder)) = (account, folder) {
                    folder_menu(w, account, Some(folder));
                }
            }
            Some(place @ (Place::Unified(_) | Place::GroupUnified { .. })) => {
                unified_menu(w, place);
            }
            _ => {}
        }
    })
    .child(when(
        move || item.with(|i| i.attention),
        || icon(|| Icon::ExclamationTriangle, 12.0).text_color(crate::shell::theme::warning),
    ))
    .child(when(
        move || item.with(|i| i.count > 0 && (i.always_count || selected() || hovered())),
        move || {
            text(move || item.with(|i| i.count).to_string())
                .test_id("item-count")
                .text_xs()
                .text_color(move || theme().muted_foreground)
        },
    ))
    // Handle disclosure toggle independently from row selection (nsh dispatches press only to the innermost target).
    .child(when(
        move || item.with(|i| i.open.is_some()),
        move || {
            fold_button(
                open,
                move || fold_label(open(), &item.with(|i| i18n::text(&i.label))),
                Size::Row,
                move || {
                    let (key, place, open) = item
                        .with_untracked(|i| (i.key.clone(), i.place.clone(), i.open == Some(true)));
                    toggle_item(w, &key, place.as_ref(), open);
                },
            )
            .mr(px(-4.0))
        },
    ));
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
