# Ctrl+A, Ctrl-click and Shift-click checking in the message list

- Date: 2026-12-22
- Type: feature

## Background

Messages could be checked one by one with the avatar or all at once with the heading's
checkbox. There was no key for checking all, and no way to check a run of messages without
clicking each. The list now takes the clicks any list takes.

## Decisions

- **Ctrl+A (⌘A on macOS) checks every listed message**, the same set as the heading's
  checkbox. While the search box or a message's body has the focus the key still selects
  text: the binding is nsh's default, which leaves editing keys to text inputs and web views.
- **Ctrl-click (⌘-click on macOS) checks or unchecks one row** without opening it, as the
  avatar and X do. That message is the anchor of the next range.
- **Shift-click runs a range from the anchor**, both ends included, on a row or an avatar,
  without opening anything. The range does what was done to the anchor: it checks if the
  anchor was checked, and unchecks if it was unchecked. So after Ctrl+A, unchecking the
  second message and Shift-clicking the fourth unchecks the second to the fourth.
- **A range has one other end.** Shift-clicking again moves it: what the earlier range
  changed is put back first, so a nearer click shortens the range. Messages checked on
  their own are left alone. A first version only added to the checks, which no other list
  does.
- **A stale anchor starts over.** If the anchor is no longer listed (archived, filtered out),
  the clicked message alone is checked and becomes the anchor.
- Changing the source, the view or the search clears the checks and the anchor.
- A range covers the rows that are loaded, like the heading's checkbox and the bulk commands.
- **The checks, the anchor and the range are one value, in `catmail-frontend`.** As window
  signals in the GUI they had to be reset together at every site, and the rules could only
  be tested headless. `Checks` holds them and has unit tests; the GUI's `Checked` signal
  carries it.

## Implementation

- `catmail-frontend/src/mailbox/list/checks.rs`: `Checks` (`toggle`, `all`, `range_to`), with
  its tests.
- `catmail-gui/src/mailbox/listing.rs`: `Checked` holds a `Checks`; `toggle_checked`,
  `select_all_messages` and `select_range_to` call it.
- `catmail-gui/src/mailbox/list/mod.rs`: the `mod+a` binding; the heading's checkbox uses the
  same helpers. `list/rows.rs`: Shift and Ctrl (Command) on a row press, Shift on an avatar.
- `catmail-gui/src/tests/reading.rs`: headless tests for `mod+a` (also in the search box),
  Ctrl-click, Shift-click on a row and on an avatar, a range shortened, and a range that
  unchecks.
- `docs/architecture/gui.md` updated.
