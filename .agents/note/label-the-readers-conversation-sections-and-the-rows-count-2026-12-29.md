# Label the reader's conversation sections and the row's count

- Date: 2026-12-29
- Type: feature

## Background

The reader showed the rest of a conversation in two ways that didn't explain themselves.
The messages before the open one were hidden behind one line, "2 earlier messages". The
messages after it were listed under the body with nothing saying what they were. In the
list, the row of a conversation showed a bare number.

## Decisions

- **Both sides look the same.** Above the open message is a section titled "Earlier
  messages", below it one titled "Newer messages". A line parts each section from the
  open message. A side with no messages shows nothing.
- **Three messages a side, three more a press.** Each side lists the three messages
  nearest to the open one. The rest wait behind a line such as "5 more messages", and a
  press lists three more of them. Example: with the newest of nine messages open, the
  reader lists the 6th to the 8th and "5 more messages"; one press makes it the 3rd to the
  8th and "2 more messages". That line is at the far end of its section: at the top above
  the open message, at the bottom below it. Opening another message goes back to three.
- **The line says how many are left**, not how many the press lists: the title no longer
  carries a count, so this is the only place that tells the size of the conversation.
- **No way to fold a side again.** Three lines are little to scroll past, and opening
  another message folds both. This drops "Hide earlier messages".
- **The row's count says what it counts**: "2 messages" in place of "2".
- This gives up what the first design kept: the open message starting where a message
  alone would. It now starts up to three lines and a title lower.

## Implementation

- `crates/catmail-frontend/src/mailbox/conversation.rs`: `Conversation::side` returns a
  `Side` (the lines listed and how many are not) for a number of presses, `more_label` in place of `earlier_label`; unit test
  `each_side_lists_the_messages_nearest_to_the_open_one`.
- `crates/catmail-gui/src/mailbox/reader/view.rs`: one builder for both sections; how many
  times more were asked for is a signal of each section, reset when the open message changes.
- `crates/catmail-frontend/src/mailbox/list/mod.rs`: `count_label`, used by the row
  (`list/rows.rs`).
- Strings in the four locales: `reader.earlier_messages` (now the title),
  `reader.later_messages`, `reader.more_messages`, `reader.one_more_message`,
  `list.conversation_count`; `reader.one_earlier_message` and
  `reader.hide_earlier_messages` are gone.
- Headless tests in `crates/catmail-gui/src/tests/reading.rs`:
  `each_side_of_a_long_conversation_lists_three_messages_and_three_more_when_asked` (new),
  and the conversation tests there and in `drafts.rs` updated.
- `docs/architecture/gui.md` (读信 › 会话).
