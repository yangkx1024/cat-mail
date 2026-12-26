-- Locally pinned messages for the Pin folder.

-- Local-only pin state; deleting the message (or its account) unpins it.
CREATE TABLE pinned_messages (
    message_id INTEGER NOT NULL,
    account_id INTEGER NOT NULL,
    pinned_at  INTEGER NOT NULL,
    PRIMARY KEY (message_id),
    FOREIGN KEY (message_id, account_id) REFERENCES messages(id, account_id) ON DELETE CASCADE
) STRICT;

CREATE INDEX pinned_messages_account ON pinned_messages (account_id);
