-- Delayed sending: when the user scheduled an outbox entry to go out (Unix seconds).
ALTER TABLE outbox ADD COLUMN scheduled_at INTEGER;
