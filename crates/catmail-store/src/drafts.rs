use catmail_types::{
    AccountId, Address, BlobHash, Draft, DraftAttachment, DraftAttachmentId, DraftBody,
    DraftContent, DraftId, DraftSummary, Folder, FolderId, FolderRole, Identity, IdentityId,
    MessageId, OutboxId, Quote,
};
use std::collections::HashSet;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OptionalExtension, Row, named_params, params};

use crate::columns::{id_list, json, parse_text, size_limit, to_id_list, to_json};
use crate::folders::Folders;
use crate::identities::Identities;
use crate::{Error, Result};

/// Matches a draft (`d`) whose copy on the server is as the draft is: the one uploaded of
/// this revision, or the message of the Drafts folder it was taken from and hasn't changed
/// since (see the `draft_originals` schema).
macro_rules! on_server {
    () => {
        "(d.remote_revision IS d.revision
          OR EXISTS (SELECT 1 FROM draft_originals t
                     WHERE t.draft_id = d.id AND t.revision = d.revision))"
    };
}

/// Columns read for [`DraftSummary`], joining `drafts` (`d`) with `outbox` (`o`).
const SUMMARY_COLUMNS: &str = concat!(
    "d.id, d.account_id, d.reply_to_message_id, d.in_reply_to,
    d.references_hdr, d.identity_id, d.subject, d.to_json, d.cc_json, d.bcc_json,
    d.body_text, d.body_html IS NOT NULL AS formatted, d.quote_head,
    d.quote_text, d.revision, d.updated_at, ",
    on_server!(),
    " AS on_server, d.upload_error, o.id AS outbox_id"
);

/// Columns read for [`Draft`]: summary columns plus full HTML content.
const COLUMNS: &str = concat!(
    "d.id, d.account_id, d.reply_to_message_id, d.in_reply_to, d.references_hdr,
    d.identity_id, d.subject, d.to_json, d.cc_json, d.bcc_json, d.body_text, d.body_html,
    d.quote_head, d.quote_text, d.quote_html, d.revision,
    d.updated_at, ",
    on_server!(),
    " AS on_server, d.upload_error, o.id AS outbox_id"
);

/// Drafts whose server copy is missing or stale and that are eligible for upload (not in
/// `outbox`, without an unsettled `draft_uploads` row, and changed since they were taken
/// from a message of the Drafts folder, if they were). When [`UploadDue`] (`?2`, `?3`) is
/// provided, skips drafts whose failed revision is still in backoff.
const STALE: &str = concat!(
    "SELECT d.id FROM drafts d
     WHERE d.account_id = ?1 AND NOT ",
    on_server!(),
    "
       AND NOT EXISTS (SELECT 1 FROM outbox o WHERE o.draft_id = d.id)
       AND NOT EXISTS (SELECT 1 FROM draft_uploads u WHERE u.draft_id = d.id)
       AND (?2 IS NULL OR d.upload_failed_revision IS NOT d.revision
            OR d.upload_retry_at <= ?2 OR d.upload_retry_at > ?2 + ?3)"
);

/// Clears a draft's upload failure state (`upload_failures` and `upload_retry_at` only
/// apply when `upload_failed_revision` matches).
const UPLOAD_OK: &str = "upload_error = NULL, upload_failed_revision = NULL";

/// Matches reply drafts (`true` when replying to a message or `Message-ID`), which can
/// only be sent from their original account.
const REPLY: &str = "d.reply_to_message_id IS NOT NULL OR d.in_reply_to IS NOT NULL";

/// Clears all server-copy tracking columns on a draft together.
const NO_COPY: &str = "remote_folder_id = NULL, remote_uidvalidity = NULL, remote_uid = NULL,
    remote_message_id = NULL, remote_revision = NULL";

/// SMTP `SIZE` limit and IMAP `APPENDLIMIT` for a draft's identity and account.
type SizeLimits = (Option<u64>, Option<u64>);

/// Controls when a refused draft's backoff expires.
///
/// Expires at `now`, or immediately if `upload_retry_at` exceeds `now + max_wait` (the
/// maximum backoff duration), which happens when the system clock jumps backward. Uses
/// wall-clock timestamps because backoffs outlive the process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UploadDue {
    pub now: i64,
    pub max_wait: i64,
}

/// Threading metadata preserved for a reply or an imported draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftReply {
    /// The local message being answered, when the reply was made in catmail.
    pub message: Option<MessageId>,
    /// `Message-ID` headers without angle brackets.
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
}

/// An attachment being added to a draft, with content already stored in the blob store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewDraftAttachment {
    pub blob: BlobHash,
    pub filename: String,
    pub mime_type: String,
    pub size: u64,
    /// `Content-ID` for an inline image in the draft's HTML ([`DraftAttachment::content_id`]).
    pub content_id: Option<String>,
}

/// Pending upload of a draft to the Drafts folder (see the `draft_uploads` schema).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftUpload {
    pub id: i64,
    pub account: AccountId,
    pub folder: FolderId,
    pub remote_name: String,
    /// `Message-ID` of the uploaded message without angle brackets.
    pub message_id: String,
    pub revision: i64,
}

/// Server copies a settled upload leaves to be deleted (see [`Drafts::uploaded`]).
#[derive(Debug, Default)]
pub(crate) struct Superseded {
    /// `(folder, uidvalidity, uid)` of each copy.
    pub copies: Vec<(FolderId, u32, u32)>,
    /// `Message-ID`s no draft's current copy has.
    pub message_ids: Vec<String>,
}

/// What a message asked to be edited as a draft is (see [`Drafts::source`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftSource {
    /// A draft was taken from it before.
    Taken(DraftId),
    /// A draft another client left in this account's Drafts folder (on Gmail, under the
    /// Drafts label), with no draft here yet.
    FromElsewhere(AccountId),
}

/// A message of the Drafts folder a draft was taken from that is to be let go of (see
/// [`Drafts::originals_due`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftOriginal {
    pub message: MessageId,
    pub account: AccountId,
    pub copy: OriginalCopy,
}

/// Where the Drafts folder has a [`DraftOriginal`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OriginalCopy {
    /// Not in the Drafts folder any more (moved or unlabelled elsewhere): nothing to delete.
    Left,
    /// The message's own location.
    Stored,
    /// On Gmail the message is stored in `All Mail` and Drafts is a label: the copy to
    /// delete is the one of the label's mailbox `folder`, found there by `gm_msgid`.
    Labelled {
        folder: FolderId,
        remote_name: String,
        gm_msgid: u64,
    },
}

/// Draft snapshot prepared for building and sending a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftSnapshot {
    pub draft: Draft,
    /// Expected revision; queueing fails if the draft changed since this snapshot.
    pub revision: i64,
    /// Attachment blob hashes in `draft.attachments` order.
    pub blobs: Vec<BlobHash>,
}

/// Matches a message (`m`) the Drafts folder `:folder` lists: stored there, or on Gmail
/// under that label.
macro_rules! in_drafts {
    () => {
        "(m.folder_id = :folder
          OR EXISTS (SELECT 1 FROM message_labels
                     WHERE message_id = m.id AND folder_id = :folder))"
    };
}

/// See [`Drafts::copies`]. `CROSS JOIN` looks each `Message-ID` up in `messages`: without
/// statistics SQLite would rather read every message of the account.
const COPIES: &str = concat!(
    "SELECT m.id FROM drafts d
     JOIN folders f ON f.id = d.remote_folder_id AND f.uidvalidity = d.remote_uidvalidity
     JOIN messages m ON m.folder_id = f.id AND m.uid = d.remote_uid
     WHERE d.account_id = :account AND d.remote_folder_id = :folder
     UNION
     SELECT m.id FROM (
         SELECT remote_message_id AS message_id_hdr FROM drafts
         WHERE account_id = :account AND remote_folder_id = :folder AND :label
         UNION
         SELECT message_id_hdr FROM draft_uploads
         WHERE account_id = :account AND folder_id = :folder
     ) copy
     CROSS JOIN messages m
         ON m.account_id = :account AND m.message_id_hdr = copy.message_id_hdr
     WHERE m.folder_id = :folder
        OR (m.folder_id IN all_mail
            AND EXISTS (SELECT 1 FROM message_labels
                        WHERE message_id = m.id AND folder_id = :folder))
     UNION
     SELECT m.id FROM draft_originals t JOIN messages m ON m.id = t.message_id
     WHERE t.account_id = :account AND ",
    in_drafts!()
);

pub struct Drafts<'c> {
    conn: &'c Connection,
}

impl<'c> Drafts<'c> {
    /// Returns the recipients of the `limit` drafts changed last, latest first and with repeats.
    pub fn address_book(&self, limit: u32) -> Result<Vec<Address>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT to_json, cc_json, bcc_json FROM drafts
             ORDER BY updated_at DESC, id DESC LIMIT ?1",
        )?;
        let mut rows = stmt.query([limit])?;
        let mut found = Vec::new();
        while let Some(row) = rows.next()? {
            for column in ["to_json", "cc_json", "bcc_json"] {
                found.extend(json::<Vec<Address>>(row, column)?);
            }
        }
        Ok(found)
    }

    pub(crate) fn new(conn: &'c Connection) -> Self {
        Self { conn }
    }

    /// Inserts a new draft sent as `identity` (or the account's default if `None`). Both
    /// `identity` and any replied-to message must belong to `account`.
    pub fn insert(
        &self,
        account: AccountId,
        identity: Option<IdentityId>,
        content: &DraftContent,
        reply: Option<&DraftReply>,
        now: i64,
    ) -> Result<DraftId> {
        if let Some(reply) = reply
            && let Some(message) = reply.message
        {
            let owner: Option<i64> = self
                .conn
                .query_row(
                    "SELECT account_id FROM messages WHERE id = ?1",
                    [message.0],
                    |r| r.get(0),
                )
                .optional()?;
            if owner.is_some_and(|owner| owner != account.0) {
                return Err(Error::Conflict(format!(
                    "message {message} belongs to another account"
                )));
            }
        }
        let identity = Identities::new(self.conn).resolve(account, identity)?;
        let quote = content.quote.as_ref();
        self.conn
            .prepare_cached(
                "INSERT INTO drafts (account_id, reply_to_message_id, in_reply_to, references_hdr,
                                     identity_id, subject, to_json, cc_json, bcc_json, body_text,
                                     body_html, quote_head, quote_text, quote_html,
                                     updated_at)
                 VALUES (:account, (SELECT id FROM messages WHERE id = :reply), :in_reply_to,
                         :references, :identity, :subject, :to, :cc, :bcc, :text, :html,
                         :quote_head, :quote_text, :quote_html, :now)",
            )?
            .execute(named_params! {
                ":account": account.0,
                ":identity": identity.0,
                ":reply": reply.and_then(|r| r.message).map(|m| m.0),
                ":in_reply_to": reply.and_then(|r| r.in_reply_to.as_deref()),
                ":references": reply.and_then(|r| to_id_list(&r.references)),
                ":subject": content.subject,
                ":to": to_json(&content.to),
                ":cc": to_json(&content.cc),
                ":bcc": to_json(&content.bcc),
                ":text": content.body.text,
                ":html": content.body.html,
                ":quote_head": quote.map(|q| to_json(&q.head)),
                ":quote_text": quote.map(|q| &q.text),
                ":quote_html": quote.and_then(|q| q.html.as_deref()),
                ":now": now,
            })?;
        Ok(DraftId(self.conn.last_insert_rowid()))
    }

    pub fn account_of(&self, id: DraftId) -> Result<Option<AccountId>> {
        Ok(self
            .conn
            .prepare_cached("SELECT account_id FROM drafts WHERE id = ?1")?
            .query_row([id.0], |r| Ok(AccountId(r.get(0)?)))
            .optional()?)
    }

    pub fn get(&self, id: DraftId) -> Result<Option<Draft>> {
        Ok(self.snapshot(id)?.map(|s| s.draft))
    }

    /// Lists editable drafts for `account` (or every account if `None`), most recently updated
    /// first, omitting full HTML bodies. Drafts being sent live in the outbox instead.
    pub fn list(&self, account: Option<AccountId>) -> Result<Vec<DraftSummary>> {
        let sql = format!(
            "SELECT {SUMMARY_COLUMNS} FROM drafts d LEFT JOIN outbox o ON o.draft_id = d.id
             WHERE (?1 IS NULL OR d.account_id = ?1) AND o.id IS NULL
             ORDER BY d.updated_at DESC, d.id DESC"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map([account.map(|a| a.0)], summary_from_row)?;
        let mut drafts = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        for draft in &mut drafts {
            draft.attachments = self
                .attachments(draft.id)?
                .into_iter()
                .map(|a| a.0)
                .collect();
        }
        Ok(drafts)
    }

    /// Lists identities that may send draft `id`: all identities across accounts, or only the
    /// draft's account for replies (see [`update`](Self::update)), grouped by account with
    /// defaults first. Returns empty if `id` does not exist.
    pub fn senders(&self, id: DraftId) -> Result<Vec<Identity>> {
        let draft: Option<(i64, bool)> = self
            .conn
            .query_row(
                &format!("SELECT d.account_id, {REPLY} FROM drafts d WHERE d.id = ?1"),
                [id.0],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let identities = Identities::new(self.conn);
        match draft {
            None => Ok(Vec::new()),
            Some((account, true)) => identities.list(AccountId(account)),
            Some((_, false)) => identities.all(),
        }
    }

    /// Counts editable drafts returned by [`list`](Self::list) without loading their rows.
    pub fn count(&self, account: AccountId) -> Result<usize> {
        let n: i64 = self
            .conn
            .prepare_cached(
                "SELECT COUNT(*) FROM drafts d LEFT JOIN outbox o ON o.draft_id = d.id
             WHERE d.account_id = ?1 AND o.id IS NULL",
            )?
            .query_row([account.0], |row| row.get(0))?;
        Ok(n as usize)
    }

    /// Returns the messages `folder` (the account's Drafts folder) lists that are copies of
    /// local drafts, including those being sent and those only waiting to be deleted, and
    /// the messages drafts were taken from.
    ///
    /// A draft's copy is told by its location, so a version another client saved under the
    /// same `Message-ID` isn't taken for it. On Gmail the location is a UID of the Drafts
    /// label while the message is stored in `All Mail`, and an unsettled upload has no known
    /// location: those are told by the `Message-ID`, which every upload gets anew.
    pub fn copies(&self, folder: &Folder) -> Result<HashSet<MessageId>> {
        let mut stmt = self.conn.prepare_cached(COPIES)?;
        let rows = stmt.query_map(
            named_params! {
                ":account": folder.account_id.0,
                ":folder": folder.id.0,
                ":label": folder.is_label(),
            },
            |r| Ok(MessageId(r.get(0)?)),
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Counts the messages in `folder` (the account's Drafts folder) that aren't
    /// [`copies`](Self::copies) of local drafts: those written in other clients.
    pub fn count_from_elsewhere(&self, folder: &Folder) -> Result<usize> {
        Ok((folder.total_count as usize).saturating_sub(self.copies(folder)?.len()))
    }

    pub fn snapshot(&self, id: DraftId) -> Result<Option<DraftSnapshot>> {
        let sql = format!(
            "SELECT {COLUMNS} FROM drafts d LEFT JOIN outbox o ON o.draft_id = d.id
             WHERE d.id = ?1"
        );
        let found = self
            .conn
            .prepare_cached(&sql)?
            .query_row([id.0], |row| Ok((from_row(row)?, row.get("revision")?)))
            .optional()?;
        let Some((mut draft, revision)) = found else {
            return Ok(None);
        };
        let (attachments, blobs) = self.attachments(id)?.into_iter().unzip();
        draft.attachments = attachments;
        Ok(Some(DraftSnapshot {
            draft,
            revision,
            blobs,
        }))
    }

    /// Updates draft `id`'s content and sending identity, returning its previous account or
    /// `None` if missing. Choosing an identity from another account moves non-reply drafts
    /// there (`move_to`); if the identity was deleted in the meantime, keeps the draft's
    /// current identity.
    pub fn update(
        &self,
        id: DraftId,
        identity: IdentityId,
        content: &DraftContent,
        now: i64,
    ) -> Result<Option<AccountId>> {
        let Some(account) = self.editable(id)? else {
            return Ok(None);
        };
        let identity = match Identities::new(self.conn).account_of(identity)? {
            Some(owner) if owner == account => Some(identity),
            Some(owner) => {
                self.move_to(id, owner, identity)?;
                Some(identity)
            }
            // Identity was deleted concurrently (IDs are never reused), so `Db::delete_identity`
            // already reassigned this draft to the account's default.
            None => None,
        };
        let quote = content.quote.as_ref();
        self.conn
            .prepare_cached(
                "UPDATE drafts SET identity_id = coalesce(:identity, identity_id),
                                   subject = :subject, to_json = :to,
                                   cc_json = :cc, bcc_json = :bcc, body_text = :text,
                                   body_html = :html, quote_head = :quote_head,
                                   quote_text = :quote_text,
                                   quote_html = :quote_html, revision = revision + 1,
                                   updated_at = :now
                 WHERE id = :id",
            )?
            .execute(named_params! {
                ":id": id.0,
                ":identity": identity.map(|i| i.0),
                ":subject": content.subject,
                ":to": to_json(&content.to),
                ":cc": to_json(&content.cc),
                ":bcc": to_json(&content.bcc),
                ":text": content.body.text,
                ":html": content.body.html,
                ":quote_head": quote.map(|q| to_json(&q.head)),
                ":quote_text": quote.map(|q| &q.text),
                ":quote_html": quote.and_then(|q| q.html.as_deref()),
                ":now": now,
            })?;
        Ok(Some(account))
    }

    /// Returns the draft taken from `message`, if there is one still.
    pub fn taken_from(&self, message: MessageId) -> Result<Option<DraftId>> {
        let draft: Option<Option<i64>> = self
            .conn
            .prepare_cached("SELECT draft_id FROM draft_originals WHERE message_id = ?1")?
            .query_row([message.0], |r| r.get(0))
            .optional()?;
        Ok(draft.flatten().map(DraftId))
    }

    /// Returns the message draft `id` was taken from, while the draft is as it was taken:
    /// what the message holds and a draft can't (a recipient that isn't written out) is
    /// then still part of what the user is writing.
    pub fn unchanged_original(&self, id: DraftId) -> Result<Option<MessageId>> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT t.message_id FROM draft_originals t
                 JOIN drafts d ON d.id = t.draft_id AND d.revision = t.revision
                 WHERE t.draft_id = ?1",
            )?
            .query_row([id.0], |r| r.get(0))
            .optional()?
            .map(MessageId))
    }

    /// Tells what `message` is to a draft made of it: the one it has, or a draft another
    /// client left in its account's Drafts folder. Fails for any other message: one that
    /// isn't in the Drafts folder, a copy of a draft made here, or one whose draft is being
    /// sent or deleted.
    pub fn source(&self, message: MessageId) -> Result<DraftSource> {
        if let Some(draft) = self.taken_from(message)? {
            return Ok(DraftSource::Taken(draft));
        }
        let account: Option<i64> = self
            .conn
            .prepare_cached("SELECT account_id FROM messages WHERE id = ?1")?
            .query_row([message.0], |r| r.get(0))
            .optional()?;
        let Some(account) = account.map(AccountId) else {
            return Err(Error::MessageNotFound(message));
        };
        let folders = Folders::new(self.conn);
        let drafts = match folders.by_role(account, FolderRole::Drafts)? {
            Some((folder, _)) if self.in_drafts(message, folder)? => folders.get(folder)?,
            _ => None,
        };
        let Some(drafts) = drafts else {
            return Err(Error::Invalid(
                "only messages in the Drafts folder can be edited".into(),
            ));
        };
        if self.copies(&drafts)?.contains(&message) {
            return Err(Error::Conflict(
                "this draft already has a local copy in catmail".into(),
            ));
        }
        Ok(DraftSource::FromElsewhere(account))
    }

    fn in_drafts(&self, message: MessageId, folder: FolderId) -> Result<bool> {
        Ok(self
            .conn
            .prepare_cached(concat!(
                "SELECT ",
                in_drafts!(),
                " FROM messages m WHERE m.id = :message"
            ))?
            .query_row(
                named_params! { ":message": message.0, ":folder": folder.0 },
                |r| r.get(0),
            )?)
    }

    /// Records that draft `id`, as it is now, was taken from `message`, a draft another
    /// client left in its account's Drafts folder ([`source`](Self::source)): the message
    /// is its copy on the server until the draft changes, and is deleted once a change has
    /// been uploaded (see the `draft_originals` schema).
    pub fn adopt(&self, id: DraftId, message: MessageId) -> Result<()> {
        let DraftSource::FromElsewhere(account) = self.source(message)? else {
            return Err(Error::Conflict(format!(
                "message {message} has a draft already"
            )));
        };
        let taken = self
            .conn
            .prepare_cached(
                "INSERT INTO draft_originals (message_id, account_id, draft_id, revision)
                 SELECT ?2, d.account_id, d.id, d.revision FROM drafts d
                 WHERE d.id = ?1 AND d.account_id = ?3",
            )?
            .execute(params![id.0, message.0, account.0])?;
        if taken == 0 {
            return Err(Error::Conflict(format!(
                "message {message} isn't one of draft {id}'s account"
            )));
        }
        Ok(())
    }

    /// Returns the messages drafts of `account` were taken from that are to be let go of:
    /// the draft has a copy of its own by now, or is gone (deleted after a change, sent,
    /// moved to another account), or the message has left the Drafts folder.
    pub fn originals_due(&self, account: AccountId) -> Result<Vec<DraftOriginal>> {
        let drafts = Folders::new(self.conn).by_role(account, FolderRole::Drafts)?;
        let folder = drafts.as_ref().map(|(folder, _)| folder.0);
        let mut stmt = self.conn.prepare_cached(concat!(
            "SELECT t.message_id, m.folder_id IS :folder, m.gm_msgid, coalesce(",
            in_drafts!(),
            ", 0), d.id IS NULL OR d.remote_revision IS NOT NULL
             FROM draft_originals t
             JOIN messages m ON m.id = t.message_id
             LEFT JOIN drafts d ON d.id = t.draft_id
             WHERE t.account_id = :account ORDER BY t.message_id"
        ))?;
        let mut rows = stmt.query(named_params! { ":account": account.0, ":folder": folder })?;
        let mut due = Vec::new();
        while let Some(row) = rows.next()? {
            let (stored, labelled): (bool, bool) = (row.get(1)?, row.get(3)?);
            // Stored as the bits of the unsigned value, like `messages.gm_msgid`.
            let gm_msgid = row.get::<_, Option<i64>>(2)?.map(|bits| bits as u64);
            let copy = match (&drafts, gm_msgid) {
                (Some(_), _) if stored => OriginalCopy::Stored,
                (Some((folder, remote_name)), Some(gm_msgid)) if labelled => {
                    OriginalCopy::Labelled {
                        folder: *folder,
                        remote_name: remote_name.clone(),
                        gm_msgid,
                    }
                }
                _ => OriginalCopy::Left,
            };
            if row.get(4)? || copy == OriginalCopy::Left {
                due.push(DraftOriginal {
                    message: MessageId(row.get(0)?),
                    account,
                    copy,
                });
            }
        }
        Ok(due)
    }

    /// Lets go of `message`, which a draft was taken from, without deleting it. Returns
    /// `false` if no draft holds it (any more).
    pub(crate) fn let_go(&self, message: MessageId) -> Result<bool> {
        let gone = self
            .conn
            .prepare_cached("DELETE FROM draft_originals WHERE message_id = ?1")?
            .execute([message.0])?;
        Ok(gone > 0)
    }

    /// Moves draft `id` to `account` and `identity`. Orphans the old server copy, any
    /// unsettled upload and the message the draft was taken from so the next upload pass
    /// deletes them, resets copy and failure tracking so the new account uploads a fresh
    /// copy, and rejects replies.
    fn move_to(&self, id: DraftId, account: AccountId, identity: IdentityId) -> Result<()> {
        let reply: bool = self.conn.query_row(
            &format!("SELECT {REPLY} FROM drafts d WHERE d.id = ?1"),
            [id.0],
            |r| r.get(0),
        )?;
        if reply {
            return Err(Error::Invalid(format!(
                "draft {id} is a reply: it is sent from the account of the message it answers"
            )));
        }
        self.orphan_copy(id)?;
        for table in ["draft_uploads", "draft_originals"] {
            self.conn.execute(
                &format!("UPDATE {table} SET draft_id = NULL WHERE draft_id = ?1"),
                [id.0],
            )?;
        }
        self.conn.execute(
            &format!(
                "UPDATE drafts SET account_id = ?2, identity_id = ?3, {NO_COPY}, {UPLOAD_OK}
                 WHERE id = ?1"
            ),
            params![id.0, account.0, identity.0],
        )?;
        Ok(())
    }

    /// Deletes editable draft `id`; the next upload pass deletes its server copy. A draft
    /// taken from a message of the Drafts folder and not changed since only lets go of that
    /// message, which is a draft of another client again: the server is as it was before
    /// the draft was opened. Returns `false` if `id` does not exist.
    pub fn delete(&self, id: DraftId) -> Result<bool> {
        if self.editable(id)?.is_none() {
            return Ok(false);
        }
        self.conn
            .prepare_cached(
                "DELETE FROM draft_originals
                 WHERE draft_id = ?1 AND revision = (SELECT revision FROM drafts WHERE id = ?1)",
            )?
            .execute([id.0])?;
        self.remove(id)?;
        Ok(true)
    }

    /// Deletes draft `id` regardless of editability, scheduling its server copy (any
    /// unsettled uploads, and the message it was taken from) for deletion on the next upload
    /// pass.
    pub(crate) fn remove(&self, id: DraftId) -> Result<()> {
        self.orphan_copy(id)?;
        self.conn
            .execute("DELETE FROM drafts WHERE id = ?1", [id.0])?;
        Ok(())
    }

    /// Queues the draft's server copy for `Message-ID` deletion on the next upload pass. Uses
    /// `Message-ID` instead of UID because `Drafts` may have switched `UIDVALIDITY` before a
    /// sync observed it.
    fn orphan_copy(&self, id: DraftId) -> Result<()> {
        self.conn
            .prepare_cached(
                "INSERT INTO draft_uploads (account_id, draft_id, folder_id, message_id_hdr,
                                            revision)
                 SELECT account_id, NULL, remote_folder_id, remote_message_id, remote_revision
                 FROM drafts WHERE id = ?1 AND remote_folder_id IS NOT NULL",
            )?
            .execute([id.0])?;
        Ok(())
    }

    /// Returns `true` if `account` has unsettled uploads, messages drafts were taken from to
    /// let go of ([`originals_due`](Self::originals_due)), or stale drafts eligible under
    /// `due` when `account` has a Drafts folder.
    pub fn need_upload(&self, account: AccountId, due: Option<UploadDue>) -> Result<bool> {
        let (unsettled, originals, stale): (bool, bool, bool) = self
            .conn
            .prepare_cached(&format!(
                "SELECT EXISTS (SELECT 1 FROM draft_uploads WHERE account_id = ?1),
                        EXISTS (SELECT 1 FROM draft_originals WHERE account_id = ?1),
                        EXISTS ({STALE})"
            ))?
            .query_row(due_params(account, due), |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
        // Few accounts have a draft taken from a message: only they look at which are due.
        Ok(unsettled
            || originals && !self.originals_due(account)?.is_empty()
            || stale
                && Folders::new(self.conn)
                    .by_role(account, FolderRole::Drafts)?
                    .is_some())
    }

    /// Returns draft IDs for `account` that need uploading (missing or stale server copy, not
    /// in outbox, no unsettled upload), ordered oldest update first. When `due` is `Some`,
    /// skips failed revisions still in backoff.
    pub fn stale(&self, account: AccountId, due: Option<UploadDue>) -> Result<Vec<DraftId>> {
        let mut stmt = self
            .conn
            .prepare_cached(&format!("{STALE} ORDER BY d.updated_at, d.id"))?;
        let rows = stmt.query_map(due_params(account, due), |r| Ok(DraftId(r.get(0)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Lists unsettled uploads for `account`, oldest first.
    pub fn uploads(&self, account: AccountId) -> Result<Vec<DraftUpload>> {
        let mut stmt = self
            .conn
            .prepare_cached(&format!("{UPLOADS} WHERE u.account_id = ?1 ORDER BY u.id"))?;
        let rows = stmt.query_map([account.0], upload_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Records a pending upload for `revision` of `draft` before sending `APPEND`. Returns
    /// `None` if `draft` was deleted, modified, queued in outbox, or moved to another account
    /// (checked via `folder`'s account).
    pub fn begin_upload(
        &self,
        draft: DraftId,
        revision: i64,
        (folder, remote_name): (FolderId, &str),
        message_id: &str,
    ) -> Result<Option<DraftUpload>> {
        Ok(self
            .conn
            .prepare_cached(
                "INSERT INTO draft_uploads (account_id, draft_id, folder_id, message_id_hdr,
                                            revision)
                 SELECT d.account_id, d.id, ?3, ?4, d.revision FROM drafts d
                 WHERE d.id = ?1 AND d.revision = ?2
                   AND d.account_id = (SELECT account_id FROM folders WHERE id = ?3)
                   AND NOT EXISTS (SELECT 1 FROM outbox o WHERE o.draft_id = d.id)
                 RETURNING id, account_id",
            )?
            .query_row(params![draft.0, revision, folder.0, message_id], |r| {
                Ok(DraftUpload {
                    id: r.get(0)?,
                    account: AccountId(r.get(1)?),
                    folder,
                    remote_name: remote_name.to_owned(),
                    message_id: message_id.to_owned(),
                    revision,
                })
            })
            .optional()?)
    }

    /// Settles an upload after `APPEND` using `uids` found under `uidvalidity` by
    /// `Message-ID` (empty if `APPEND` did not succeed).
    ///
    /// Keeps the highest UID as the draft's server copy and returns all other UIDs (plus any
    /// replaced copy in the same `UIDVALIDITY`) for deletion.
    /// If the replaced copy was from another generation, queues it for `Message-ID` cleanup
    /// via [`orphan_copy`](Self::orphan_copy). If the draft was deleted or already has a newer
    /// copy, returns all `uids` for deletion.
    pub(crate) fn uploaded(
        &self,
        upload: &DraftUpload,
        uidvalidity: u32,
        uids: &[u32],
    ) -> Result<Superseded> {
        let draft = self.end_upload(upload)?;
        let mut delete: Vec<(FolderId, u32, u32)> = uids
            .iter()
            .map(|&uid| (upload.folder, uidvalidity, uid))
            .collect();
        delete.sort_unstable();
        // Read the draft's current server copy and revision if the draft still exists.
        let current = match draft {
            Some(draft) => self
                .conn
                .query_row(
                    "SELECT remote_folder_id, remote_uidvalidity, remote_uid, remote_revision,
                            remote_message_id
                     FROM drafts WHERE id = ?1",
                    [draft.0],
                    |r| {
                        let copy = match r.get::<_, Option<i64>>(0)? {
                            Some(folder) => {
                                let at = (FolderId(folder), r.get(1)?, r.get(2)?);
                                Some((at, r.get::<_, String>(4)?))
                            }
                            None => None,
                        };
                        Ok((draft, copy, r.get::<_, Option<i64>>(3)?))
                    },
                )
                .optional()?,
            None => None,
        };
        let mut message_ids = Vec::new();
        if let Some((draft, copy, revision)) = current
            && revision.is_none_or(|r| r <= upload.revision)
            && let Some((_, _, uid)) = delete.pop()
        {
            match copy {
                Some((at, message_id)) if at.0 == upload.folder && at.1 == uidvalidity => {
                    delete.push(at);
                    message_ids.push(message_id);
                }
                Some(_) => self.orphan_copy(draft)?,
                None => {}
            }
            self.conn
                .prepare_cached(&format!(
                    "UPDATE drafts SET remote_folder_id = ?2, remote_uidvalidity = ?3,
                                       remote_uid = ?4, remote_message_id = ?5,
                                       remote_revision = ?6, {UPLOAD_OK}
                     WHERE id = ?1"
                ))?
                .execute(params![
                    draft.0,
                    upload.folder.0,
                    uidvalidity,
                    uid,
                    upload.message_id,
                    upload.revision
                ])?;
        } else if !uids.is_empty() {
            message_ids.push(upload.message_id.clone());
        }
        Ok(Superseded {
            copies: delete,
            message_ids,
        })
    }

    /// Drops server-copy tracking in `folder` for generations other than `keep` (`None`
    /// clears the folder), because old UIDs are invalid. When `keep` is `Some`, the copies are
    /// located again ([`find_copies_again`](Self::find_copies_again)).
    pub(crate) fn end_generation(&self, folder: FolderId, keep: Option<u32>) -> Result<()> {
        match keep {
            Some(_) => self.find_copies_again(folder, keep),
            None => self.forget_copies(folder, None),
        }
    }

    /// Converts server copies in `folder` for generations other than `keep` (`None` converts
    /// all) into `draft_uploads` rows, which locate them by `Message-ID` and re-bind.
    pub(crate) fn find_copies_again(&self, folder: FolderId, keep: Option<u32>) -> Result<()> {
        self.conn.execute(
            "INSERT INTO draft_uploads (account_id, draft_id, folder_id, message_id_hdr,
                                        revision)
             SELECT account_id, id, remote_folder_id, remote_message_id, remote_revision
             FROM drafts WHERE remote_folder_id = ?1 AND remote_uidvalidity IS NOT ?2
             ORDER BY id",
            params![folder.0, keep],
        )?;
        self.forget_copies(folder, keep)
    }

    fn forget_copies(&self, folder: FolderId, keep: Option<u32>) -> Result<()> {
        self.conn.execute(
            &format!(
                "UPDATE drafts SET {NO_COPY}
                 WHERE remote_folder_id = ?1 AND remote_uidvalidity IS NOT ?2"
            ),
            params![folder.0, keep],
        )?;
        Ok(())
    }

    /// Records a server refusal for `upload` and delegates backoff tracking to
    /// [`upload_failed`](Self::upload_failed).
    pub fn upload_refused(
        &self,
        upload: &DraftUpload,
        error: &str,
        retry_at: impl FnOnce(u32) -> i64,
    ) -> Result<()> {
        match self.end_upload(upload)? {
            Some(draft) => self.upload_failed(draft, upload.revision, error, retry_at),
            None => Ok(()),
        }
    }

    /// Removes `upload` from `draft_uploads` and returns its `DraftId`, or `None` if the draft
    /// was deleted, sent, or moved to another account.
    fn end_upload(&self, upload: &DraftUpload) -> Result<Option<DraftId>> {
        let draft: Option<Option<i64>> = self
            .conn
            .query_row(
                "DELETE FROM draft_uploads WHERE id = ?1 RETURNING draft_id",
                [upload.id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(draft.flatten().map(DraftId))
    }

    /// Records an upload failure for `revision`, resetting `upload_failures` to 1 when the
    /// revision changes and scheduling `upload_retry_at`. Any edit clears the backoff.
    pub fn upload_failed(
        &self,
        draft: DraftId,
        revision: i64,
        error: &str,
        retry_at: impl FnOnce(u32) -> i64,
    ) -> Result<()> {
        let failures: Option<u32> = self
            .conn
            .query_row(
                "UPDATE drafts SET upload_error = ?2,
                     upload_failures = CASE WHEN upload_failed_revision IS ?3
                                            THEN upload_failures + 1 ELSE 1 END,
                     upload_failed_revision = ?3
                 WHERE id = ?1 RETURNING upload_failures",
                params![draft.0, error, revision],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(failures) = failures {
            self.conn.execute(
                "UPDATE drafts SET upload_retry_at = ?2 WHERE id = ?1",
                params![draft.0, retry_at(failures)],
            )?;
        }
        Ok(())
    }

    /// Attaches a blob to draft `id`, returning `None` if `id` does not exist.
    pub fn add_attachment(
        &self,
        draft: DraftId,
        attachment: &NewDraftAttachment,
        now: i64,
    ) -> Result<Option<DraftAttachment>> {
        if self.editable(draft)?.is_none() {
            return Ok(None);
        }
        self.conn.execute(
            "INSERT INTO draft_attachments (draft_id, blob_hash, filename, mime_type, size,
                                            content_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                draft.0,
                attachment.blob.as_str(),
                attachment.filename,
                attachment.mime_type,
                attachment.size as i64,
                attachment.content_id,
            ],
        )?;
        let id = DraftAttachmentId(self.conn.last_insert_rowid());
        self.touch(draft, now)?;
        Ok(Some(DraftAttachment {
            id,
            filename: attachment.filename.clone(),
            mime_type: attachment.mime_type.clone(),
            size: attachment.size,
            content_id: attachment.content_id.clone(),
        }))
    }

    /// Returns the SMTP `SIZE` and IMAP `APPENDLIMIT` for draft `draft`'s identity and
    /// account, or `None` if `draft` does not exist.
    pub fn size_limits(&self, draft: DraftId) -> Result<Option<SizeLimits>> {
        let identity: Option<i64> = self
            .conn
            .query_row(
                "SELECT identity_id FROM drafts WHERE id = ?1",
                [draft.0],
                |r| r.get(0),
            )
            .optional()?;
        identity
            .map(|identity| self.identity_size_limits(IdentityId(identity)))
            .transpose()
    }

    /// Resolves `identity` (or `account`'s default when `None`) and returns `(identity,
    /// size_limits)` for a new draft, failing if `identity` is invalid.
    pub fn new_size_limits(
        &self,
        account: AccountId,
        identity: Option<IdentityId>,
    ) -> Result<(IdentityId, SizeLimits)> {
        let identity = Identities::new(self.conn).resolve(account, identity)?;
        Ok((identity, self.identity_size_limits(identity)?))
    }

    /// Queries SMTP `SIZE` and IMAP `APPENDLIMIT` for `identity` and its account.
    fn identity_size_limits(&self, identity: IdentityId) -> Result<SizeLimits> {
        Ok(self.conn.query_row(
            "SELECT i.smtp_max_size, a.imap_append_limit FROM identities i
             JOIN accounts a ON a.id = i.account_id
             WHERE i.id = ?1",
            [identity.0],
            |r| Ok((size_limit(r, 0)?, size_limit(r, 1)?)),
        )?)
    }

    /// Returns total attachment size in bytes for `draft` (`0` if missing).
    pub fn attachments_size(&self, draft: DraftId) -> Result<u64> {
        let size: i64 = self.conn.query_row(
            "SELECT COALESCE(SUM(size), 0) FROM draft_attachments WHERE draft_id = ?1",
            [draft.0],
            |r| r.get(0),
        )?;
        Ok(size as u64)
    }

    /// Returns `(content_id, blob_hash)` pairs for inline images in `draft` and its quote.
    pub fn images(&self, draft: DraftId) -> Result<Vec<(String, BlobHash)>> {
        Ok(self
            .attachments(draft)?
            .into_iter()
            .filter_map(|(a, blob)| Some((a.content_id?, blob)))
            .collect())
    }

    /// Removes inline image attachments from `draft` whose `content_id` is not in `shown`,
    /// returning `true` if any were deleted.
    pub fn remove_images(&self, draft: DraftId, shown: &HashSet<String>, now: i64) -> Result<bool> {
        let mut removed = false;
        for (id, _) in self.images(draft)? {
            if !shown.contains(&id) {
                self.conn.execute(
                    "DELETE FROM draft_attachments WHERE draft_id = ?1 AND content_id = ?2",
                    params![draft.0, id],
                )?;
                removed = true;
            }
        }
        if removed {
            self.touch(draft, now)?;
        }
        Ok(removed)
    }

    /// Removes attachment `id` from its draft and returns the `DraftId`, or `None` if missing.
    pub fn remove_attachment(&self, id: DraftAttachmentId, now: i64) -> Result<Option<DraftId>> {
        let draft: Option<i64> = self
            .conn
            .query_row(
                "SELECT draft_id FROM draft_attachments WHERE id = ?1",
                [id.0],
                |r| r.get(0),
            )
            .optional()?;
        let Some(draft) = draft.map(DraftId) else {
            return Ok(None);
        };
        self.editable(draft)?;
        self.conn
            .execute("DELETE FROM draft_attachments WHERE id = ?1", [id.0])?;
        self.touch(draft, now)?;
        Ok(Some(draft))
    }

    /// Returns the draft's `AccountId`, `None` if missing, or `Error::Conflict` if queued in
    /// the outbox.
    pub fn editable(&self, id: DraftId) -> Result<Option<AccountId>> {
        let found: Option<(i64, Option<i64>)> = self
            .conn
            .query_row(
                "SELECT d.account_id, o.id FROM drafts d LEFT JOIN outbox o ON o.draft_id = d.id
                 WHERE d.id = ?1",
                [id.0],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        match found {
            None => Ok(None),
            Some((account, None)) => Ok(Some(AccountId(account))),
            Some((_, Some(outbox))) => Err(Error::Conflict(format!(
                "draft {id} is in the outbox (entry {outbox}); cancel the send to edit it"
            ))),
        }
    }

    /// Reassigns all drafts from `from` to `to`, bumping their revisions so the next upload
    /// updates the sender address. Returns the number of drafts updated.
    pub(crate) fn reassign_identity(
        &self,
        from: IdentityId,
        to: IdentityId,
        now: i64,
    ) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE drafts SET identity_id = ?2, revision = revision + 1, updated_at = ?3
             WHERE identity_id = ?1",
            params![from.0, to.0, now],
        )?)
    }

    /// Bumps revisions on all drafts using `identity` to trigger re-uploading without changing
    /// `updated_at`. Returns the number of drafts updated.
    pub(crate) fn reupload_identity(&self, identity: IdentityId) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE drafts SET revision = revision + 1 WHERE identity_id = ?1",
            [identity.0],
        )?)
    }

    fn touch(&self, id: DraftId, now: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE drafts SET revision = revision + 1, updated_at = ?2 WHERE id = ?1",
            params![id.0, now],
        )?;
        Ok(())
    }

    fn attachments(&self, draft: DraftId) -> Result<Vec<(DraftAttachment, BlobHash)>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, filename, mime_type, size, content_id, blob_hash FROM draft_attachments
             WHERE draft_id = ?1 ORDER BY id",
        )?;
        let rows = stmt.query_map([draft.0], |r| {
            Ok((
                DraftAttachment {
                    id: DraftAttachmentId(r.get("id")?),
                    filename: r.get("filename")?,
                    mime_type: r.get("mime_type")?,
                    size: r.get::<_, i64>("size")? as u64,
                    content_id: r.get("content_id")?,
                },
                parse_text(r, "blob_hash")?,
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

const UPLOADS: &str = "SELECT u.id, u.account_id, u.folder_id, f.remote_name,
        u.message_id_hdr, u.revision
     FROM draft_uploads u JOIN folders f ON f.id = u.folder_id";

fn upload_from_row(r: &Row<'_>) -> rusqlite::Result<DraftUpload> {
    Ok(DraftUpload {
        id: r.get(0)?,
        account: AccountId(r.get(1)?),
        folder: FolderId(r.get(2)?),
        remote_name: r.get(3)?,
        message_id: r.get(4)?,
        revision: r.get(5)?,
    })
}

/// Parses the quote columns of a draft row using pre-fetched `html`, if present.
fn quote(row: &Row<'_>, html: Option<String>) -> rusqlite::Result<Option<Quote>> {
    if row.get_ref("quote_head")? == ValueRef::Null {
        return Ok(None);
    }
    Ok(Some(Quote {
        head: json(row, "quote_head")?,
        text: row.get("quote_text")?,
        html,
    }))
}

/// Builds a [`DraftSummary`] without attachments.
fn summary_from_row(row: &Row<'_>) -> rusqlite::Result<DraftSummary> {
    Ok(DraftSummary {
        id: DraftId(row.get("id")?),
        account_id: AccountId(row.get("account_id")?),
        identity: IdentityId(row.get("identity_id")?),
        subject: row.get("subject")?,
        to: json(row, "to_json")?,
        cc: json(row, "cc_json")?,
        bcc: json(row, "bcc_json")?,
        text: row.get("body_text")?,
        formatted: row.get("formatted")?,
        quote: quote(row, None)?.as_ref().map(Quote::as_text),
        attachments: Vec::new(),
        reply_to: row
            .get::<_, Option<i64>>("reply_to_message_id")?
            .map(MessageId),
        in_reply_to: row.get("in_reply_to")?,
        references: id_list(row, "references_hdr")?,
        outbox: row.get::<_, Option<i64>>("outbox_id")?.map(OutboxId),
        on_server: row.get("on_server")?,
        upload_error: row.get("upload_error")?,
        updated_at: row.get("updated_at")?,
    })
}

/// Builds a [`Draft`] without attachments.
fn from_row(row: &Row<'_>) -> rusqlite::Result<Draft> {
    Ok(Draft {
        id: DraftId(row.get("id")?),
        account_id: AccountId(row.get("account_id")?),
        identity: IdentityId(row.get("identity_id")?),
        content: DraftContent {
            subject: row.get("subject")?,
            to: json(row, "to_json")?,
            cc: json(row, "cc_json")?,
            bcc: json(row, "bcc_json")?,
            body: DraftBody {
                text: row.get("body_text")?,
                html: row.get("body_html")?,
            },
            quote: quote(row, row.get("quote_html")?)?,
        },
        attachments: Vec::new(),
        reply_to: row
            .get::<_, Option<i64>>("reply_to_message_id")?
            .map(MessageId),
        in_reply_to: row.get("in_reply_to")?,
        references: id_list(row, "references_hdr")?,
        outbox: row.get::<_, Option<i64>>("outbox_id")?.map(OutboxId),
        on_server: row.get("on_server")?,
        upload_error: row.get("upload_error")?,
        updated_at: row.get("updated_at")?,
    })
}

/// Binds [`STALE`] parameters `(account, now, max_wait)`.
fn due_params(account: AccountId, due: Option<UploadDue>) -> [Option<i64>; 3] {
    [Some(account.0), due.map(|d| d.now), due.map(|d| d.max_wait)]
}

#[cfg(test)]
mod tests {
    use catmail_types::{Address, Attribution, FlagState, ForwardField, OutboxStatus, QuoteHead};

    use super::*;
    use crate::folders::RemoteFolder;
    use crate::messages::NewMessage;
    use crate::ops::ReplayKind;
    use crate::outbox::NewOutboxEntry;
    use crate::test_util::{self, TestStore};
    use crate::touched::Touched;
    use crate::{Db, Store};

    /// Counting the drafts of other clients runs on every sidebar reload, so it must not read
    /// the whole mailbox to find the copies.
    #[test]
    fn copies_are_looked_up_in_an_index() {
        test_util::store()
            .read(|db| {
                let mut stmt = db.conn.prepare(&format!("EXPLAIN QUERY PLAN {COPIES}"))?;
                for i in 1..=stmt.parameter_count() {
                    stmt.raw_bind_parameter(i, 1)?;
                }
                let mut rows = stmt.raw_query();
                let mut lookups = Vec::new();
                while let Some(row) = rows.next()? {
                    let detail: String = row.get(3)?;
                    if detail.contains(" m ") {
                        lookups.push(detail);
                    }
                }
                assert_eq!(lookups.len(), 3, "{lookups:?}");
                assert!(
                    lookups[0].contains("(folder_id=? AND uid=?)"),
                    "{lookups:?}"
                );
                assert!(
                    lookups[1].contains("(account_id=? AND message_id_hdr=?)"),
                    "{lookups:?}"
                );
                // The messages drafts were taken from, each by its row.
                assert!(lookups[2].contains("(rowid=?)"), "{lookups:?}");
                Ok(())
            })
            .unwrap();
    }

    fn content(subject: &str) -> DraftContent {
        DraftContent {
            subject: subject.into(),
            to: vec![Address {
                name: Some("张三".into()),
                email: "zhang@example.com".into(),
            }],
            bcc: vec![Address {
                name: None,
                email: "secret@example.com".into(),
            }],
            body: DraftBody::plain("你好"),
            ..Default::default()
        }
    }

    /// Updates a draft's content while preserving its sending identity.
    fn edit(db: &Db<'_>, id: DraftId, content: &DraftContent, now: i64) -> Result<bool> {
        let identity = db.drafts().get(id)?.map_or(IdentityId(0), |d| d.identity);
        Ok(db.drafts().update(id, identity, content, now)?.is_some())
    }

    fn hash(c: char) -> BlobHash {
        BlobHash::parse(&c.to_string().repeat(64)).unwrap()
    }

    fn attachment(name: &str) -> NewDraftAttachment {
        NewDraftAttachment {
            blob: hash('a'),
            filename: name.into(),
            mime_type: "application/pdf".into(),
            size: 3,
            content_id: None,
        }
    }

    fn queue(store: &Store, account: AccountId, draft: DraftId) -> Result<catmail_types::OutboxId> {
        store.write(|db| {
            let revision = db.drafts().snapshot(draft)?.unwrap().revision;
            db.outbox().queue(
                &NewOutboxEntry {
                    account,
                    draft,
                    revision,
                    raw: hash('b'),
                    message_id: "m@example.com".into(),
                    subject: "s".into(),
                    envelope_from: "a@example.com".into(),
                    recipients: vec!["zhang@example.com".into()],
                },
                10,
            )
        })
    }

    #[test]
    fn lifecycle() {
        let store = test_util::store();
        let account = test_util::account(&store, "a@example.com");
        let id = store
            .write(|db| db.drafts().insert(account, None, &content("one"), None, 1))
            .unwrap();
        let older = store
            .write(|db| db.drafts().insert(account, None, &content("two"), None, 0))
            .unwrap();

        let draft = store.read(|db| db.drafts().get(id)).unwrap().unwrap();
        let default = store
            .read(|db| db.identities().default_of(account))
            .unwrap();
        assert_eq!(Some(draft.identity), default, "the account's default");
        assert_eq!(draft.content, content("one"));
        assert_eq!(
            (draft.reply_to, draft.outbox, draft.updated_at),
            (None, None, 1)
        );

        assert!(
            store
                .write(|db| edit(db, id, &content("one, edited"), 5))
                .unwrap()
        );
        let pdf = store
            .write(|db| db.drafts().add_attachment(id, &attachment("报告.pdf"), 6))
            .unwrap()
            .unwrap();
        let snapshot = store.read(|db| db.drafts().snapshot(id)).unwrap().unwrap();
        assert_eq!(snapshot.revision, 2, "every change bumps the revision");
        assert_eq!(snapshot.draft.content.subject, "one, edited");
        assert_eq!(snapshot.draft.attachments, std::slice::from_ref(&pdf));
        assert_eq!(snapshot.blobs, [hash('a')]);
        assert_eq!(
            store.read(|db| db.blob_references()).unwrap(),
            [hash('a')].into()
        );

        let ids: Vec<_> = store
            .read(|db| db.drafts().list(Some(account)))
            .unwrap()
            .into_iter()
            .map(|d| (d.id, d.attachments.len()))
            .collect();
        assert_eq!(ids, [(id, 1), (older, 0)], "most recently changed first");

        assert_eq!(
            store
                .write(|db| db.drafts().remove_attachment(pdf.id, 7))
                .unwrap(),
            Some(id)
        );
        assert_eq!(
            store
                .write(|db| db.drafts().remove_attachment(pdf.id, 7))
                .unwrap(),
            None
        );
        assert!(store.write(|db| db.drafts().delete(id)).unwrap());
        assert!(!store.write(|db| db.drafts().delete(id)).unwrap());
        assert!(!store.write(|db| edit(db, id, &content("gone"), 8)).unwrap());
        assert!(
            store
                .write(|db| db.drafts().add_attachment(id, &attachment("x"), 8))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn the_quote_is_kept_and_taken_out() {
        let store = test_util::store();
        let account = test_util::account(&store, "a@example.com");
        let quoted = DraftContent {
            body: DraftBody {
                text: "好的".into(),
                html: Some("<p><b>好的</b></p>".into()),
            },
            quote: Some(Quote {
                head: QuoteHead::Reply(Attribution {
                    from: Some("张三 <zhang@example.com>".into()),
                    date: Some("2026-11-02 09:30".into()),
                }),
                text: "你好".into(),
                html: Some("<style>p{color:red;}</style><p>你好</p>".into()),
            }),
            ..content("Re: hi")
        };
        let id = store
            .write(|db| db.drafts().insert(account, None, &quoted, None, 1))
            .unwrap();
        let get = || store.read(|db| db.drafts().get(id)).unwrap().unwrap();
        assert_eq!(get().content, quoted);
        // Listed without HTML, but identical otherwise.
        let listed = store.read(|db| db.drafts().list(Some(account))).unwrap();
        assert_eq!(listed, [DraftSummary::from(&get())]);
        assert!(listed[0].formatted && listed[0].quote.is_some());
        // Forward quote headers preserve their field order.
        let mut forward = quoted.clone();
        forward.quote.as_mut().unwrap().head = QuoteHead::Forward(vec![
            (ForwardField::From, "张三 <zhang@example.com>".into()),
            (ForwardField::Subject, "hi".into()),
        ]);
        assert!(store.write(|db| edit(db, id, &forward, 2)).unwrap());
        assert_eq!(get().content, forward);
        let mut verbatim = quoted.clone();
        verbatim.quote.as_mut().unwrap().head = QuoteHead::Verbatim;
        assert!(store.write(|db| edit(db, id, &verbatim, 2)).unwrap());
        assert_eq!(get().content, verbatim);
        assert!(
            store
                .write(|db| edit(db, id, &content("Re: hi"), 3))
                .unwrap()
        );
        assert_eq!(get().content.quote, None);
    }

    fn locked<T>(r: Result<T>) -> bool {
        matches!(r, Err(Error::Conflict(_)))
    }

    #[test]
    fn queued_drafts_are_locked() {
        let store = test_util::store();
        let account = test_util::account(&store, "a@example.com");
        let id = store
            .write(|db| db.drafts().insert(account, None, &content("one"), None, 1))
            .unwrap();
        let pdf = store
            .write(|db| db.drafts().add_attachment(id, &attachment("a.pdf"), 1))
            .unwrap()
            .unwrap();
        let outbox = queue(&store, account, id).unwrap();

        assert_eq!(
            store
                .read(|db| db.drafts().get(id))
                .unwrap()
                .unwrap()
                .outbox,
            Some(outbox)
        );
        assert!(
            store
                .read(|db| db.drafts().list(Some(account)))
                .unwrap()
                .is_empty()
        );
        assert_eq!(store.read(|db| db.drafts().count(account)).unwrap(), 0);
        assert!(locked(store.write(|db| edit(db, id, &content("x"), 2))));
        assert!(locked(store.write(|db| db.drafts().delete(id))));
        assert!(locked(store.write(|db| db.drafts().add_attachment(
            id,
            &attachment("b"),
            2
        ))));
        assert!(locked(
            store.write(|db| db.drafts().remove_attachment(pdf.id, 2))
        ));
        assert!(locked(queue(&store, account, id)), "queued once");

        // Cancelling an unsent outbox entry returns the draft for editing.
        let entry = store.write(|db| db.cancel_outbox(outbox)).unwrap().unwrap();
        assert_eq!(entry.status, OutboxStatus::Queued);
        assert_eq!(
            store
                .read(|db| db.drafts().list(Some(account)))
                .unwrap()
                .len(),
            1
        );
        assert_eq!(store.read(|db| db.drafts().count(account)).unwrap(), 1);
        assert!(store.write(|db| edit(db, id, &content("x"), 3)).unwrap());
    }

    #[test]
    fn queueing_needs_the_revision_it_was_built_from() {
        let store = test_util::store();
        let account = test_util::account(&store, "a@example.com");
        let other = test_util::account(&store, "b@example.com");
        let id = store
            .write(|db| db.drafts().insert(account, None, &content("one"), None, 1))
            .unwrap();
        let entry = |account, revision| NewOutboxEntry {
            account,
            draft: id,
            revision,
            raw: hash('b'),
            message_id: "m@example.com".into(),
            subject: "s".into(),
            envelope_from: "a@example.com".into(),
            recipients: vec!["zhang@example.com".into()],
        };
        store.write(|db| edit(db, id, &content("two"), 2)).unwrap();
        for (account, revision) in [(account, 0), (other, 1)] {
            let result = store.write(|db| db.outbox().queue(&entry(account, revision), 3));
            assert!(matches!(result, Err(Error::Conflict(_))), "{result:?}");
        }
        store
            .write(|db| db.outbox().queue(&entry(account, 1), 3))
            .unwrap();
    }

    #[test]
    fn replies_keep_their_threading_headers() {
        let store = test_util::store();
        let account = test_util::account(&store, "a@example.com");
        let other = test_util::account(&store, "b@example.com");
        let message = store
            .write(|db| {
                db.conn.execute_batch(
                    "INSERT INTO folders (id, account_id, remote_name, name) VALUES (9, 1, 'INBOX', 'INBOX');
                     INSERT INTO messages (id, account_id, folder_id, uid) VALUES (42, 1, 9, 1);",
                )?;
                Ok(MessageId(42))
            })
            .unwrap();
        let reply = DraftReply {
            message: Some(message),
            in_reply_to: Some("parent@x".into()),
            references: vec!["root@x".into(), "parent@x".into()],
        };
        let result = store.write(|db| {
            db.drafts()
                .insert(other, None, &content("re"), Some(&reply), 1)
        });
        assert!(matches!(result, Err(Error::Conflict(_))), "{result:?}");

        let id = store
            .write(|db| {
                db.drafts()
                    .insert(account, None, &content("re"), Some(&reply), 1)
            })
            .unwrap();
        let draft = store.read(|db| db.drafts().get(id)).unwrap().unwrap();
        assert_eq!(draft.reply_to, Some(message));
        assert_eq!(draft.in_reply_to.as_deref(), Some("parent@x"));
        assert_eq!(draft.references, ["root@x", "parent@x"]);

        store
            .write(|db| Ok(db.conn.execute("DELETE FROM messages WHERE id = 42", [])?))
            .unwrap();
        let draft = store.read(|db| db.drafts().get(id)).unwrap().unwrap();
        assert_eq!(draft.reply_to, None);
        assert_eq!(draft.references, ["root@x", "parent@x"]);
    }

    /// Creates a store, an account with a `Drafts` folder (`UIDVALIDITY = 7`), and one draft.
    fn with_drafts_folder() -> (TestStore, AccountId, FolderId, DraftId) {
        let store = test_util::store();
        let account = test_util::account(&store, "a@example.com");
        let (folder, draft) = store
            .write(|db| {
                let remote = RemoteFolder {
                    remote_name: "Drafts".into(),
                    name: "Drafts".into(),
                    delimiter: Some('/'),
                    role: Some(FolderRole::Drafts),
                    kind: catmail_types::FolderKind::Location,
                    selectable: true,
                    inferiors: true,
                };
                db.reconcile_folders(account, &[remote])?;
                let folder = db.folders().list(account)?[0].id;
                db.reset_uidvalidity(folder, 7)?;
                Ok((
                    folder,
                    db.drafts()
                        .insert(account, None, &content("one"), None, 1)?,
                ))
            })
            .unwrap();
        (store, account, folder, draft)
    }

    fn begin(store: &Store, draft: DraftId, folder: FolderId, message_id: &str) -> DraftUpload {
        store
            .write(|db| {
                let revision = db.drafts().snapshot(draft)?.unwrap().revision;
                db.drafts()
                    .begin_upload(draft, revision, (folder, "Drafts"), message_id)
            })
            .unwrap()
            .unwrap()
    }

    fn settle(store: &Store, upload: &DraftUpload, uidvalidity: u32, uids: &[u32]) -> Touched {
        store
            .write(|db| db.settle_draft_upload(upload, uidvalidity, uids, 5))
            .unwrap()
    }

    #[test]
    fn a_draft_with_a_copy_on_the_server_goes_with_its_account() {
        let (store, account, folder, draft) = with_drafts_folder();
        settle(&store, &begin(&store, draft, folder, "one@x"), 7, &[3]);
        let key = store.write(|db| db.accounts().delete(account)).unwrap();
        assert!(key.is_some());
        assert_eq!(store.read(|db| db.drafts().snapshot(draft)).unwrap(), None);
    }

    fn deletions(store: &Store, folder: FolderId) -> Vec<u32> {
        store
            .read(|db| db.ops().pending(folder))
            .unwrap()
            .into_iter()
            .filter(|op| op.kind == ReplayKind::Delete)
            .map(|op| op.uid)
            .collect()
    }

    /// Lists unsettled `draft_uploads` rows for `account` oldest first as `(draft_id, message_id)`.
    fn unsettled(store: &Store, account: AccountId) -> Vec<(Option<DraftId>, String)> {
        store
            .read(|db| {
                let mut stmt = db.conn.prepare(
                    "SELECT draft_id, message_id_hdr FROM draft_uploads
                     WHERE account_id = ?1 ORDER BY id",
                )?;
                let rows = stmt.query_map([account.0], |r| {
                    Ok((r.get::<_, Option<i64>>(0)?.map(DraftId), r.get(1)?))
                })?;
                Ok(rows.collect::<rusqlite::Result<_>>()?)
            })
            .unwrap()
    }

    fn get(store: &Store, draft: DraftId) -> Draft {
        store.read(|db| db.drafts().get(draft)).unwrap().unwrap()
    }

    fn stale(store: &Store, account: AccountId) -> (Vec<DraftId>, bool) {
        stale_at(store, account, None)
    }

    /// Returns stale drafts due at `now` with `max_wait = 5000`.
    fn stale_at(store: &Store, account: AccountId, now: Option<i64>) -> (Vec<DraftId>, bool) {
        let due = now.map(|now| UploadDue {
            now,
            max_wait: 5000,
        });
        store
            .read(|db| {
                Ok((
                    db.drafts().stale(account, due)?,
                    db.drafts().need_upload(account, due)?,
                ))
            })
            .unwrap()
    }

    #[test]
    fn uploads_replace_the_copy_on_the_server() {
        let (store, account, folder, draft) = with_drafts_folder();
        assert_eq!(stale(&store, account), (vec![draft], true));
        assert!(!get(&store, draft).on_server);

        let first = begin(&store, draft, folder, "one@x");
        assert_eq!(unsettled(&store, account), [(Some(draft), "one@x".into())]);
        assert_eq!(
            stale(&store, account),
            (vec![], true),
            "settled before uploading again"
        );
        assert!(settle(&store, &first, 7, &[5]).is_empty());
        assert!(get(&store, draft).on_server);
        assert_eq!(stale(&store, account), (vec![], false));
        assert!(deletions(&store, folder).is_empty());

        store
            .write(|db| edit(db, draft, &content("two"), 2))
            .unwrap();
        assert!(!get(&store, draft).on_server);
        assert_eq!(stale(&store, account), (vec![draft], true));
        let second = begin(&store, draft, folder, "two@x");
        // Simulate a concurrent sync storing the first server copy.
        from_elsewhere(&store, account, folder, 5);
        let touched = settle(&store, &second, 7, &[6]);
        assert_eq!(touched.without_ops(), Touched::from([(account, folder)]));
        assert_eq!(store.read(|db| db.messages().count(folder)).unwrap(), 0);
        assert_eq!(deletions(&store, folder), [5], "the copy it replaced");
        assert!(get(&store, draft).on_server);

        // Deleting the draft queues `Message-ID` cleanup because sync may not have seen the
        // current `UIDVALIDITY` yet.
        assert!(store.write(|db| db.drafts().delete(draft)).unwrap());
        assert_eq!(unsettled(&store, account), [(None, "two@x".into())]);
        assert_eq!(deletions(&store, folder), [5]);
    }

    /// Stores a message another client left in `folder` at `uid`.
    fn from_elsewhere(store: &Store, account: AccountId, folder: FolderId, uid: u32) -> MessageId {
        store
            .write(|db| {
                let message = NewMessage {
                    state: FlagState {
                        uid,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                db.messages().upsert(account, folder, &[message])
            })
            .unwrap();
        test_util::message_id(store, folder, uid)
    }

    #[test]
    fn a_draft_taken_from_a_message_isnt_uploaded_until_it_changes() {
        let (store, account, folder, draft) = with_drafts_folder();
        let message = from_elsewhere(&store, account, folder, 3);
        let due = || store.read(|db| db.drafts().originals_due(account)).unwrap();
        let listed = |store: &Store| {
            let folder = store.read(|db| db.folders().get(folder)).unwrap().unwrap();
            store.read(|db| db.drafts().copies(&folder)).unwrap()
        };
        assert!(listed(&store).is_empty());

        store.write(|db| db.drafts().adopt(draft, message)).unwrap();
        let taken = |store: &Store| store.read(|db| db.drafts().taken_from(message)).unwrap();
        assert_eq!(taken(&store), Some(draft));
        assert!(get(&store, draft).on_server, "the message is its copy");
        assert_eq!(stale(&store, account), (vec![], false));
        assert_eq!(listed(&store), [message].into(), "not listed beside it");
        assert!(due().is_empty());
        let unchanged = |store: &Store| {
            store
                .read(|db| db.drafts().unchanged_original(draft))
                .unwrap()
        };
        assert_eq!(unchanged(&store), Some(message));

        // Changed: uploaded like any other, and the message goes once that is settled.
        store
            .write(|db| edit(db, draft, &content("two"), 2))
            .unwrap();
        assert!(!get(&store, draft).on_server);
        assert_eq!(unchanged(&store), None);
        assert_eq!(stale(&store, account), (vec![draft], true));
        assert!(due().is_empty(), "the upload comes first");
        settle(&store, &begin(&store, draft, folder, "two@x"), 7, &[4]);
        let original = DraftOriginal {
            message,
            account,
            copy: OriginalCopy::Stored,
        };
        assert_eq!(due(), std::slice::from_ref(&original));
        assert_eq!(
            stale(&store, account),
            (vec![], true),
            "something to let go of"
        );
        let touched = store
            .write(|db| db.delete_draft_original(&original, None, 6))
            .unwrap();
        assert_eq!(touched.without_ops(), Touched::from([(account, folder)]));
        assert_eq!(deletions(&store, folder), [3]);
        assert_eq!(taken(&store), None);
        assert!(due().is_empty());
        assert_eq!(stale(&store, account), (vec![], false));
        // Asked again, there is nothing left to delete.
        let again = store
            .write(|db| db.delete_draft_original(&original, None, 7))
            .unwrap();
        assert!(again.is_empty());
    }

    /// What is to be let go of is read before the server is asked: a message moved out of
    /// Drafts meanwhile is kept, and so is its move.
    #[test]
    fn an_original_moved_away_meanwhile_is_let_go_of_but_kept() {
        let (store, account, folder, draft) = with_drafts_folder();
        let message = from_elsewhere(&store, account, folder, 3);
        store.write(|db| db.drafts().adopt(draft, message)).unwrap();
        store
            .write(|db| edit(db, draft, &content("two"), 2))
            .unwrap();
        settle(&store, &begin(&store, draft, folder, "two@x"), 7, &[4]);
        let due = store.read(|db| db.drafts().originals_due(account)).unwrap();
        assert_eq!(due[0].copy, OriginalCopy::Stored);

        let archive = store
            .write(|db| {
                let remote = |name: &str, role| RemoteFolder {
                    remote_name: name.into(),
                    name: name.into(),
                    delimiter: Some('/'),
                    role: Some(role),
                    kind: catmail_types::FolderKind::Location,
                    selectable: true,
                    inferiors: true,
                };
                let remotes = [
                    remote("Drafts", FolderRole::Drafts),
                    remote("Archive", FolderRole::Archive),
                ];
                db.reconcile_folders(account, &remotes)?;
                let archive = db.folders().by_role(account, FolderRole::Archive)?;
                let (archive, _) = archive.expect("an archive");
                db.reset_uidvalidity(archive, 3)?;
                db.ops().move_messages(&[message], None, archive, 5)?;
                Ok(archive)
            })
            .unwrap();
        let touched = store
            .write(|db| db.delete_draft_original(&due[0], None, 6))
            .unwrap();
        assert!(touched.is_empty(), "{touched:?}");
        assert_eq!(test_util::count(&store, "draft_originals"), 0);
        assert_eq!(store.read(|db| db.messages().count(archive)).unwrap(), 1);
        assert!(deletions(&store, folder).is_empty(), "still a move");
    }

    #[test]
    fn a_draft_deleted_as_it_was_taken_lets_go_of_the_message() {
        let (store, account, folder, draft) = with_drafts_folder();
        let message = from_elsewhere(&store, account, folder, 3);
        let due = |store: &Store| store.read(|db| db.drafts().originals_due(account)).unwrap();
        store.write(|db| db.drafts().adopt(draft, message)).unwrap();
        assert!(store.write(|db| db.drafts().delete(draft)).unwrap());
        assert_eq!(test_util::count(&store, "draft_originals"), 0);
        assert!(due(&store).is_empty());

        // Changed first, the message goes with the draft, uploaded or not; so does one sent.
        let changed = store
            .write(|db| db.drafts().insert(account, None, &content("one"), None, 1))
            .unwrap();
        store
            .write(|db| db.drafts().adopt(changed, message))
            .unwrap();
        store
            .write(|db| edit(db, changed, &content("two"), 2))
            .unwrap();
        assert!(store.write(|db| db.drafts().delete(changed)).unwrap());
        assert_eq!(due(&store).len(), 1);
        assert_eq!(stale(&store, account), (vec![], true));
        assert!(store.write(|db| db.drafts().let_go(message)).unwrap());

        let sent = store
            .write(|db| db.drafts().insert(account, None, &content("one"), None, 1))
            .unwrap();
        store.write(|db| db.drafts().adopt(sent, message)).unwrap();
        store.write(|db| db.drafts().remove(sent)).unwrap();
        assert_eq!(due(&store).len(), 1, "sent as it was taken");

        // The message going takes the row along: nothing of it is left to delete.
        store
            .write(|db| {
                Ok(db
                    .conn
                    .execute("DELETE FROM messages WHERE id = ?1", [message.0])?)
            })
            .unwrap();
        assert_eq!(test_util::count(&store, "draft_originals"), 0);
    }

    #[test]
    fn a_draft_takes_a_message_of_its_own_account_once() {
        let (store, account, folder, draft) = with_drafts_folder();
        let message = from_elsewhere(&store, account, folder, 3);
        let other = test_util::account(&store, "b@example.com");
        let elsewhere = store
            .write(|db| db.drafts().insert(other, None, &content("one"), None, 1))
            .unwrap();
        let result = store.write(|db| db.drafts().adopt(elsewhere, message));
        assert!(matches!(result, Err(Error::Conflict(_))), "{result:?}");
        store.write(|db| db.drafts().adopt(draft, message)).unwrap();
        let second = store
            .write(|db| db.drafts().insert(account, None, &content("one"), None, 1))
            .unwrap();
        assert!(
            store
                .write(|db| db.drafts().adopt(second, message))
                .is_err()
        );
    }

    #[test]
    fn only_a_draft_of_another_client_is_taken() {
        let (store, account, folder, draft) = with_drafts_folder();
        let inbox = store
            .write(|db| {
                let remote = |name: &str, role| RemoteFolder {
                    remote_name: name.into(),
                    name: name.into(),
                    delimiter: Some('/'),
                    role: Some(role),
                    kind: catmail_types::FolderKind::Location,
                    selectable: true,
                    inferiors: true,
                };
                let remotes = [
                    remote("Drafts", FolderRole::Drafts),
                    remote("INBOX", FolderRole::Inbox),
                ];
                db.reconcile_folders(account, &remotes)?;
                let inbox = db.folders().by_role(account, FolderRole::Inbox)?;
                let (inbox, _) = inbox.expect("an inbox");
                db.reset_uidvalidity(inbox, 3)?;
                Ok(inbox)
            })
            .unwrap();
        let received = from_elsewhere(&store, account, inbox, 1);
        let result = store.write(|db| db.drafts().adopt(draft, received));
        assert!(matches!(result, Err(Error::Invalid(_))), "{result:?}");

        // The copy of a draft made here isn't another client's.
        settle(&store, &begin(&store, draft, folder, "one@x"), 7, &[5]);
        let copy = from_elsewhere(&store, account, folder, 5);
        let result = store.write(|db| db.drafts().adopt(draft, copy));
        assert!(matches!(result, Err(Error::Conflict(_))), "{result:?}");
    }

    #[test]
    fn a_draft_moved_to_another_account_leaves_nothing_behind() {
        let (store, a, folder, draft) = with_drafts_folder();
        settle(&store, &begin(&store, draft, folder, "one@x"), 7, &[5]);
        store
            .write(|db| edit(db, draft, &content("two"), 2))
            .unwrap();
        // Start a new upload while moving the draft to another account.
        let under_way = begin(&store, draft, folder, "two@x");
        let b = test_util::account(&store, "b@example.com");
        let theirs = store
            .read(|db| db.identities().default_of(b))
            .unwrap()
            .unwrap();

        let moved = store.write(|db| db.drafts().update(draft, theirs, &content("three"), 3));
        assert_eq!(moved.unwrap(), Some(a), "the account it was in");
        let draft_now = get(&store, draft);
        assert_eq!((draft_now.account_id, draft_now.identity), (b, theirs));
        assert_eq!(draft_now.content.subject, "three");
        assert!(!draft_now.on_server);
        let list = |account| store.read(|db| db.drafts().list(Some(account))).unwrap();
        assert!(list(a).is_empty());
        assert_eq!(list(b).len(), 1);
        // Both the settled copy and the in-flight upload become orphans for the old account to delete.
        assert_eq!(
            unsettled(&store, a),
            [(None, "two@x".into()), (None, "one@x".into())]
        );
        settle(&store, &under_way, 7, &[6]);
        assert_eq!(deletions(&store, folder), [6]);
        assert!(!get(&store, draft).on_server);
        // The new account uploads the draft once it has a `Drafts` folder.
        assert_eq!(stale(&store, b), (vec![draft], false));
    }

    #[test]
    fn a_draft_moved_during_its_old_accounts_upload_pass_is_skipped() {
        let (store, a, folder, draft) = with_drafts_folder();
        assert_eq!(stale(&store, a), (vec![draft], true));
        // Simulate moving the draft after the old account listed it as stale.
        let b = test_util::account(&store, "b@example.com");
        store
            .write(|db| {
                let theirs = db.identities().default_of(b)?.unwrap();
                db.drafts().update(draft, theirs, &content("two"), 2)
            })
            .unwrap();
        let revision = store
            .read(|db| db.drafts().snapshot(draft))
            .unwrap()
            .unwrap()
            .revision;
        let upload = store.write(|db| {
            db.drafts()
                .begin_upload(draft, revision, (folder, "Drafts"), "two@x")
        });
        assert_eq!(upload.unwrap(), None, "not the account's any more");
        assert_eq!(stale(&store, b), (vec![draft], false));
    }

    #[test]
    fn a_reply_stays_in_its_account() {
        let store = test_util::store();
        let a = test_util::account(&store, "a@example.com");
        let b = test_util::account(&store, "b@example.com");
        let reply = DraftReply {
            message: Some(MessageId(42)),
            in_reply_to: Some("parent@x".into()),
            references: vec!["parent@x".into()],
        };
        let (id, theirs) = store
            .write(|db| {
                let id = db
                    .drafts()
                    .insert(a, None, &content("Re: x"), Some(&reply), 1)?;
                Ok((id, db.identities().default_of(b)?.unwrap()))
            })
            .unwrap();
        let moved = store.write(|db| db.drafts().update(id, theirs, &content("Re: x"), 2));
        assert!(matches!(moved, Err(Error::Invalid(_))), "{moved:?}");
        assert_eq!(get(&store, id).account_id, a);
        let senders = store.read(|db| db.drafts().senders(id)).unwrap();
        assert!(senders.iter().all(|i| i.account_id == a), "{senders:?}");
    }

    #[test]
    fn a_copy_of_another_generation_is_found_by_its_message_id() {
        // `Drafts` got a new `UIDVALIDITY` before sync saw it, so `APPEND` returns the new
        // generation where UID 5 is meaningless.
        let (store, account, folder, draft) = with_drafts_folder();
        settle(&store, &begin(&store, draft, folder, "one@x"), 7, &[5]);
        store
            .write(|db| edit(db, draft, &content("two"), 2))
            .unwrap();
        settle(&store, &begin(&store, draft, folder, "two@x"), 9, &[1]);
        assert!(get(&store, draft).on_server);
        assert!(deletions(&store, folder).is_empty());
        assert_eq!(unsettled(&store, account), [(None, "one@x".into())]);
        // The orphan upload finds the old copy in the new generation and deletes it.
        let orphan = store.read(|db| db.drafts().uploads(account)).unwrap();
        settle(&store, &orphan[0], 9, &[2]);
        let ops = store.read(|db| db.ops().list(Some(account))).unwrap();
        assert_eq!(ops.len(), 1, "nothing under the old generation: {ops:?}");
        assert_eq!(deletions(&store, folder), [2]);
    }

    #[test]
    fn uploads_of_drafts_gone_since_delete_what_they_made() {
        let (store, account, folder, draft) = with_drafts_folder();
        begin(&store, draft, folder, "one@x");
        store.write(|db| db.drafts().delete(draft)).unwrap();
        assert_eq!(unsettled(&store, account), [(None, "one@x".into())]);
        let orphan = &store.read(|db| db.drafts().uploads(account)).unwrap()[0];
        assert_eq!(stale(&store, account), (vec![], true));
        settle(&store, orphan, 7, &[9, 8]);
        assert_eq!(deletions(&store, folder), [8, 9]);
        assert_eq!(stale(&store, account), (vec![], false));
    }

    #[test]
    fn an_older_upload_never_replaces_a_newer_copy() {
        let (store, _, folder, draft) = with_drafts_folder();
        let older = begin(&store, draft, folder, "one@x");
        store
            .write(|db| edit(db, draft, &content("two"), 2))
            .unwrap();
        let newer = begin(&store, draft, folder, "two@x");
        settle(&store, &newer, 7, &[11]);
        settle(&store, &older, 7, &[10]);
        assert!(get(&store, draft).on_server);
        assert_eq!(deletions(&store, folder), [10]);
    }

    #[test]
    fn uploads_need_the_revision_and_no_send_under_way() {
        let (store, account, folder, draft) = with_drafts_folder();
        let begin_at = |revision| {
            store
                .write(|db| {
                    db.drafts()
                        .begin_upload(draft, revision, (folder, "Drafts"), "x@x")
                })
                .unwrap()
        };
        assert!(begin_at(1).is_none(), "changed since");

        let refused = begin_at(0).unwrap();
        store
            .write(|db| {
                db.drafts()
                    .upload_refused(&refused, "NO [OVERQUOTA]", |_| 1000)
            })
            .unwrap();
        let draft_now = get(&store, draft);
        assert_eq!(draft_now.upload_error.as_deref(), Some("NO [OVERQUOTA]"));
        assert!(!draft_now.on_server);
        assert_eq!(stale(&store, account), (vec![draft], true), "tried again");
        settle(&store, &begin_at(0).unwrap(), 7, &[3]);
        assert_eq!(get(&store, draft).upload_error, None);

        store
            .write(|db| edit(db, draft, &content("two"), 2))
            .unwrap();
        queue(&store, account, draft).unwrap();
        assert!(begin_at(1).is_none(), "being sent");
        assert_eq!(stale(&store, account), (vec![], false));
    }

    #[test]
    fn a_refused_draft_waits_for_its_backoff_unless_it_changes() {
        let (store, account, folder, draft) = with_drafts_folder();
        let refuse = || {
            let upload = begin(&store, draft, folder, "x@x");
            let mut failures = 0;
            store
                .write(|db| {
                    db.drafts().upload_refused(&upload, "NO [OVERQUOTA]", |n| {
                        failures = n;
                        1000 * i64::from(n)
                    })
                })
                .unwrap();
            failures
        };
        assert_eq!(refuse(), 1);
        assert_eq!(stale_at(&store, account, Some(999)), (vec![], false));
        assert_eq!(
            stale_at(&store, account, Some(-4001)),
            (vec![draft], true),
            "the clock went back: the wait is longer than any is set for"
        );
        assert_eq!(
            stale_at(&store, account, Some(1000)),
            (vec![draft], true),
            "backoff ran out"
        );
        assert_eq!(stale(&store, account), (vec![draft], true), "asked for");

        assert_eq!(refuse(), 2, "refused again as it is");
        assert_eq!(stale_at(&store, account, Some(1999)), (vec![], false));

        store
            .write(|db| edit(db, draft, &content("two"), 2))
            .unwrap();
        assert_eq!(
            stale_at(&store, account, Some(0)),
            (vec![draft], true),
            "changed: at once"
        );
        assert_eq!(refuse(), 1, "counted afresh");

        settle(&store, &begin(&store, draft, folder, "y@x"), 7, &[3]);
        store
            .write(|db| edit(db, draft, &content("three"), 3))
            .unwrap();
        assert_eq!(refuse(), 1, "an upload went through since");
    }

    #[test]
    fn without_a_drafts_folder_there_is_nothing_to_upload_to() {
        let store = test_util::store();
        let account = test_util::account(&store, "a@example.com");
        let draft = store
            .write(|db| db.drafts().insert(account, None, &content("one"), None, 1))
            .unwrap();
        assert_eq!(stale(&store, account), (vec![draft], false));
    }

    #[test]
    fn a_new_generation_looks_for_the_copy_again() {
        let (store, account, folder, draft) = with_drafts_folder();
        settle(&store, &begin(&store, draft, folder, "one@x"), 7, &[5]);
        store.write(|db| db.reset_uidvalidity(folder, 9)).unwrap();
        assert!(!get(&store, draft).on_server);
        assert_eq!(unsettled(&store, account), [(Some(draft), "one@x".into())]);
        let again = store.read(|db| db.drafts().uploads(account)).unwrap();
        assert_eq!(again[0].revision, 0);
        assert_eq!(stale(&store, account), (vec![], true));
        settle(&store, &again[0], 9, &[1]);
        assert!(get(&store, draft).on_server, "found, not uploaded again");
        assert!(deletions(&store, folder).is_empty());
    }

    #[test]
    fn sending_deletes_the_copy() {
        let (store, account, folder, draft) = with_drafts_folder();
        settle(&store, &begin(&store, draft, folder, "one@x"), 7, &[5]);
        let outbox = queue(&store, account, draft).unwrap();
        assert!(
            store
                .write(|db| {
                    db.outbox().begin_send(outbox)?;
                    db.mark_outbox_accepted(outbox, 2)?;
                    db.finish_outbox(outbox)
                })
                .unwrap()
        );
        assert!(store.read(|db| db.drafts().get(draft)).unwrap().is_none());
        assert_eq!(unsettled(&store, account), [(None, "one@x".into())]);
        let orphan = &store.read(|db| db.drafts().uploads(account)).unwrap()[0];
        settle(&store, orphan, 7, &[5]);
        assert_eq!(deletions(&store, folder), [5]);
    }
}
