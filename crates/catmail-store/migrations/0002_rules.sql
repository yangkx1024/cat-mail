-- Rules that sort mail arriving in an account's INBOX, and the senders blocked in every
-- account (catmail_types::rule; docs/architecture/rules.md).

-- An account's rules: the active ones, run in `position` order on arriving mail while
-- enabled, and the drafts an AI agent proposed, which never run until the user activates
-- them.
CREATE TABLE rules (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id    INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    state         TEXT    NOT NULL DEFAULT 'active', -- active | draft
    -- Order among the account's active rules; NULL for a draft.
    position      INTEGER,
    name          TEXT    NOT NULL DEFAULT '',
    enabled       INTEGER NOT NULL DEFAULT 1,
    criteria_json TEXT    NOT NULL CHECK (json_valid(criteria_json)), -- RuleCriteria
    actions       INTEGER NOT NULL, -- RuleActions::bits
    -- The folder to move to (standard account) or the label to add (Gmail). Same-account
    -- only; checked by the repository (SET NULL rules out a composite FK). When the
    -- folder is deleted, rules_folder_deleted clears it and sets folder_lost: the rule
    -- skips that action until it is given another.
    folder_id     INTEGER REFERENCES folders(id) ON DELETE SET NULL,
    folder_lost   INTEGER NOT NULL DEFAULT 0,
    -- A draft's: the MCP token that drafted it, and the active rule of the same account
    -- it would replace (the draft goes with that rule).
    proposed_by   TEXT,
    replaces      INTEGER,
    -- Bumped by each change of a draft: activating it names the revision the user saw.
    revision      INTEGER NOT NULL DEFAULT 0,
    hits          INTEGER NOT NULL DEFAULT 0,
    last_hit_at   INTEGER,
    created_at    INTEGER NOT NULL DEFAULT (unixepoch()),
    CHECK (state IN ('active', 'draft')),
    CHECK ((state = 'draft') = (position IS NULL)),
    CHECK (state = 'draft' OR (proposed_by IS NULL AND replaces IS NULL)),
    UNIQUE (id, account_id),
    FOREIGN KEY (replaces, account_id) REFERENCES rules(id, account_id) ON DELETE CASCADE
) STRICT;

CREATE INDEX rules_account ON rules (account_id, state, position);
CREATE INDEX rules_folder ON rules (folder_id) WHERE folder_id IS NOT NULL;
CREATE INDEX rules_replaces ON rules (replaces) WHERE replaces IS NOT NULL;

-- Before the folder goes, while the rules still name it: whichever path deletes it
-- (sync finding it gone, the user deleting it, the account's mode changing). A draft
-- changes with it: approving the revision the user saw, with its folder, is a conflict.
CREATE TRIGGER rules_folder_deleted BEFORE DELETE ON folders BEGIN
    UPDATE rules SET folder_id = NULL, folder_lost = 1, revision = revision + 1
    WHERE folder_id = old.id;
END;

-- Senders whose mail arriving in any account goes to its Junk folder.
CREATE TABLE blocked_senders (
    address    TEXT PRIMARY KEY, -- lowercase; 'a@b.c', or '@b.c' for the whole domain
    blocked_at INTEGER NOT NULL DEFAULT (unixepoch())
) STRICT, WITHOUT ROWID;

-- A message's copies in an account by Message-ID: one arriving in INBOX that another
-- folder has, delivered at the same time, was moved there (restored from Trash, say),
-- and rules, which ran when it arrived, don't run on it again (Messages::arrived).
CREATE INDEX messages_message_id ON messages (account_id, message_id_hdr)
    WHERE message_id_hdr IS NOT NULL;
