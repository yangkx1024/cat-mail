# Undo send and send later

- Date: 2026-12-22
- Type: feature

## Background

Users need a short window to undo an accidental send and the ability to schedule mail for later. A normal send that reaches SMTP immediately cannot be recalled.

## Decisions

- Reuse the outbox queue: `Outbox::queue` accepts an optional `scheduled_at`, writes both `scheduled_at` and `next_attempt_at` on queueing, and the background send worker leaves entries untouched until due; cancelling still uses `cancel_outbox` to hand the draft back to the user.
- Immediate sends are queued with a fixed 5-second delay; after the editor closes, the main window shows a notification with **Undo**. Undo cancels the outbox entry and reopens the draft in a composer window. Send later presets (1 hour, 3 hours, tomorrow morning, next week) reuse the same path and show a scheduled notification.
- To keep clock-fix protection from moving future scheduled entries forward, `Outbox::bring_forward` and related bring-forward paths skip rows with `scheduled_at IS NOT NULL`; retry transitions clear `scheduled_at`.
- No new send-mode setting: the immediate-send delay is fixed in `catmail_frontend::composer::UNDO_SEND_SECONDS`.

## Implementation

- `crates/catmail-store/migrations/0004_send_later.sql` adds `scheduled_at` to `outbox`; `Outbox`, `NewOutboxEntry`, `OutboxEntry`, and CLI JSON read/write it.
- `catmail-core`: `MailClient::send_draft_at`, `DraftEditor::send_at`, and `send::queue_draft` accept a timestamp; `Steps::run` passes the send time and returns the queued entry.
- `catmail-gui`: composer Send later menu; main-window notification with Undo (`shell::notify_sent`, `toast::notify_offering_for`); outbox details show Scheduled.
- Tests: `catmail-core/tests/send.rs` verifies scheduled entries wait for their time and can be cancelled back to a draft; `catmail-gui/src/tests/features.rs` verifies Undo and Send later window behavior.
