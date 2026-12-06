use catmail_types::{
    AccountId, BlobHash, DraftId, IdentityId, MessageId, OutboxEntry, OutboxId, OutboxStatus,
};
use rusqlite::{Connection, OptionalExtension, Row, named_params, params};

use crate::columns::{json, parse_text, to_json};
use crate::{Error, Result};

const COLUMNS: &str =
    "id, account_id, identity_id, draft_id, subject, recipients_json, message_id_hdr, status,
    attempts, next_attempt_at, last_error, created_at";

/// A message to queue: its raw form is already in the blob store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewOutboxEntry {
    pub account: AccountId,
    /// The draft it was built from. Queueing fails if the draft changed since `revision`,
    /// or is queued already. It is sent through the draft's identity.
    pub draft: DraftId,
    pub revision: i64,
    pub raw: BlobHash,
    /// Without angle brackets.
    pub message_id: String,
    pub subject: String,
    pub envelope_from: String,
    pub recipients: Vec<String>,
}

/// What an attempt at sending or saving needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxJob {
    pub entry: OutboxEntry,
    pub raw: BlobHash,
    pub envelope_from: String,
}

pub struct Outbox<'c> {
    conn: &'c Connection,
}

impl<'c> Outbox<'c> {
    pub(crate) fn new(conn: &'c Connection) -> Self {
        Self { conn }
    }

    pub fn queue(&self, entry: &NewOutboxEntry, now: i64) -> Result<OutboxId> {
        let (draft, revision) = (entry.draft, entry.revision);
        let current: Option<(i64, i64, Option<i64>)> = self
            .conn
            .query_row(
                "SELECT d.account_id, d.revision, o.id
                 FROM drafts d LEFT JOIN outbox o ON o.draft_id = d.id WHERE d.id = ?1",
                [draft.0],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        match current {
            None => return Err(Error::Conflict(format!("draft {draft} was deleted"))),
            Some((account, ..)) if account != entry.account.0 => {
                return Err(Error::Conflict(format!(
                    "draft {draft} belongs to another account"
                )));
            }
            Some((_, _, Some(_))) => {
                return Err(Error::Conflict(format!("draft {draft} is already queued")));
            }
            Some((_, current, None)) if current != revision => {
                return Err(Error::Conflict(format!(
                    "draft {draft} changed while it was being sent; send it again"
                )));
            }
            Some(_) => {}
        }
        self.conn
            .prepare_cached(
                "INSERT INTO outbox (account_id, identity_id, draft_id, raw_blob_hash,
                                     message_id_hdr, subject, envelope_from, recipients_json,
                                     next_attempt_at, created_at)
                 VALUES (:account, (SELECT identity_id FROM drafts WHERE id = :draft), :draft,
                         :raw, :message_id, :subject, :from, :recipients, :now, :now)",
            )?
            .execute(named_params! {
                ":account": entry.account.0,
                ":draft": entry.draft.0,
                ":raw": entry.raw.as_str(),
                ":message_id": entry.message_id,
                ":subject": entry.subject,
                ":from": entry.envelope_from,
                ":recipients": to_json(&entry.recipients),
                ":now": now,
            })?;
        Ok(OutboxId(self.conn.last_insert_rowid()))
    }

    pub fn get(&self, id: OutboxId) -> Result<Option<OutboxEntry>> {
        let sql = format!("SELECT {COLUMNS} FROM outbox WHERE id = ?1");
        Ok(self
            .conn
            .prepare_cached(&sql)?
            .query_row([id.0], from_row)
            .optional()?)
    }

    /// Oldest first; every account's with `None`.
    pub fn list(&self, account: Option<AccountId>) -> Result<Vec<OutboxEntry>> {
        let sql =
            format!("SELECT {COLUMNS} FROM outbox WHERE ?1 IS NULL OR account_id = ?1 ORDER BY id");
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map([account.map(|a| a.0)], from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Entries of `account` with work left in `status` (queued, or accepted and not
    /// yet saved), oldest first, with the identity each is sent as. With `now`, only
    /// those due by then.
    pub fn pending(
        &self,
        account: AccountId,
        status: OutboxStatus,
        now: Option<i64>,
    ) -> Result<Vec<(OutboxId, IdentityId)>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, identity_id FROM outbox
             WHERE account_id = ?1 AND status = ?2 AND (?3 IS NULL OR next_attempt_at <= ?3)
             ORDER BY id",
        )?;
        let rows = stmt.query_map(params![account.0, status.as_str(), now], |r| {
            Ok((OutboxId(r.get(0)?), IdentityId(r.get(1)?)))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn accounts_due(&self, now: i64) -> Result<Vec<AccountId>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT DISTINCT account_id FROM outbox
             WHERE status IN ('queued', 'accepted') AND next_attempt_at <= ?1
             ORDER BY account_id",
        )?;
        let rows = stmt.query_map([now], |r| Ok(AccountId(r.get(0)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Brings forward to `now` every attempt due later than `now + max_wait`, the longest
    /// any wait is set for: it was set before the clock went back, and would otherwise
    /// wait until the clock caught up. Returns how many.
    pub fn bring_forward(&self, now: i64, max_wait: i64) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE outbox SET next_attempt_at = ?1
             WHERE status IN ('queued', 'accepted') AND next_attempt_at > ?1 + ?2",
            [now, max_wait],
        )?)
    }

    /// Brings forward to `now` the account's attempts due later that log in as the
    /// account: what waited on a login that works again, the user having signed in again.
    /// Saves to Sent, all with the account's login, and sends by identities without a
    /// password of their own. A send whose outcome is unknown waits for the user, as
    /// ever. Returns how many.
    pub fn bring_forward_account(&self, account: AccountId, now: i64) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE outbox SET next_attempt_at = ?2
             WHERE account_id = ?1 AND next_attempt_at > ?2
               AND (status = 'accepted'
                    OR status = 'queued'
                       AND identity_id IN (SELECT id FROM identities
                                           WHERE account_id = ?1 AND secret_key IS NULL))",
            (account.0, now),
        )?)
    }

    /// Brings forward to `now` the sends as the identity due later: what waited on its own
    /// login, which the user gave another password. Returns how many.
    pub fn bring_forward_identity(&self, identity: IdentityId, now: i64) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE outbox SET next_attempt_at = ?2
             WHERE identity_id = ?1 AND status = 'queued' AND next_attempt_at > ?2",
            (identity.0, now),
        )?)
    }

    /// When the next automatic attempt of any entry is due.
    pub fn next_attempt_at(&self) -> Result<Option<i64>> {
        Ok(self.conn.query_row(
            "SELECT min(next_attempt_at) FROM outbox WHERE status IN ('queued', 'accepted')",
            [],
            |r| r.get(0),
        )?)
    }

    /// Starts sending a queued entry: it becomes `sending`, and the attempt is counted
    /// before it is made. `None` if the entry isn't queued (any more).
    pub fn begin_send(&self, id: OutboxId) -> Result<Option<OutboxJob>> {
        self.begin(id, OutboxStatus::Queued, OutboxStatus::Sending)
    }

    /// Starts saving an accepted entry to Sent, counting the attempt before it is made.
    /// `None` if the entry isn't accepted (any more).
    pub fn begin_save(&self, id: OutboxId) -> Result<Option<OutboxJob>> {
        self.begin(id, OutboxStatus::Accepted, OutboxStatus::Accepted)
    }

    fn begin(
        &self,
        id: OutboxId,
        from: OutboxStatus,
        to: OutboxStatus,
    ) -> Result<Option<OutboxJob>> {
        let updated = self.conn.execute(
            "UPDATE outbox SET status = ?3, attempts = attempts + 1
             WHERE id = ?1 AND status = ?2",
            params![id.0, from.as_str(), to.as_str()],
        )?;
        if updated == 0 {
            return Ok(None);
        }
        let sql =
            format!("SELECT {COLUMNS}, raw_blob_hash, envelope_from FROM outbox WHERE id = ?1");
        Ok(Some(self.conn.prepare_cached(&sql)?.query_row(
            [id.0],
            |r| {
                Ok(OutboxJob {
                    entry: from_row(r)?,
                    raw: parse_text(r, "raw_blob_hash")?,
                    envelope_from: r.get("envelope_from")?,
                })
            },
        )?))
    }

    /// Written right before the end of the message is sent, when the server may accept
    /// it at any moment: whatever happens next, the message must not be resent on its
    /// own. Written again with the error if no verdict arrives.
    pub fn mark_unknown(&self, id: OutboxId, error: Option<&str>) -> Result<bool> {
        self.transition(
            id,
            &[OutboxStatus::Sending, OutboxStatus::Unknown],
            OutboxStatus::Unknown,
            None,
            error,
        )
    }

    /// The server accepted the message; saving to Sent comes next, at once. Returns the
    /// message it answers, if it is a reply and that is still there, or `None` if the
    /// entry wasn't being sent.
    pub(crate) fn mark_accepted(
        &self,
        id: OutboxId,
        now: i64,
    ) -> Result<Option<Option<MessageId>>> {
        let updated = self.conn.execute(
            "UPDATE outbox SET status = 'accepted', attempts = 0, next_attempt_at = ?2,
                               last_error = NULL
             WHERE id = ?1 AND status IN ('sending', 'unknown')",
            params![id.0, now],
        )?;
        if updated == 0 {
            return Ok(None);
        }
        let original: Option<i64> = self
            .conn
            .query_row(
                "SELECT m.id FROM outbox o
                 JOIN drafts d ON d.id = o.draft_id
                 JOIN messages m ON m.id = d.reply_to_message_id
                 WHERE o.id = ?1",
                [id.0],
                |r| r.get(0),
            )
            .optional()?;
        Ok(Some(original.map(MessageId)))
    }

    /// A temporary failure before the server accepted anything: try again at `next`.
    pub fn requeue(&self, id: OutboxId, next: i64, error: &str) -> Result<bool> {
        self.transition(
            id,
            &[OutboxStatus::Sending, OutboxStatus::Unknown],
            OutboxStatus::Queued,
            Some(next),
            Some(error),
        )
    }

    /// Puts off a queued entry that wasn't attempted, because the server couldn't be
    /// reached for an earlier one. Its attempts don't count up.
    pub fn postpone(&self, id: OutboxId, next: i64, error: &str) -> Result<bool> {
        self.transition(
            id,
            &[OutboxStatus::Queued],
            OutboxStatus::Queued,
            Some(next),
            Some(error),
        )
    }

    /// The server refused the message for good, or for now once too often.
    pub fn fail(&self, id: OutboxId, error: &str) -> Result<bool> {
        self.transition(
            id,
            &[OutboxStatus::Sending, OutboxStatus::Unknown],
            OutboxStatus::Failed,
            None,
            Some(error),
        )
    }

    /// Saving to Sent failed; try again at `next`.
    pub fn save_later(&self, id: OutboxId, next: i64, error: &str) -> Result<bool> {
        self.transition(
            id,
            &[OutboxStatus::Accepted],
            OutboxStatus::Accepted,
            Some(next),
            Some(error),
        )
    }

    /// Saving to Sent failed again: no more automatic attempts, the user decides.
    pub fn give_up_saving(&self, id: OutboxId, error: &str) -> Result<bool> {
        self.transition(
            id,
            &[OutboxStatus::Accepted],
            OutboxStatus::Unsaved,
            None,
            Some(error),
        )
    }

    /// Sent and saved: deletes the entry. Returns the draft it came from, if it did, or
    /// `None` if the entry is gone (cancelled meanwhile).
    pub(crate) fn finish(&self, id: OutboxId) -> Result<Option<Option<DraftId>>> {
        let draft: Option<Option<i64>> = self
            .conn
            .query_row(
                "DELETE FROM outbox WHERE id = ?1 AND status IN ('accepted', 'unsaved')
                 RETURNING draft_id",
                [id.0],
                |r| r.get(0),
            )
            .optional()?;
        Ok(draft.map(|draft| draft.map(DraftId)))
    }

    /// Entries left `sending` (of `account`, or of every account) by an attempt that
    /// is over never got to the end of their message (that is marked `unknown` first),
    /// so the server discarded them: back to the queue. Only for when no attempt can be
    /// running: at start-up, or under the account's send permit.
    pub fn recover_interrupted(&self, account: Option<AccountId>, now: i64) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE outbox SET status = 'queued', next_attempt_at = ?1
             WHERE status = 'sending' AND (?2 IS NULL OR account_id = ?2)",
            params![now, account.map(|a| a.0)],
        )?)
    }

    /// Holds back every entry that hasn't gone out, in a database restored from a backup:
    /// the computer the backup was made on has most likely sent them since, and sending
    /// them again from here would deliver them twice. They become `unknown`, with `why`
    /// as their error, which leaves the user the same choices as a send whose outcome
    /// was lost: retry, mark sent, or cancel. Those that went out are only owed their
    /// copy in Sent, which that computer may have saved since too: they count as tried
    /// once, so that Sent is looked in before the copy is saved. Returns how many were
    /// held back.
    pub fn withhold(&self, why: &str) -> Result<usize> {
        self.conn.execute(
            "UPDATE outbox SET attempts = max(attempts, 1)
             WHERE status IN ('accepted', 'unsaved')",
            [],
        )?;
        Ok(self.conn.execute(
            "UPDATE outbox SET status = 'unknown', next_attempt_at = NULL, last_error = ?1
             WHERE status IN ('queued', 'sending', 'failed')",
            [why],
        )?)
    }

    /// The user asks for another attempt now: of the send if it failed or its outcome
    /// is unknown (which may deliver twice), of saving to Sent if it was accepted.
    pub fn retry(&self, id: OutboxId, now: i64) -> Result<Option<OutboxEntry>> {
        let Some(entry) = self.get(id)? else {
            return Ok(None);
        };
        let Some(to) = entry.status.retry_to() else {
            return Err(conflict(id, entry.status, "retried"));
        };
        self.conn.execute(
            // Saving keeps its count: past the first attempt, it checks Sent first.
            "UPDATE outbox SET status = ?2, next_attempt_at = ?3,
                               attempts = CASE WHEN ?2 = 'accepted' THEN attempts ELSE 0 END
             WHERE id = ?1",
            params![id.0, to.as_str(), now],
        )?;
        self.get(id)
    }

    /// The user confirmed a message with an unknown outcome arrived: save it to Sent, as
    /// [`mark_accepted`](Self::mark_accepted) does. `None` if there is no such entry.
    pub(crate) fn mark_sent(&self, id: OutboxId, now: i64) -> Result<Option<Option<MessageId>>> {
        let Some(entry) = self.get(id)? else {
            return Ok(None);
        };
        if !entry.status.can_mark_sent() {
            return Err(conflict(id, entry.status, "marked sent"));
        }
        let original = self.mark_accepted(id, now)?.flatten();
        // Not this engine's own send, whose copy can't be in Sent yet: the message
        // arrived some way the user knows of (a send whose answer was lost, another
        // computer's after a backup was restored here), which may have saved it. Counted
        // as tried once, Sent is looked in first.
        self.conn
            .execute("UPDATE outbox SET attempts = 1 WHERE id = ?1", [id.0])?;
        Ok(Some(original))
    }

    /// Whether the user may [`cancel`](Self::cancel) the entry without waiting for its
    /// outbox's work to pause: no attempt can be working on it, as it is queued or
    /// failed. An attempt only ever starts on a queued entry, and atomically
    /// ([`begin_send`](Self::begin_send)), so this needs no send permit.
    pub(crate) fn withdrawable(&self, id: OutboxId) -> Result<bool> {
        Ok(self.get(id)?.is_some_and(|entry| {
            matches!(entry.status, OutboxStatus::Queued | OutboxStatus::Failed)
        }))
    }

    /// Removes the entry. One that never went out hands its draft back for editing; for
    /// an accepted one this gives up saving it to Sent. Returns the entry, and with one
    /// that went out the draft it came from, which goes too. A send in progress can't be
    /// cancelled (the engine waits for it to end first).
    pub(crate) fn cancel(&self, id: OutboxId) -> Result<Option<(OutboxEntry, Option<DraftId>)>> {
        let Some(entry) = self.get(id)? else {
            return Ok(None);
        };
        if !entry.status.can_cancel() {
            return Err(conflict(id, entry.status, "cancelled"));
        }
        let draft = if entry.status.went_out() {
            self.finish(id)?.flatten()
        } else {
            self.conn
                .execute("DELETE FROM outbox WHERE id = ?1", [id.0])?;
            None
        };
        Ok(Some((entry, draft)))
    }

    fn transition(
        &self,
        id: OutboxId,
        from: &[OutboxStatus],
        to: OutboxStatus,
        next: Option<i64>,
        error: Option<&str>,
    ) -> Result<bool> {
        let from = to_json(&from.iter().map(|s| s.as_str()).collect::<Vec<_>>());
        let updated = self.conn.execute(
            "UPDATE outbox SET status = :to, next_attempt_at = :next, last_error = :error
             WHERE id = :id AND status IN (SELECT value FROM json_each(:from))",
            named_params! {
                ":id": id.0,
                ":from": from,
                ":to": to.as_str(),
                ":next": next,
                ":error": error,
            },
        )?;
        Ok(updated > 0)
    }
}

fn conflict(id: OutboxId, status: OutboxStatus, action: &str) -> Error {
    let state = match status {
        OutboxStatus::Sending => "is being sent",
        OutboxStatus::Done => "is done",
        OutboxStatus::Queued => "is queued",
        OutboxStatus::Accepted | OutboxStatus::Unsaved => "was sent",
        OutboxStatus::Unknown => "has an unknown outcome",
        OutboxStatus::Failed => "failed",
    };
    Error::Conflict(format!("outbox entry {id} {state} and can't be {action}"))
}

fn from_row(row: &Row<'_>) -> rusqlite::Result<OutboxEntry> {
    Ok(OutboxEntry {
        id: OutboxId(row.get("id")?),
        account_id: AccountId(row.get("account_id")?),
        identity: IdentityId(row.get("identity_id")?),
        draft_id: row.get::<_, Option<i64>>("draft_id")?.map(DraftId),
        subject: row.get("subject")?,
        recipients: json(row, "recipients_json")?,
        message_id: row.get("message_id_hdr")?,
        status: parse_text(row, "status")?,
        attempts: row.get("attempts")?,
        next_attempt_at: row.get("next_attempt_at")?,
        last_error: row.get("last_error")?,
        created_at: row.get("created_at")?,
    })
}

#[cfg(test)]
mod tests {
    use catmail_types::{Address, DraftContent, NewIdentity, Security, ServerConfig};

    use super::*;
    use crate::Store;
    use crate::test_util::{self, TestStore};

    fn hash(c: char) -> BlobHash {
        BlobHash::parse(&c.to_string().repeat(64)).unwrap()
    }

    /// A draft queued for sending.
    fn setup() -> (TestStore, AccountId, DraftId, OutboxId) {
        let store = test_util::store();
        let account = test_util::account(&store, "a@example.com");
        let content = DraftContent {
            subject: "hi".into(),
            to: vec![Address {
                name: None,
                email: "b@example.com".into(),
            }],
            ..Default::default()
        };
        let (draft, outbox) = store
            .write(|db| {
                let draft = db.drafts().insert(account, None, &content, None, 1)?;
                let outbox = db.outbox().queue(
                    &NewOutboxEntry {
                        account,
                        draft,
                        revision: 0,
                        raw: hash('a'),
                        message_id: "m@example.com".into(),
                        subject: "hi".into(),
                        envelope_from: "a@example.com".into(),
                        recipients: vec!["b@example.com".into()],
                    },
                    10,
                )?;
                Ok((draft, outbox))
            })
            .unwrap();
        (store, account, draft, outbox)
    }

    fn status(store: &Store, id: OutboxId) -> Option<(OutboxStatus, u32)> {
        store
            .read(|db| db.outbox().get(id))
            .unwrap()
            .map(|e| (e.status, e.attempts))
    }

    #[test]
    fn what_had_not_gone_out_is_held_back_in_a_restored_database() {
        let (store, _, _, id) = setup();
        let held = store.write(|db| db.outbox().withhold("restored")).unwrap();
        assert_eq!(held, 1);
        let entry = store.read(|db| db.outbox().get(id)).unwrap().unwrap();
        assert_eq!(entry.status, OutboxStatus::Unknown);
        assert_eq!(entry.last_error.as_deref(), Some("restored"));
        assert_eq!(entry.next_attempt_at, None, "not on its own");
        // The user's to decide, as after a send whose outcome was lost.
        assert!(entry.status.can_mark_sent() && entry.status.can_cancel());

        // One the server accepted is only owed its copy in Sent, which the computer the
        // backup was made on may have saved since: it counts as tried once, and the
        // first attempt here is past the first, which looks in Sent before it saves.
        let (store, _, _, id) = setup();
        store
            .write(|db| {
                db.outbox().begin_send(id)?;
                db.outbox().mark_accepted(id, 20)
            })
            .unwrap();
        assert_eq!(status(&store, id), Some((OutboxStatus::Accepted, 0)));
        assert_eq!(
            store.write(|db| db.outbox().withhold("restored")).unwrap(),
            0
        );
        assert_eq!(status(&store, id), Some((OutboxStatus::Accepted, 1)));
        let job = store.write(|db| db.outbox().begin_save(id)).unwrap();
        assert_eq!(job.unwrap().entry.attempts, 2);

        // So does one held back that the user then says arrived.
        let (store, _, _, id) = setup();
        store.write(|db| db.outbox().withhold("restored")).unwrap();
        store.write(|db| db.outbox().mark_sent(id, 30)).unwrap();
        assert_eq!(status(&store, id), Some((OutboxStatus::Accepted, 1)));
    }

    #[test]
    fn send_then_save() {
        let (store, account, draft, id) = setup();
        let entry = store.read(|db| db.outbox().get(id)).unwrap().unwrap();
        assert_eq!(entry.next_attempt_at, Some(10), "due at once");
        let pending = |status, now| {
            store
                .read(|db| db.outbox().pending(account, status, now))
                .unwrap()
                .into_iter()
                .map(|(id, _)| id)
                .collect::<Vec<_>>()
        };
        assert_eq!(pending(OutboxStatus::Queued, Some(9)), []);
        assert_eq!(pending(OutboxStatus::Queued, Some(10)), [id]);
        assert_eq!(pending(OutboxStatus::Queued, None), [id]);
        assert_eq!(pending(OutboxStatus::Accepted, None), []);
        assert_eq!(
            store.read(|db| db.outbox().accounts_due(10)).unwrap(),
            [account]
        );
        assert_eq!(
            store.read(|db| db.blob_references()).unwrap(),
            [hash('a')].into()
        );

        let job = store
            .write(|db| db.outbox().begin_send(id))
            .unwrap()
            .unwrap();
        assert_eq!(job.raw, hash('a'));
        assert_eq!(job.envelope_from, "a@example.com");
        assert_eq!(status(&store, id), Some((OutboxStatus::Sending, 1)));
        assert!(
            store
                .write(|db| db.outbox().begin_send(id))
                .unwrap()
                .is_none(),
            "one attempt at a time"
        );
        assert!(matches!(
            store.write(|db| db.cancel_outbox(id)),
            Err(Error::Conflict(_))
        ));
        assert_eq!(pending(OutboxStatus::Queued, None), []);

        assert!(
            store
                .write(|db| db.outbox().mark_unknown(id, None))
                .unwrap()
        );
        assert!(
            store
                .write(|db| db.mark_outbox_accepted(id, 13))
                .unwrap()
                .is_some()
        );
        assert!(
            store
                .write(|db| db.outbox().begin_send(id))
                .unwrap()
                .is_none(),
            "never sent again"
        );
        assert_eq!(status(&store, id), Some((OutboxStatus::Accepted, 0)));

        // Saving to Sent fails once, then works.
        store
            .write(|db| db.outbox().begin_save(id))
            .unwrap()
            .unwrap();
        assert!(
            store
                .write(|db| db.outbox().save_later(id, 60, "NO quota"))
                .unwrap()
        );
        let entry = store.read(|db| db.outbox().get(id)).unwrap().unwrap();
        assert_eq!(
            (
                entry.status,
                entry.attempts,
                entry.next_attempt_at,
                entry.last_error.as_deref()
            ),
            (OutboxStatus::Accepted, 1, Some(60), Some("NO quota"))
        );
        assert_eq!(
            store.read(|db| db.outbox().next_attempt_at()).unwrap(),
            Some(60)
        );
        store
            .write(|db| db.outbox().begin_save(id))
            .unwrap()
            .unwrap();
        assert_eq!(status(&store, id), Some((OutboxStatus::Accepted, 2)));

        assert!(store.write(|db| db.finish_outbox(id)).unwrap());
        assert_eq!(status(&store, id), None);
        assert!(
            store.read(|db| db.drafts().get(draft)).unwrap().is_none(),
            "sent"
        );
        assert!(store.read(|db| db.blob_references()).unwrap().is_empty());
        assert!(!store.write(|db| db.finish_outbox(id)).unwrap());
    }

    #[test]
    fn attempts_set_before_the_clock_went_back_are_brought_forward() {
        let (store, account, _, id) = setup();
        store.write(|db| db.outbox().begin_send(id)).unwrap();
        store
            .write(|db| db.outbox().requeue(id, 1000, "421 busy"))
            .unwrap();
        let bring_forward = |now| {
            store
                .write(|db| db.outbox().bring_forward(now, 60))
                .unwrap()
        };
        assert_eq!(bring_forward(950), 0, "a wait set now");
        // The clock was set back: no wait set at 100 would end at 1000.
        assert_eq!(bring_forward(100), 1);
        assert_eq!(
            store.read(|db| db.outbox().accounts_due(100)).unwrap(),
            [account]
        );
    }

    #[test]
    fn an_accounts_waits_are_brought_forward() {
        let (store, account, _, id) = setup();
        store
            .write(|db| db.outbox().postpone(id, 1000, "sign in again"))
            .unwrap();
        let bring_forward = |account| {
            store
                .write(|db| db.outbox().bring_forward_account(account, 100))
                .unwrap()
        };
        assert_eq!(
            bring_forward(AccountId(account.0 + 1)),
            0,
            "another account"
        );
        assert_eq!(bring_forward(account), 1);
        assert_eq!(bring_forward(account), 0, "due already");

        // Sent with a login of its own, which wasn't signed in to again.
        let own = store
            .write(|db| {
                let new = NewIdentity {
                    email: "news@example.com".into(),
                    display_name: None,
                    username: "news".into(),
                    smtp: ServerConfig {
                        host: "smtp.example.com".into(),
                        port: 465,
                        security: Security::Tls,
                    },
                };
                let own = db.identities().insert(account, &new, "key:news", None)?;
                let own = own.expect("the account");
                assert!(own.own_login);
                db.conn
                    .execute("UPDATE outbox SET identity_id = ?1", [own.id.0])?;
                db.outbox().postpone(id, 1000, "rejected")?;
                Ok(own.id)
            })
            .unwrap();
        assert_eq!(bring_forward(account), 0, "an identity's own login");
        // Until that login is given another password.
        let bring_forward_identity = |identity| {
            store
                .write(|db| db.outbox().bring_forward_identity(identity, 100))
                .unwrap()
        };
        assert_eq!(bring_forward_identity(IdentityId(own.0 + 1)), 0);
        assert_eq!(bring_forward_identity(own), 1);
        assert_eq!(bring_forward_identity(own), 0, "due already");

        // Sent, then saved to Sent with the account's login all the same.
        store
            .write(|db| {
                let outbox = db.outbox();
                outbox.begin_send(id)?;
                outbox.mark_accepted(id, 100)?;
                outbox.begin_save(id)?;
                outbox.save_later(id, 1000, "sign in again")
            })
            .unwrap();
        assert_eq!(bring_forward(account), 1, "a save to Sent");
    }

    #[test]
    fn a_send_with_an_unknown_outcome_isnt_brought_forward() {
        let (store, account, _, id) = setup();
        store
            .write(|db| {
                db.outbox().begin_send(id)?;
                db.outbox().mark_unknown(id, None)?;
                // It has no time of its own: given one, it still isn't the account's.
                Ok(db
                    .conn
                    .execute("UPDATE outbox SET next_attempt_at = 1000", [])?)
            })
            .unwrap();
        let brought = store
            .write(|db| db.outbox().bring_forward_account(account, 100))
            .unwrap();
        assert_eq!(brought, 0);
    }

    #[test]
    fn failures_and_user_decisions() {
        let (store, account, draft, id) = setup();
        store.write(|db| db.outbox().begin_send(id)).unwrap();
        assert!(
            store
                .write(|db| db.outbox().requeue(id, 40, "421 busy"))
                .unwrap()
        );
        assert_eq!(status(&store, id), Some((OutboxStatus::Queued, 1)));
        assert!(
            store
                .read(|db| db.outbox().accounts_due(39))
                .unwrap()
                .is_empty()
        );

        store.write(|db| db.outbox().begin_send(id)).unwrap();
        assert!(
            store
                .write(|db| db.outbox().fail(id, "550 no such user"))
                .unwrap()
        );
        assert_eq!(status(&store, id), Some((OutboxStatus::Failed, 2)));
        assert!(
            store
                .read(|db| db.outbox().next_attempt_at())
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            store.write(|db| db.mark_outbox_sent(id, 41)),
            Err(Error::Conflict(_))
        ));

        let retried = store
            .write(|db| db.outbox().retry(id, 41))
            .unwrap()
            .unwrap();
        assert_eq!(
            (retried.status, retried.attempts, retried.next_attempt_at),
            (OutboxStatus::Queued, 0, Some(41))
        );

        // Lost the connection after the final dot.
        store.write(|db| db.outbox().begin_send(id)).unwrap();
        store
            .write(|db| db.outbox().mark_unknown(id, None))
            .unwrap();
        for status in [OutboxStatus::Queued, OutboxStatus::Accepted] {
            assert!(
                store
                    .read(|db| db.outbox().pending(account, status, None))
                    .unwrap()
                    .is_empty(),
                "never retried on its own"
            );
        }
        store
            .write(|db| db.outbox().mark_unknown(id, Some("connection closed")))
            .unwrap();
        let (sent, _) = store
            .write(|db| db.mark_outbox_sent(id, 43))
            .unwrap()
            .unwrap();
        assert_eq!(
            (sent.status, sent.next_attempt_at),
            (OutboxStatus::Accepted, Some(43))
        );

        // Saving keeps its attempt count across a retry, so it still checks Sent first.
        store.write(|db| db.outbox().begin_save(id)).unwrap();
        store
            .write(|db| db.outbox().save_later(id, 99, "BYE"))
            .unwrap();
        let retried = store
            .write(|db| db.outbox().retry(id, 44))
            .unwrap()
            .unwrap();
        // Marked sent counts as tried once, and this was the attempt after.
        assert_eq!(
            (retried.status, retried.attempts),
            (OutboxStatus::Accepted, 2)
        );

        // Giving up on saving: the message went out, so the draft goes too.
        store.write(|db| db.cancel_outbox(id)).unwrap().unwrap();
        assert_eq!(status(&store, id), None);
        assert!(store.read(|db| db.drafts().get(draft)).unwrap().is_none());
        assert!(store.write(|db| db.cancel_outbox(id)).unwrap().is_none());
    }

    #[test]
    fn interrupted_sends_go_back_to_the_queue() {
        let (store, account, _, id) = setup();
        store.write(|db| db.outbox().begin_send(id)).unwrap();
        let other = AccountId(account.0 + 1);
        assert_eq!(
            store
                .write(|db| db.outbox().recover_interrupted(Some(other), 20))
                .unwrap(),
            0,
            "another account's"
        );
        assert_eq!(
            store
                .write(|db| db.outbox().recover_interrupted(Some(account), 20))
                .unwrap(),
            1
        );
        assert_eq!(status(&store, id), Some((OutboxStatus::Queued, 1)));

        // Past the point where the server may have accepted it, it stays unknown.
        store.write(|db| db.outbox().begin_send(id)).unwrap();
        store
            .write(|db| db.outbox().mark_unknown(id, None))
            .unwrap();
        assert_eq!(
            store
                .write(|db| db.outbox().recover_interrupted(None, 30))
                .unwrap(),
            0
        );
        assert_eq!(status(&store, id), Some((OutboxStatus::Unknown, 2)));
    }

    #[test]
    fn removing_the_account_removes_its_outbox() {
        let (store, account, _, id) = setup();
        store.write(|db| db.accounts().delete(account)).unwrap();
        assert_eq!(status(&store, id), None);
        assert!(store.read(|db| db.outbox().list(None)).unwrap().is_empty());
    }
}
