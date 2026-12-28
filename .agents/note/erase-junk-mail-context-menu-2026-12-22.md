# Erase Junk mail and Empty Trash in the sidebar menu

- Date: 2026-12-22
- Type: feature

## Background

Junk and Trash could only be cleared by checking their messages and deleting them, a page at a
time. Their context menus now have "Erase Junk mail" and "Empty Trash", which delete every
message in the folder for good and keep the folder.

## Decisions

- **Both folders, and the unified ones too.** An account's Junk and Trash have the item, and so
  do the unified Junk and Trash, where it empties every account's. The item is there only while
  the folder holds messages.
- **The question says how much goes.** "Its 12 messages are removed from the server and can't be
  brought back.", and "in all your accounts" when more than one account's folder is emptied. A
  plain "Messages in Trash will be permanently deleted" was rejected: the deletion can't be
  undone, and on a unified folder it reaches further than the row suggests.
- **One engine operation, not list-then-delete in the GUI.** `MailClient::empty_folders` reads
  the folder's messages inside the write transaction that deletes them, so mail that arrives
  while the question is open goes too, and nothing loads every `MessageSummary` just for its
  id. Messages the server holds that were never synced stay until the next sync shows them.
- **Only Junk and Trash.** The store refuses any other folder, so a wrong folder id can't wipe
  an Inbox.

## Implementation

- `catmail-store/src/ops/local.rs`: `empty_folders`, on top of `delete_messages` with
  `DeleteMode::Permanent`; `catmail-core`: `MailClient::empty_folders`.
- `catmail-frontend/src/mailbox/mod.rs`: `Place::emptying` gives the folders, the question and
  the failure text (`Emptying`).
- `catmail-gui/src/mailbox/folder_commands.rs`: the menu item for account folders and
  `unified_menu` for unified ones; `sidebar.rs` opens it.
- Strings in all four locales; `docs/architecture/folders.md`, `gui.md`, `op-queue.md`.
- Tests: the store's `emptying_deletes_all_of_trash_and_refuses_other_folders`, the engine's
  `emptying_trash_deletes_all_of_it_on_the_server_and_keeps_the_folder` against the fake
  server, the frontend's `junk_and_trash_can_be_emptied_and_say_how_much_goes`, and headless
  tests for both folders, from an account and from the unified row.
