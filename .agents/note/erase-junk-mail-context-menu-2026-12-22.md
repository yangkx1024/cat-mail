# Erase Junk mail context menu

- Date: 2026-12-22
- Type: feature

## Background

The Junk folder had no way to clear all junk mail at once. Users asked for an "Erase Junk mail" item in its context menu.

## Decisions

- **Confirm then delete permanently**: Junk role folders (an account's Junk folder and unified Junk) get an "Erase Junk mail" menu item. After confirmation, every message in the folder is permanently deleted through `delete_messages(..., DeleteMode::Permanent)` and queued for server replay; the folder itself is kept.
- **Shared flow**: the confirmation/search/delete flow is a small `EraseFolder` descriptor (role, menu, title, description, error keys), instantiated for both Junk ("Erase Junk mail") and Trash ("Empty Trash"). `is_role_place(w, &Place, role)` detects account folders and unified folders by role. Unified Junk or Trash rows call the context-menu builder when they have a role-specific action.
- Add strings in all four GUI locale catalogs: `folder.menu.erase_junk`, `folder.erase_junk_title`, `folder.erase_junk_desc`, and `error.erase_junk`.

## Implementation

- `crates/catmail-gui/src/mailbox/folder_commands.rs`: added `EraseFolder`/`ERASE_JUNK`, `is_role_place`, `unified_menu`, and `erase_messages`; appends the Junk item to `folder_menu`.
- `crates/catmail-gui/src/mailbox/sidebar.rs`: unified folder rows open `unified_menu` on context click; sidebar scroll area gets the `sidebar-scroll` test id.
- `crates/catmail-gui/src/tests/folders.rs`: headless tests cover account Junk and unified Junk menus, confirmation, and permanent server deletion.
- `docs/architecture/folders.md` and `docs/architecture/gui.md` updated.
