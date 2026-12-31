use catmail_types::{Attachment, AttachmentId, BlobHash, MessageId, PartPath};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::Result;
use crate::columns::{parse_opt_text, parse_text, to_json};

const COLUMNS: &str = "id, message_id, filename, mime_type, size, content_id, is_inline, blob_hash";

/// Attachment or inline part metadata for a message body being stored.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewAttachment {
    /// IMAP body section, for example `2` or `1.2`.
    pub section: PartPath,
    /// `Content-Transfer-Encoding` used to decode the section when fetched later.
    pub transfer_encoding: Option<String>,
    pub filename: Option<String>,
    pub mime_type: String,
    /// Decoded byte size (an estimate when `blob` is `None`).
    pub size: Option<u32>,
    pub content_id: Option<String>,
    pub inline: bool,
    /// Decoded content hash, if downloaded together with the body.
    pub blob: Option<BlobHash>,
}

/// Server fetch coordinates for an attachment.
pub(crate) struct Part {
    pub message: MessageId,
    pub section: PartPath,
    pub transfer_encoding: Option<String>,
    pub blob: Option<BlobHash>,
}

pub struct Attachments<'c> {
    conn: &'c Connection,
}

impl<'c> Attachments<'c> {
    pub(crate) fn new(conn: &'c Connection) -> Self {
        Self { conn }
    }

    /// Lists attachments for `message` in MIME part order.
    pub fn list(&self, message: MessageId) -> Result<Vec<Attachment>> {
        let sql = format!("SELECT {COLUMNS} FROM attachments WHERE message_id = ?1 ORDER BY id");
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map([message.0], from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn part(&self, id: AttachmentId) -> Result<Option<Part>> {
        Ok(self
            .conn
            .query_row(
                "SELECT message_id, part_section, transfer_encoding, blob_hash
                 FROM attachments WHERE id = ?1",
                [id.0],
                |row| {
                    Ok(Part {
                        message: MessageId(row.get("message_id")?),
                        section: parse_text(row, "part_section")?,
                        transfer_encoding: row.get("transfer_encoding")?,
                        blob: parse_opt_text(row, "blob_hash")?,
                    })
                },
            )
            .optional()?)
    }

    /// Records downloaded content and exact byte size for `id`. Returns `false` if the
    /// attachment was already deleted.
    pub fn set_blob(&self, id: AttachmentId, blob: &BlobHash, size: u32) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE attachments SET blob_hash = ?2, size = ?3 WHERE id = ?1",
            params![id.0, blob.as_str(), size],
        )? > 0)
    }

    /// Replaces `message`'s attachments with `attachments`, matching existing rows by
    /// `part_section` so re-parsed bodies preserve attachment IDs and already-downloaded blobs.
    pub(crate) fn store(&self, message: MessageId, attachments: &[NewAttachment]) -> Result<()> {
        let mut upsert = self.conn.prepare_cached(
            "INSERT INTO attachments (message_id, part_section, transfer_encoding, filename,
                                      mime_type, size, content_id, is_inline, blob_hash)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT (message_id, part_section) DO UPDATE SET
                 transfer_encoding = excluded.transfer_encoding,
                 filename = excluded.filename,
                 mime_type = excluded.mime_type,
                 size = iif(excluded.blob_hash IS NULL AND blob_hash IS NOT NULL,
                            size, excluded.size),
                 content_id = excluded.content_id,
                 is_inline = excluded.is_inline,
                 blob_hash = coalesce(excluded.blob_hash, blob_hash)",
        )?;
        for a in attachments {
            upsert.execute(params![
                message.0,
                a.section.as_str(),
                a.transfer_encoding,
                a.filename,
                a.mime_type,
                a.size,
                a.content_id,
                a.inline,
                a.blob.as_ref().map(BlobHash::as_str),
            ])?;
        }
        let sections: Vec<&str> = attachments.iter().map(|a| a.section.as_str()).collect();
        self.conn
            .prepare_cached(
                "DELETE FROM attachments
                 WHERE message_id = ?1 AND part_section NOT IN (SELECT value FROM json_each(?2))",
            )?
            .execute(params![message.0, to_json(&sections)])?;
        Ok(())
    }

    pub(crate) fn mark_inline(
        &self,
        message: MessageId,
        inline: impl Fn(&Attachment) -> bool,
    ) -> Result<()> {
        let mut update = self
            .conn
            .prepare_cached("UPDATE attachments SET is_inline = ?2 WHERE id = ?1")?;
        for attachment in self.list(message)? {
            update.execute(params![attachment.id.0, inline(&attachment)])?;
        }
        Ok(())
    }
}

fn from_row(row: &Row<'_>) -> rusqlite::Result<Attachment> {
    Ok(Attachment {
        id: AttachmentId(row.get("id")?),
        message_id: MessageId(row.get("message_id")?),
        filename: row.get("filename")?,
        mime_type: row.get("mime_type")?,
        size: row.get("size")?,
        content_id: row.get("content_id")?,
        inline: row.get("is_inline")?,
        downloaded: row.get::<_, Option<String>>("blob_hash")?.is_some(),
    })
}
