# Recipients in Sent and Drafts rows

- Date: 2026-12-22
- Type: feature

## Background

Sent and Drafts rows showed the sender (typically the account itself) instead of who the message goes to, and their avatars still used the sender. Drafts/Sent should show recipients without a `To ` prefix, and the row avatar/favicon/initial color should follow the same person; other folders and searches keep showing the sender.

## Decisions

- Add `Rows::shows_recipients`: true for Drafts, unified/grouped Sent (role sender), and ordinary folders whose role is Sent; false for every other source.
- `list::message_recipients` formats `To` then `Cc` names without the `To` prefix, falling back to "No recipients"; `draft_recipients` reuses it. `outbox_recipients` also drops the prefix. `list::message_label` takes a `recipients` flag so screen readers get the same first name. Remove the now-unused `list.to_recipients` key from all four catalogs.
- `avatar_person` chooses the first recipient (`To` fallback `Cc`, or `DraftSummary::recipients().next()` for local drafts) for Sent/Drafts, otherwise the first sender. Favicons, initials, colors, and local draft avatars all use that address. No extra arrow icon is added.

## Implementation

- `crates/catmail-frontend/src/mailbox/list/mod.rs`: `message_recipients`, `draft_recipients`, `outbox_recipients`, and the `message_label` recipient flag with tests.
- `crates/catmail-gui/src/mailbox/list/rows.rs`: `shows_recipients`, recipient-aware labels, `avatar_person`, and local draft avatar rendering (including favicons).
- Tests: `catmail-gui/src/tests/rows.rs` checks Sent shows recipients and Inbox keeps senders; `tests/drafts.rs` asserts Drafts rows and avatars show Bob, not Alice.
- Locale catalogs and `docs/architecture/gui.md` updated.
