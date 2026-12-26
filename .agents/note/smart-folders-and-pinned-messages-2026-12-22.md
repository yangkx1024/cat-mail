# Smart folders and pinned messages

- Date: 2026-12-22
- Type: feature

## Background

Users need saved local searches with filters shown as sidebar folders, and a way to keep important messages in a local Pin folder without changing them on the server.

## Decisions

- Smart folders are frontend preferences stored in `settings.json` (`sidebar.smart_folders`), so backups of the config directory include them. Each entry carries a name, query text, flag filter, attachment-only flag, and optional recent-days limit. Selecting `Place::Smart(id)` resolves to `Source::Smart(SmartFolder)`; the saved search is executed through `SearchQuery` with new `has_attachments` and `since` fields, and an empty text query is allowed when a filter is active.
- Pinned state is local-only in a `pinned_messages` table keyed by message with a composite `(message_id, account_id)` foreign key to `messages` and `ON DELETE CASCADE`; it is not synced and is excluded from settings backups alongside the cached message tables. `MessageSummary` exposes `pinned` with a serde default, and Pin is a sidebar place listing pinned messages newest first.
- The sidebar shows a Smart folders group and a pinned row between unified folders and accounts. `SidebarSettings` is threaded through `Place` labeling/is-in checks, destinations, and list title resolution; deleting the selected smart folder falls back to the default starting place.
- The reader toolbar toggles pin on the selected message (bookmark icon; unpinning from the Pin folder clears selection), and message rows show a bookmark marker for pinned messages. Settings gets a dedicated Smart folders section for add/edit/delete.

## Implementation

- `crates/catmail-store/migrations/0004_pinned_messages.sql`, `schema/mod.rs`, `schema/backup.rs`: table, migration registration, and cached-table classification.
- `crates/catmail-store/src/messages/lists.rs`: pinned join in `SUMMARY_COLUMNS`, `list_pinned`/`set_pinned`, and `has_attachments`/`since`/filter support for blank searches; `catmail-core` exposes `MailClient::list_pinned` and `set_pinned`.
- `crates/catmail-types/src/{message,search}.rs`: `pinned` summary field and search filters; `catmail-frontend/src/settings/sidebar.rs` stores smart folders; `mailbox/{mod,sidebar,list}` adds places, sources, sidebar groups, and saved-search fetching.
- `crates/catmail-gui`: `mailbox/{commands,listing,sidebar,list,reader}` wires the pin action and sidebar settings; `windows/settings/smart.rs` adds the settings page; all four locale catalogs include the new strings; docs update `gui.md` and `storage.md`.
- Tests: store unit test covers pinning and filtered blank searches; frontend tests cover smart folder settings, place resolution, and sidebar ordering; GUI headless tests cover creating and updating a smart folder and pinning/unpinning a message.
