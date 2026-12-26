# Accent-blue unread stripe on message rows

- Date: 2026-12-22
- Type: feature

## Background

Unread rows were distinguished only by font weight, making them hard to scan. Add a short vertical stripe at the left of each unread message row.

## Decisions

- Render the stripe as an absolutely positioned 3 pt wide, 50% row-height rounded bar at the left edge, top-aligned with the first text line (`top: 8pt`, matching the row's 8 pt top padding); color is `theme().primary`, the same accent as selected sidebar icons and labels.
- Only unread `Row::Message` rows get the stripe (`id:unread-mark`); drafts and outbox rows do not.
- Mark the row box with `id:row-box` so tests can measure stripe-to-row geometry.

## Implementation

- `crates/catmail-gui/src/mailbox/list/rows.rs`: `unread_mark()` added to message rows when `!flags.contains(Flags::SEEN)`.
- `crates/catmail-gui/src/tests/rows.rs`: headless test checks the stripe's width, half-row height, and alignment with the sender name and row edge.
- `docs/architecture/gui.md`: describe the unread stripe.
