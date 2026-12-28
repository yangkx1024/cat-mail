//! Sidebar context-menu commands for creating, renaming, and deleting folders, and for
//! emptying Junk and Trash.

use std::rc::Rc;

use catmail_core::{AccountId, FolderId};
use catmail_frontend::mailbox::{AccountEntry, FolderMenuEntry, Place};
use nsh_core::element::desktop::MenuItem;

use crate::accounts::{self, Accounts, with_account, with_accounts};
use crate::engine::client;
use crate::form::{NameRequest, ask_name, asking_name, confirmed};
use crate::mailbox::listing;
use crate::shell::Window;
use crate::shell::i18n;
use crate::toast::report;

/// Opens the context menu for `folder` (or the `account` heading when `None`) using [`AccountEntry::folder_menu_entries`]; does nothing if empty.
pub fn folder_menu(w: Window, account: AccountId, folder: Option<FolderId>) {
    let mut items = with_account(w, account, |entry| {
        let mut items = Vec::new();
        for menu_entry in entry.folder_menu_entries(folder) {
            // Omit a leading separator if Rename is the first menu item.
            if matches!(menu_entry, FolderMenuEntry::Rename(_)) && !items.is_empty() {
                items.push(MenuItem::separator());
            }
            items.push(
                MenuItem::new(i18n::text_now(&entry.folder_menu_label(menu_entry)))
                    .on_select(move || run(w, account, menu_entry)),
            );
        }
        items
    })
    .unwrap_or_default();
    if let Some(item) = folder.and_then(|folder| empty_item(w, Place::Folder(folder))) {
        if !items.is_empty() {
            items.push(MenuItem::separator());
        }
        items.push(item);
    }
    if !items.is_empty() {
        // Close it if a sync finds the folder (or the account) deleted meanwhile.
        let present = move || {
            accounts::with_entry(w, account, |entry| {
                entry.is_some_and(|e| folder.is_none_or(|f| e.folders.get(f).is_some()))
            })
        };
        w.open_menu_while(present, items);
    }
}

/// Opens the context menu of a unified folder: only Junk and Trash have one, to empty them
/// in every account.
pub fn unified_menu(w: Window, place: Place) {
    let Some(item) = empty_item(w, place.clone()) else {
        return;
    };
    // Close it if the unified folder goes (down to one account) meanwhile.
    let present = move || w.local::<Accounts>().with(|a| place.is_in(a.list()));
    w.open_menu_while(present, vec![item]);
}

/// Returns the menu item that empties `place`, if it is a Junk or Trash holding messages
/// ([`Place::emptying`]).
fn empty_item(w: Window, place: Place) -> Option<MenuItem> {
    let label = with_accounts(w, |accounts| place.emptying(accounts))?
        .confirm
        .action;
    Some(MenuItem::new(i18n::text_now(&label)).on_select(move || empty(w, &place)))
}

/// Asks, then deletes every message in `place`'s folders for good. What is asked is worked
/// out again here: the menu may have been open while mail arrived.
fn empty(w: Window, place: &Place) {
    let Some(emptying) = with_accounts(w, |accounts| place.emptying(accounts)) else {
        return;
    };
    let answer = confirmed(w, emptying.confirm);
    w.spawn(async move {
        if !answer.await {
            return;
        }
        if let Err(e) = client().empty_folders(emptying.folders).await {
            report(w, emptying.failure, e);
        }
    });
}

fn run(w: Window, account: AccountId, entry: FolderMenuEntry) {
    match entry {
        FolderMenuEntry::New(parent) => new_folder(w, account, parent),
        FolderMenuEntry::Rename(id) => rename_folder(w, id),
        FolderMenuEntry::Delete(id) => delete_folder(w, id),
    }
}

/// Finds the [`AccountEntry`] owning `folder` (including non-selectable parent folders) and applies `f`.
fn with_entry<R>(
    w: Window,
    folder: FolderId,
    f: impl FnOnce(&AccountEntry) -> Option<R>,
) -> Option<R> {
    w.local::<Accounts>().with_untracked(|a| {
        let entry =
            a.0.as_ref()?
                .iter()
                .find(|e| e.folders.get(folder).is_some())?;
        f(entry)
    })
}

fn new_folder(w: Window, account: AccountId, parent: Option<FolderId>) {
    let title = with_account(w, account, |entry| entry.new_folder_title(parent));
    if let Some(title) = title {
        ask_name(
            w,
            NameRequest {
                title,
                name: String::new(),
                placeholder_key: None,
                ok_key: "common.create",
                failure_key: "error.create_item",
                may_be_empty: false,
                masked: false,
                request: Rc::new(move |name| {
                    Box::pin(async move {
                        client()
                            .create_folder(account, parent, &name)
                            .await
                            .map(drop)
                    })
                }),
            },
        );
    }
}

fn rename_folder(w: Window, id: FolderId) {
    let name = with_entry(w, id, |entry| {
        Some(entry.changeable_folder(id)?.leaf_name().to_owned())
    });
    if let Some(name) = name {
        ask_name(
            w,
            NameRequest {
                title: i18n::key("folder.rename_title").arg("name", &name),
                name,
                placeholder_key: None,
                ok_key: "common.rename",
                failure_key: "error.rename_item",
                may_be_empty: false,
                masked: false,
                request: Rc::new(move |name| {
                    Box::pin(async move { client().rename_folder(id, &name).await.map(drop) })
                }),
            },
        );
    }
}

/// Renames the currently selected sidebar folder (triggered by `F2`) if renameable and no name dialog is open.
pub fn rename_selected(w: Window) {
    if asking_name(w) {
        return;
    }
    if let Some(Place::Folder(id)) = listing::selected_place(w) {
        rename_folder(w, id);
    }
}

/// Prompts for confirmation and deletes `id` (and any subfolders/messages, or removes the label on Gmail).
fn delete_folder(w: Window, id: FolderId) {
    let Some(deletion) = with_entry(w, id, |entry| entry.folder_deletion(id)) else {
        return;
    };
    let answer = confirmed(w, deletion.confirm);
    w.spawn(async move {
        if !answer.await {
            return;
        }
        if let Err(e) = client().delete_folder(id).await {
            report(w, deletion.failure, e);
        }
    });
}
