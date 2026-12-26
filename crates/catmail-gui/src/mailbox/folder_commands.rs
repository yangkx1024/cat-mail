//! Sidebar context-menu commands for creating, renaming, and deleting folders.

use std::rc::Rc;

use catmail_core::{AccountId, DeleteMode, FolderId, FolderRole, ListQuery};
use catmail_frontend::confirm::Confirm;
use catmail_frontend::mailbox::{AccountEntry, FolderMenuEntry, Place};
use nsh_core::element::desktop::MenuItem;

use crate::accounts::{self, Accounts, with_account, with_accounts};
use crate::engine::client;
use crate::form::{NameRequest, ask_name, asking_name, confirmed};
use crate::mailbox::listing;
use crate::shell::Window;
use crate::shell::i18n;
use crate::toast::report;

/// Confirmation, menu, and error message keys for erasing every message of a role folder.
#[derive(Clone, Copy)]
struct EraseFolder {
    role: FolderRole,
    menu: &'static str,
    title: &'static str,
    description: &'static str,
    error: &'static str,
}

const ERASE_TRASH: EraseFolder = EraseFolder {
    role: FolderRole::Trash,
    menu: "folder.menu.empty_trash",
    title: "folder.empty_trash_title",
    description: "folder.empty_trash_desc",
    error: "error.empty_trash",
};

const ERASE_JUNK: EraseFolder = EraseFolder {
    role: FolderRole::Junk,
    menu: "folder.menu.erase_junk",
    title: "folder.erase_junk_title",
    description: "folder.erase_junk_desc",
    error: "error.erase_junk",
};

/// Opens the context menu for `folder` (or the `account` heading when `None`) using [`AccountEntry::folder_menu_entries`]; does nothing if empty.
pub fn folder_menu(w: Window, account: AccountId, folder: Option<FolderId>) {
    let items = with_account(w, account, |entry| {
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
        if let Some(folder) = folder {
            let erase = match entry.folders.get(folder).and_then(|f| f.role) {
                Some(FolderRole::Trash) => Some(ERASE_TRASH),
                Some(FolderRole::Junk) => Some(ERASE_JUNK),
                _ => None,
            };
            if let Some(erase) = erase {
                if !items.is_empty() {
                    items.push(MenuItem::separator());
                }
                items.push(MenuItem::new(i18n::t(erase.menu)).on_select(move || {
                    let place = Place::Folder(folder);
                    erase_messages(w, &place, erase);
                }));
            }
        }
        items
    });
    if let Some(items) = items.filter(|items| !items.is_empty()) {
        // Close it if a sync finds the folder (or the account) deleted meanwhile.
        let present = move || {
            accounts::with_entry(w, account, |entry| {
                entry.is_some_and(|e| folder.is_none_or(|f| e.folders.get(f).is_some()))
            })
        };
        w.open_menu_while(present, items);
    }
}

/// Opens the context menu for a unified folder (under All Inboxes).
pub fn unified_menu(w: Window, place: Place) {
    let mut items = Vec::new();
    for erase in [ERASE_TRASH, ERASE_JUNK] {
        if is_role_place(w, &place, erase.role) {
            let target = place.clone();
            if !items.is_empty() {
                items.push(MenuItem::separator());
            }
            items.push(
                MenuItem::new(i18n::t(erase.menu))
                    .on_select(move || erase_messages(w, &target, erase)),
            );
        }
    }
    if items.is_empty() {
        return;
    }
    let present = move || {
        w.local::<Accounts>().with_untracked(|a| {
            let Some(accounts) = a.0.as_deref() else {
                return true;
            };
            place.is_in(accounts)
        })
    };
    w.open_menu_while(present, items);
}

/// Returns whether `place` names at least one folder with the special `role` (unified or
/// account folder).
fn is_role_place(w: Window, place: &Place, role: FolderRole) -> bool {
    w.local::<Accounts>().with(|accounts| {
        place
            .folders(accounts.list())
            .iter()
            .any(|folder| folder.role == Some(role))
    })
}

/// Permanently deletes every message in `place`'s folder(s) for `erase` after confirmation.
fn erase_messages(w: Window, place: &Place, erase: EraseFolder) {
    let folders = with_accounts(w, |accounts| {
        place
            .folders(accounts)
            .iter()
            .filter(|folder| folder.role == Some(erase.role))
            .map(|folder| folder.id)
            .collect::<Vec<_>>()
    });
    if folders.is_empty() {
        return;
    }
    let answer = confirmed(
        w,
        Confirm {
            title: i18n::key(erase.title),
            description: i18n::key(erase.description),
            action: i18n::key(erase.menu),
        },
    );
    w.spawn(async move {
        if !answer.await {
            return;
        }
        let client = client();
        let query = ListQuery::new(u32::MAX);
        let mut ids = Vec::new();
        for folder in folders {
            match client.list_messages(folder, query.clone()).await {
                Ok(messages) => ids.extend(messages.into_iter().map(|m| m.id)),
                Err(e) => {
                    report(w, i18n::key(erase.error), e);
                    return;
                }
            }
        }
        if ids.is_empty() {
            return;
        }
        if let Err(e) = client.delete_messages(ids, DeleteMode::Permanent).await {
            report(w, i18n::key(erase.error), e);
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
