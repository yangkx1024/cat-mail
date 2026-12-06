//! The mailbox's left pane: All Inboxes, each account's places under its address (folders
//! with a role first, the drafts and outbox after the inbox, then the other folders,
//! Gmail's labels in a section of their own), and at the bottom what is wrong with the
//! connection. Its model (the groups, the folds, what a read of the accounts changes) is
//! `catmail_frontend::mailbox::sidebar`'s; the commands in a folder's menu are
//! `folder_commands.rs`'.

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
    Size, fold_button, icon_button, menu_item, menu_item_background, primary_button, text_button,
    tooltip,
};
use crate::engine::client;
use crate::icons::{Icon, icon};
use crate::mailbox::compose;
use crate::mailbox::folder_commands::{folder_menu, rename_selected};
use crate::mailbox::listing::{self, SelectedPlace};
use crate::mailbox::update::update_button;
use crate::motion;
use crate::shell::Window;
use crate::shell::i18n::{self, Label};
use crate::toast::report;
use crate::windows::login;
use crate::{form, shell::chrome, windows::settings};

/// The reads of the sidebar. Not reactive: nothing shows it.
#[derive(Clone, Default)]
struct Reads(Rc<RefCell<SidebarModel>>);

fn reads(w: Window) -> Rc<RefCell<SidebarModel>> {
    w.local::<Reads>().with_untracked(|r| r.0.clone())
}

/// Events were missed, a `DraftsChanged` among them maybe. Call it before reading the
/// sidebar again (`SidebarModel::missed_events`).
pub fn missed_events(w: Window) {
    reads(w).borrow_mut().missed_events();
}

/// Reads the accounts, their folders, drafts and outbox again (one read at a time; one
/// asked for meanwhile follows it).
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
                let place = w.local::<SelectedPlace>().with_untracked(|p| p.0);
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

/// Goes to `to` if it is there, once the folders are read: where the main window was
/// when it closed, or what a notification was about, which opens its message once the
/// list has it.
pub fn go_to(w: Window, to: Destination) {
    let Some((place, message)) = with_accounts(w, |a| reads(w).borrow_mut().go_to(to, a)) else {
        return;
    };
    select(w, Some(place));
    if let Some(message) = message {
        listing::reveal(w, message);
    }
}

/// A new message, from the account shown, once the folders are read.
pub fn compose(w: Window) {
    if reads(w).borrow_mut().compose() {
        compose::new_message(w);
    }
}

/// Every pause in typing saves a draft: only the account's draft count can have changed,
/// so only that is read again.
pub fn count_drafts(w: Window, account: AccountId) {
    let change = reads(w).borrow_mut().drafts_changed(account);
    w.spawn(async move {
        let counted = client().count_drafts(account).await;
        if !reads(w).borrow().is_latest_count(account, change) {
            return; // A later count is on its way.
        }
        match counted {
            Ok(drafts) => update_account(w, account, |entry| entry.drafts = drafts),
            // No later count would put it right: the sidebar's read counts the drafts
            // too, and says so if it fails as well.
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

/// Selects `place`, unfolding its account, and syncs the folders it shows that weren't
/// synced lately: background sync keeps only INBOX current.
pub fn select(w: Window, place: Option<Place>) {
    let selected = w.local::<SelectedPlace>();
    if selected.with_untracked(|p| p.0) == place && place.is_some() {
        // Back from a search to the place it was made in: nothing follows the selection,
        // which didn't change.
        if matches!(listing::source(w), Some(Source::Search(_))) {
            listing::clear_search(w);
            listing::show(w, place.map(Place::source));
        }
        return;
    }
    let account = w
        .local::<Accounts>()
        .with_untracked(|a| Some(place?.account_in(a.0.as_deref()?)?.account.id));
    if let Some(account) = account {
        w.local::<Folds>()
            .update(|f| f.set_account_open(account, true));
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

/// The folders whose messages the selected place lists: one, or for All Inboxes each
/// account's INBOX; none for the drafts and the outbox. Untracked.
pub fn shown_folders(w: Window) -> Vec<FolderId> {
    let place = w.local::<SelectedPlace>().with_untracked(|p| p.0);
    let Some(place) = place else {
        return Vec::new();
    };
    with_accounts(w, |accounts| {
        place.folders(accounts).iter().map(|f| f.id).collect()
    })
}

fn toggle_folder(w: Window, key: &str) {
    w.local::<Folds>().update(|f| f.toggle_folder(key));
}

pub fn sidebar(w: Window) -> impl IntoElement {
    // `CATMAIL_GUI_UNFOLD` set opens every account, for looking at the places without a
    // mouse (screenshots).
    if std::env::var_os("CATMAIL_GUI_UNFOLD").is_some() {
        w.local::<Folds>().update(|f| f.unfold_all = true);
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
    // As wide as the pane it is in, which the user drags.
    view()
        .flex_1()
        .bg(move || theme().sidebar)
        // Under the window's buttons, "Compose" just below their row.
        .child(when(chrome::has_window_buttons, chrome::move_row))
        // 20 down to the first place, with the 12 above it.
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
                // Only while there is a note: an empty one would still show its tooltip,
                // empty, under the pointer.
                .child(view().flex_1().child(when(
                    move || note.with(Option::is_some),
                    move || {
                        text(text_of_note)
                            .test_id("sidebar-note")
                            .number_of_lines(1)
                            .text_xs()
                            .text_color(move || theme().muted_foreground)
                            // All of it, when the line is cut short: every address that
                            // can't send, say.
                            .tooltip(tooltip(text_of_note))
                    },
                )))
                // What the note asks for, when the user can do it from here.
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

/// A group: an account's address 8 below the places above (the first has
/// the section's title over it instead), its places 8 below it. Folding the account
/// closes them up under the address; what follows moves up with them.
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
                // The whole row folds the account, which has nothing else to do on a
                // press; its chevron is a folder's, in the same lane.
                .on_press(toggle)
                .on_context_menu(move |_: &ContextMenuEvent| {
                    if let Some(account) = account() {
                        folder_menu(w, account, None);
                    }
                })
                .child(
                    text(move || {
                        group
                            .with(|g| g.heading.as_ref().map(|h| h.email.clone()))
                            .unwrap_or_default()
                    })
                    .number_of_lines(1)
                    .flex_1()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(move || theme().sidebar_foreground),
                )
                .child(
                    fold_button(
                        open,
                        move || {
                            let email = group
                                .with(|g| g.heading.as_ref().map(|h| h.email.clone()))
                                .unwrap_or_default();
                            fold_label(open(), &email)
                        },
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

/// An item and, while it is open, its subfolders: 4 apart in a list with a line down
/// its left, which close up under it as it folds.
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
    let place = move || item.with(|i| i.place);
    let selected = move || {
        let place = place();
        place.is_some() && w.local::<SelectedPlace>().with(|p| p.0) == place
    };
    let open = move || item.with(|i| i.open == Some(true));
    menu_item(
        move || item.with(|i| i.icon).into(),
        move || item.with(|i| i18n::text(&i.label)),
        selected,
    )
    // A press selects the folder; a double press folds it too, as its chevron does.
    .on_press(move |press: &PressEvent| {
        if let Some(place) = place() {
            select(w, Some(place));
        }
        if press.clicks == 2 && item.with_untracked(|i| i.open.is_some()) {
            toggle_folder(w, &item.with_untracked(|i| i.key.clone()));
        }
    })
    .on_context_menu(move |_: &ContextMenuEvent| {
        let (account, folder) = item.with(|i| (i.account, i.folder));
        // Drafts, the outbox and All Inboxes aren't folders to make in or change.
        if let (Some(account), Some(folder)) = (account, folder) {
            folder_menu(w, account, Some(folder));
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
    // Its own press: the row's selects the folder, this only folds it (nsh gives a press
    // to the innermost view alone).
    .child(when(
        move || item.with(|i| i.open.is_some()),
        move || {
            fold_button(
                open,
                move || fold_label(open(), &item.with(|i| i18n::text(&i.label))),
                Size::Row,
                move || toggle_folder(w, &item.with_untracked(|i| i.key.clone())),
            )
            .mr(px(-4.0))
        },
    ))
}

/// What a fold button does to `name`'s level: collapse it if `open`, else expand it.
fn fold_label(open: bool, name: &str) -> String {
    let key = if open {
        "sidebar.collapse"
    } else {
        "sidebar.expand"
    };
    i18n::tf(key, &[("name", &name)])
}

/// Beside the settings' button while drafts of rules AI agents proposed wait for a
/// review: how many, opening Settings where they are.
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
