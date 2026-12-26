# Always mark opened messages as read

- Date: 2026-12-22
- Type: fix

## Background

Settings › Reading had a "Mark messages as read when opened" switch. Turning it off left opened mail unread; opening a message should always mark it read without a setting.

## Decisions

- Remove `Settings::mark_read_on_open` and the Reading toggle. `listing::open` marks any unread message read through `run_change(mark_read(id))`; refresh-preserved selections do not trigger it.
- Old `settings.json` files may still contain `mark_read_on_open`; settings loading ignores and preserves unknown keys, so behavior is unaffected.
- Remove the toggle strings from all four locale catalogs.

## Implementation

- `crates/catmail-frontend/src/settings/mod.rs`: remove the field, default, and test assertions.
- `crates/catmail-gui/src/mailbox/listing.rs`: `open` always marks an unread message read.
- `crates/catmail-gui/src/windows/settings/reading.rs` and `crates/catmail-gui/locales/*.json`: remove the switch and strings.
- `docs/architecture/gui.md`: update the reading/settings description.
