use catmail_types::{
    AccountId, BlobHash, DraftId, IdentityId, MessageId, OutboxEntry, OutboxId, OutboxStatus,
};
use rusqlite::{Connection, OptionalExtension, Row, named_params, params};

use crate::columns::{json, parse_text, to_json};
use crate::{Error, Result};

const COLUMNS: &str =
    "id, account_id, identity_id, draft_id, subject, recipients_json, message_id_hdr, status,
    attempts, next_attempt_at, scheduled_at, last_error, created_at";

/// An entry to queue in the outbox; its raw message is already stored in the blob store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewOutboxEntry {
    pub account: AccountId,
    /// Source draft for this entry. Queueing fails if the draft changed since `revision`
    /// or is already queued. The message is sent using the draft's identity.
    pub draft: DraftId,
    pub revision: i64,
    pub raw: BlobHash,
    /// `Message-ID` header value without angle brackets.
    pub message_id: String,
    pub subject: String,
    pub envelope_from: String,
    pub recipients: Vec<String>,
    /// When the user scheduled the send for later; `None` sends as soon as possible.
    pub scheduled_at: Option<i64>,
}

/// Data needed for an SMTP send or IMAP `APPEND` to Sent.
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
        let scheduled = entry.scheduled_at.filter(|at| *at > now);
        let next = scheduled.unwrap_or(now);
        self.conn
            .prepare_cached(
                "INSERT INTO outbox (account_id, identity_id, draft_id, raw_blob_hash,
                                     message_id_hdr, subject, envelope_from, recipients_json,
                                     next_attempt_at, created_at, scheduled_at)
                 VALUES (:account, (SELECT identity_id FROM drafts WHERE id = :draft), :draft,
                         :raw, :message_id, :subject, :from, :recipients, :next, :now,
                         :scheduled)",
            )?
            .execute(named_params! {
                ":account": entry.account.0,
                ":draft": entry.draft.0,
                ":raw": entry.raw.as_str(),
                ":message_id": entry.message_id,
                ":subject": entry.subject,
                ":from": entry.envelope_from,
                ":recipients": to_json(&entry.recipients),
                ":next": next,
                ":now": now,
                ":scheduled": scheduled,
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

    /// Lists outbox entries oldest first (for all accounts if `account` is `None`).
    pub fn list(&self, account: Option<AccountId>) -> Result<Vec<OutboxEntry>> {
        let sql =
            format!("SELECT {COLUMNS} FROM outbox WHERE ?1 IS NULL OR account_id = ?1 ORDER BY id");
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map([account.map(|a| a.0)], from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Lists entries of `account` in `status` (`queued` or `accepted`), oldest first, paired
    /// with each entry's sending identity. When `now` is `Some`, returns only due entries.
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

    /// Resets retry timestamps beyond `now + max_wait` back to `now`. This prevents entries
    /// scheduled before the system clock jumped backward from stalling until the clock catches
    /// up. Returns the number of updated entries.
    pub fn bring_forward(&self, now: i64, max_wait: i64) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE outbox SET next_attempt_at = ?1
             WHERE status IN ('queued', 'accepted') AND scheduled_at IS NULL
               AND next_attempt_at > ?1 + ?2",
            [now, max_wait],
        )?)
    }

    /// Resets retry timestamps for `account` entries that authenticate with the account's
    /// credentials (saves to Sent and sends for identities without their own password) after
    /// the user signs back in. Entries with an `unknown` outcome still wait for manual
    /// decision. Returns the number of updated entries.
    pub fn bring_forward_account(&self, account: AccountId, now: i64) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE outbox SET next_attempt_at = ?2
             WHERE account_id = ?1 AND next_attempt_at > ?2 AND scheduled_at IS NULL
               AND (status = 'accepted'
                    OR status = 'queued'
                       AND identity_id IN (SELECT id FROM identities
                                           WHERE account_id = ?1 AND secret_key IS NULL))",
            (account.0, now),
        )?)
    }

    /// Resets retry timestamps for `identity`'s queued sends after the user updates its
    /// separate password. Returns the number of updated entries.
    pub fn bring_forward_identity(&self, identity: IdentityId, now: i64) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE outbox SET next_attempt_at = ?2
             WHERE identity_id = ?1 AND status = 'queued' AND scheduled_at IS NULL
               AND next_attempt_at > ?2",
            (identity.0, now),
        )?)
    }

    /// Returns the earliest timestamp at which an automatic retry is due.
    pub fn next_attempt_at(&self) -> Result<Option<i64>> {
        Ok(self.conn.query_row(
            "SELECT min(next_attempt_at) FROM outbox WHERE status IN ('queued', 'accepted')",
            [],
            |r| r.get(0),
        )?)
    }

    /// Marks a queued entry as `sending` and increments `attempts` before starting the send.
    /// Returns `None` if the entry is no longer `queued`.
    pub fn begin_send(&self, id: OutboxId) -> Result<Option<OutboxJob>> {
        self.begin(id, OutboxStatus::Queued, OutboxStatus::Sending)
    }

    /// Increments `attempts` on an `accepted` entry before saving it to Sent. Returns `None`
    /// if the entry is no longer `accepted`.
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

    /// Marks an entry `unknown` right before sending the final SMTP dot, when the server may
    /// accept it at any moment and automatic resending must stop. Called again with the error
    /// message if no response arrives.
    pub fn mark_unknown(&self, id: OutboxId, error: Option<&str>) -> Result<bool> {
        self.transition(
            id,
            &[OutboxStatus::Sending, OutboxStatus::Unknown],
            OutboxStatus::Unknown,
            None,
            error,
        )
    }

    /// Marks a `sending` or `unknown` entry as `accepted` so saving to Sent runs next.
    /// Returns the replied-to message ID if this was a reply to a still-existing message, or
    /// `None` if the entry was not actively sending.
    pub(crate) fn mark_accepted(
        &self,
        id: OutboxId,
        now: i64,
    ) -> Result<Option<Option<MessageId>>> {
        let updated = self.conn.execute(
            "UPDATE outbox SET status = 'accepted', attempts = 0, next_attempt_at = ?2,
                               scheduled_at = NULL, last_error = NULL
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

    /// Requeues an entry after a temporary failure before acceptance, scheduling `next`.
    pub fn requeue(&self, id: OutboxId, next: i64, error: &str) -> Result<bool> {
        self.transition(
            id,
            &[OutboxStatus::Sending, OutboxStatus::Unknown],
            OutboxStatus::Queued,
            Some(next),
            Some(error),
        )
    }

    /// Delays a queued entry without incrementing `attempts` when an earlier send could not
    /// reach the server.
    pub fn postpone(&self, id: OutboxId, next: i64, error: &str) -> Result<bool> {
        self.transition(
            id,
            &[OutboxStatus::Queued],
            OutboxStatus::Queued,
            Some(next),
            Some(error),
        )
    }

    /// Marks an entry `failed` after a permanent server refusal or exhausted retries.
    pub fn fail(&self, id: OutboxId, error: &str) -> Result<bool> {
        self.transition(
            id,
            &[OutboxStatus::Sending, OutboxStatus::Unknown],
            OutboxStatus::Failed,
            None,
            Some(error),
        )
    }

    /// Schedules the next attempt to save an `accepted` entry to Sent at `next`.
    pub fn save_later(&self, id: OutboxId, next: i64, error: &str) -> Result<bool> {
        self.transition(
            id,
            &[OutboxStatus::Accepted],
            OutboxStatus::Accepted,
            Some(next),
            Some(error),
        )
    }

    /// Marks an `accepted` entry `unsaved` after repeated `APPEND` failures so the user decides.
    pub fn give_up_saving(&self, id: OutboxId, error: &str) -> Result<bool> {
        self.transition(
            id,
            &[OutboxStatus::Accepted],
            OutboxStatus::Unsaved,
            None,
            Some(error),
        )
    }

    /// Deletes a sent-and-saved entry and returns its draft ID, or `None` if the entry was
    /// already cancelled.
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

    /// Requeues entries left in `sending` (for `account`, or all accounts if `None`). Because
    /// entries switch to `unknown` before the final dot, interrupted `sending` entries were
    /// discarded by the server and can retry safely. Call only at startup or under the
    /// account's send permit.
    pub fn recover_interrupted(&self, account: Option<AccountId>, now: i64) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE outbox SET status = 'queued', next_attempt_at = ?1, scheduled_at = NULL
             WHERE status = 'sending' AND (?2 IS NULL OR account_id = ?2)",
            params![now, account.map(|a| a.0)],
        )?)
    }

    /// Marks unsent entries in a restored backup as `unknown` with `why` as the error,
    /// because the original machine likely sent them after the backup was taken.
    ///
    /// The user can then retry, mark sent, or cancel them just like an entry whose send
    /// outcome was lost. Entries already `accepted` or `unsaved` only need a Sent copy, so
    /// their `attempts` count is set to at least 1 so the next save checks Sent first before
    /// uploading. Returns the number of entries withheld.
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

    /// Schedules an immediate user-requested retry for an entry (`queued` for `failed` or
    /// `unknown`, which risks duplicate delivery, or `accepted` to retry saving to Sent).
    pub fn retry(&self, id: OutboxId, now: i64) -> Result<Option<OutboxEntry>> {
        let Some(entry) = self.get(id)? else {
            return Ok(None);
        };
        let Some(to) = entry.status.retry_to() else {
            return Err(conflict(id, entry.status, "retried"));
        };
        self.conn.execute(
            // Keep `attempts` for saves to Sent so retries still check Sent before uploading.
            "UPDATE outbox SET status = ?2, next_attempt_at = ?3, scheduled_at = NULL,
                               attempts = CASE WHEN ?2 = 'accepted' THEN attempts ELSE 0 END
             WHERE id = ?1",
            params![id.0, to.as_str(), now],
        )?;
        self.get(id)
    }

    /// Marks an `unknown` entry as sent after user confirmation so it will be saved to Sent
    /// like [`mark_accepted`](Self::mark_accepted). Returns `None` if missing.
    pub(crate) fn mark_sent(&self, id: OutboxId, now: i64) -> Result<Option<Option<MessageId>>> {
        let Some(entry) = self.get(id)? else {
            return Ok(None);
        };
        if !entry.status.can_mark_sent() {
            return Err(conflict(id, entry.status, "marked sent"));
        }
        let original = self.mark_accepted(id, now)?.flatten();
        // Mark `attempts = 1` because this message was sent outside this session (for example,
        // an answered send whose reply was lost, or a send from another machine before backup),
        // so saving checks Sent before uploading.
        self.conn
            .execute("UPDATE outbox SET attempts = 1 WHERE id = ?1", [id.0])?;
        Ok(Some(original))
    }

    /// Returns `true` if `id` is `queued` or `failed`, so [`cancel`](Self::cancel) can
    /// remove it without waiting for an active send. Because [`begin_send`](Self::begin_send)
    /// transitions `queued` entries atomically, no send permit is needed.
    pub(crate) fn withdrawable(&self, id: OutboxId) -> Result<bool> {
        Ok(self.get(id)?.is_some_and(|entry| {
            matches!(entry.status, OutboxStatus::Queued | OutboxStatus::Failed)
        }))
    }

    /// Removes an outbox entry. Entries that never went out return their draft for editing;
    /// entries that already went out return their draft ID so the caller deletes it and stops
    /// saving to Sent. Actively sending entries cannot be cancelled.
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
            "UPDATE outbox SET status = :to, next_attempt_at = :next, last_error = :error,
                               scheduled_at = CASE
                                   WHEN :to = 'queued' AND :error IS NOT NULL THEN NULL
                                   ELSE scheduled_at
                               END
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
        scheduled_at: row.get("scheduled_at")?,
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

    /// Creates a store, an account, and a queued draft in the outbox.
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
                        scheduled_at: None,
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
        // The user decides, just like after a send with an unknown outcome.
        assert!(entry.status.can_mark_sent() && entry.status.can_cancel());

        // Entries already accepted by the server only need a Sent copy, which the backed-up
        // machine may have saved; setting `attempts` to at least 1 ensures saving checks Sent first.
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

        // The same applies when the user confirms a withheld entry arrived.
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

        // Saving to Sent fails once, then succeeds.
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
    fn scheduled_sends_wait_for_their_time_and_ignore_clock_fixes() {
        let store = test_util::store();
        let account = test_util::account(&store, "a@example.com");
        let content = DraftContent {
            subject: "later".into(),
            to: vec![Address {
                name: None,
                email: "b@example.com".into(),
            }],
            ..Default::default()
        };
        let id = store
            .write(|db| {
                let draft = db.drafts().insert(account, None, &content, None, 2)?;
                db.outbox().queue(
                    &NewOutboxEntry {
                        account,
                        draft,
                        revision: 0,
                        raw: hash('b'),
                        message_id: "later@example.com".into(),
                        subject: "later".into(),
                        envelope_from: "a@example.com".into(),
                        recipients: vec!["b@example.com".into()],
                        scheduled_at: Some(1000),
                    },
                    10,
                )
            })
            .unwrap();
        let entry = store.read(|db| db.outbox().get(id)).unwrap().unwrap();
        assert_eq!(entry.scheduled_at, Some(1000));
        assert_eq!(entry.next_attempt_at, Some(1000));
        let pending = |now| {
            store
                .read(|db| {
                    db.outbox()
                        .pending(account, OutboxStatus::Queued, Some(now))
                })
                .unwrap()
                .into_iter()
                .map(|(id, _)| id)
                .collect::<Vec<_>>()
        };
        assert_eq!(pending(999), []);
        assert_eq!(pending(1000), [id]);
        assert_eq!(store.read(|db| db.outbox().accounts_due(999)).unwrap(), []);
        // Neither clock fixes nor re-authentication pull a scheduled send forward.
        assert_eq!(
            store.write(|db| db.outbox().bring_forward(10, 60)).unwrap(),
            0
        );
        assert_eq!(
            store
                .write(|db| db.outbox().bring_forward_account(account, 10))
                .unwrap(),
            0
        );
        assert_eq!(
            store
                .write(|db| db.outbox().bring_forward_identity(entry.identity, 10))
                .unwrap(),
            0
        );
        // A failed attempt that returns to the queue becomes an ordinary retry.
        store.write(|db| db.outbox().begin_send(id)).unwrap();
        assert!(
            store
                .write(|db| db.outbox().requeue(id, 20, "421 busy"))
                .unwrap()
        );
        let entry = store.read(|db| db.outbox().get(id)).unwrap().unwrap();
        assert_eq!(entry.scheduled_at, None);
        assert_eq!(entry.next_attempt_at, Some(20));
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
        // The clock jumped back: a 60s wait set at t=100 could never end at t=1000.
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

        // Entry sent with its own identity login, which was not re-authenticated.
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
        // Bring forward once that identity receives a new password.
        let bring_forward_identity = |identity| {
            store
                .write(|db| db.outbox().bring_forward_identity(identity, 100))
                .unwrap()
        };
        assert_eq!(bring_forward_identity(IdentityId(own.0 + 1)), 0);
        assert_eq!(bring_forward_identity(own), 1);
        assert_eq!(bring_forward_identity(own), 0, "due already");

        // An accepted entry still saves to Sent using the account's login.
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
                // Unknown entries have no retry timestamp; even if given one, they never move forward.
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

        // Connection dropped after sending the final dot.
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

        // Saving keeps its attempt count across retries so it still checks Sent first.
        store.write(|db| db.outbox().begin_save(id)).unwrap();
        store
            .write(|db| db.outbox().save_later(id, 99, "BYE"))
            .unwrap();
        let retried = store
            .write(|db| db.outbox().retry(id, 44))
            .unwrap()
            .unwrap();
        // Marking sent counts as attempt 1, and this was the second attempt.
        assert_eq!(
            (retried.status, retried.attempts),
            (OutboxStatus::Accepted, 2)
        );

        // Giving up on saving deletes the draft because the message already went out.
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

        // Entries past the final dot stay `unknown`.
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
