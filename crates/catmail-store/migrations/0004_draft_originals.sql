-- A draft taken from a message another client left in the Drafts folder (the user asked
-- to edit it). The message stays where it is and counts as the draft's copy on the
-- server for as long as the draft's revision is the one recorded here: opening a draft
-- and closing it uploads nothing. Once a change has been uploaded, the message is
-- deleted and the row with it; a draft discarded unchanged only lets go of it.
--
-- The message is referred to by its row, never by its Message-ID: a version another
-- client saved again is another row, and isn't ours to delete. The row goes with the
-- message, however it goes (deleted elsewhere, a new UIDVALIDITY), and the draft is then
-- one made here, uploaded like any other.
--
-- draft_id goes NULL when the draft is deleted after a change, sent, or moved to another
-- account: the message is then deleted on the next upload pass. Same-account only;
-- checked by the repository (SET NULL rules out a composite FK).
CREATE TABLE draft_originals (
    message_id INTEGER PRIMARY KEY,
    account_id INTEGER NOT NULL,
    draft_id   INTEGER REFERENCES drafts(id) ON DELETE SET NULL,
    revision   INTEGER NOT NULL,
    FOREIGN KEY (message_id, account_id) REFERENCES messages(id, account_id) ON DELETE CASCADE
) STRICT;

CREATE INDEX draft_originals_account ON draft_originals (account_id);
-- For the foreign key: without it every deleted draft scans the table.
CREATE INDEX draft_originals_draft ON draft_originals (draft_id);
