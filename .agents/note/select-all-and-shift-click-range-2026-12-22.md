# Ctrl+A select all and Shift-click range checking

- Date: 2026-12-22
- Type: feature

## Background

Messages could be checked one by one via the avatar checkbox or the header select-all checkbox, but there was no keyboard select-all and no way to check a contiguous range with Shift-click.

## Decisions

- **Ctrl+A / Cmd+A checks visible messages**: bound to `mod+a` on the list, using the same set as the header checkbox (currently loaded visible rows). Drafts/Outbox yield no messages to check. Text inputs and editors keep their own select-all behavior.
- **Shift-click range**: `CheckAnchor` remembers the last ordinary checked/unchecked message. Shift-clicking a message row or avatar checks every visible message between the anchor and the target inclusive, in display order, using `Listing::visible_messages` / `visible_messages_between`; with no valid anchor the target is checked and becomes the anchor. Shift-clicking a row only checks and does not open the message. Ordinary avatar clicks toggle one message and update the anchor.
- Switching source, filter, or search clears checked messages and the anchor; ranges cover only currently visible rows (consistent with select-all and bulk actions).

## Implementation

- `crates/catmail-frontend/src/mailbox/list/model.rs`: `Listing::visible_messages` and `visible_messages_between`, with `a_visible_message_range_follows_display_order`.
- `crates/catmail-gui/src/mailbox/listing.rs`: `CheckAnchor` signal, `select_all_messages`, `clear_checked`, `select_range_to`, and anchor updates/reset in `toggle_checked`, `shown`.
- `crates/catmail-gui/src/mailbox/list/mod.rs`: `mod+a` binding and header checkbox using the shared helpers.
- `crates/catmail-gui/src/mailbox/list/rows.rs`: Shift modifier checks a range on row or avatar press.
- `crates/catmail-gui/src/tests/reading.rs`: headless tests cover `mod+a`, Shift-click row ranges, and Shift-click avatar ranges against archived server results.
- `docs/architecture/gui.md` updated.
