# Account groups and sidebar organization

- Date: 2026-12-22
- Type: feature

## Background

Users want Apple Mail-style account groups: named sections at the top of the sidebar that combine selected accounts into scoped unified folders, reorderable with All Inboxes by dragging, with create/rename/delete and account membership menus. The sidebar also needed the Accounts section fold and consistent folder counts/actions for all folders.

## Decisions

- Groups are local preferences stored in `settings.json` (`catmail_frontend::settings::sidebar::SidebarSettings`: ordered `AccountGroup`s, `all_inboxes_before`, `accounts_open`, `collapsed_groups`), not engine database state. `root_order` lists reorderable roots and `dropped` computes the order after a drag; an account can join several groups; deleting a group leaves accounts untouched.
- Add `Place::GroupInboxes(GroupId)`, `Place::GroupUnified { group, folder }`, `Place::UnifiedDrafts(Option<GroupId>)`, and `Place::UnifiedOutbox(Option<GroupId>)` on top of `Source::Place(Place)`, with `Place::folders`/`is_in`/`label` resolved against `SidebarSettings`. Keys under a group use a `group-<id>-` prefix so collapses stay independent from All Inboxes.
- `MailClient::list_unified` accepts an optional account filter (matching `list_inboxes`), so group unified folders page only over member accounts. The list model carries a `SidebarSettings` snapshot in `Fetch` (`show_with`/`refresh_with`/`more_with`) because group scopes must stay stable across async reads; global `show`/`refresh`/`more` pass defaults for existing callers.
- `SidebarSettings` changes recompute the selected source and fall back via `Place::is_in` when a group disappears; group membership changes refresh the sidebar/list as needed, while `retain_accounts` prunes removed accounts on overview reload.
- `Mark All as Read` resolves server folders from a place, lists unread messages locally with `u32::MAX`, and batches `set_flags(..., \Seen, ...)` through the operation queue; no body changes and no action for drafts/outbox/headings. `Empty Trash` confirms, then permanently deletes messages in Trash-role folders without deleting the folder.
- Accounts sit fixed below reorderable roots; the Accounts heading has a fold arrow persisted via `accounts_open`. All mail folder rows always show their unread counts (`Item::always_count`), while Drafts/Outbox counts remain selection/hover-only.

## Implementation

- `crates/catmail-frontend/src/settings/sidebar.rs`: `GroupId`, `AccountGroup`, `RootSection`, `SidebarSettings`, reorder/drop/collapse helpers, and unit tests; `settings/mod.rs` adds the `sidebar` field and serialization tests.
- `crates/catmail-core/src/client/mod.rs` and `tests/{common,folders}.rs`: `list_unified` account filter and scoped paging test.
- `crates/catmail-frontend/src/mailbox/{mod,sidebar,refresh,list/mod,list/model}.rs`: group places/keys/labels/folders, group-aware fetch and refresh rules, sidebar model tests, and `ListModel` sidebar snapshots.
- `crates/catmail-gui/src/mailbox/{sidebar,group_commands,folder_commands,mod,listing,list/mod}.rs`: group roots and drag reorder, group/account/folder context menus, Accounts heading fold, Mark All as Read/Empty Trash actions, sidebar-scoped title/selection refresh; `group_commands.rs` handles group dialogs and memberships.
- Locale catalogs add group menu strings, Mark All as Read and Empty Trash strings in all four languages; `tests/groups.rs` and `tests/folders.rs` cover creating/renaming/deleting/persisting groups, scoped unified folders, counts, drag reorder, Accounts fold, Mark All as Read, and Empty Trash.
- Docs updated in `docs/architecture/gui.md` and `docs/architecture/folders.md`.
