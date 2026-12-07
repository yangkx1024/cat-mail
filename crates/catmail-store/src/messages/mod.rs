//! Stored messages, headers, bodies, and search index.
//!
//! [`Messages`] spans four submodules:
//! - `sync`: inserting, updating flags/labels, and deleting synced messages
//! - `lists`: paging folder/label lists, searching, and loading message details
//! - `matching`: evaluating rule criteria against local messages
//! - `bodies`: storing, rebuilding, and locating message bodies
//!
//! Sibling modules cover attachments (`attachments`), FTS5 text segmentation (`fts`), and
//! background body prefetch state (`prefetch`).

mod attachments;
mod bodies;
#[cfg(test)]
mod fixtures;
mod fts;
mod lists;
mod matching;
mod prefetch;
mod sync;

use std::cell::RefCell;
use std::collections::BTreeSet;

use catmail_types::{AccountId, FolderId};
use rusqlite::{Connection, params};

use crate::Result;
use crate::columns::to_json;

pub use attachments::{Attachments, NewAttachment};
pub use bodies::{AttachmentSource, MessageLocation, NewBody, StaleBody};
pub use matching::{Candidates, WordsFound};
pub use prefetch::{Prefetch, Usage};
pub use sync::{NewMessage, Upserted};

/// Joins message `m` to its pending move `o` when `m.uid` is `NULL`; the server still
/// holds it at `o`'s `(folder_id, uidvalidity, uid)`.
pub(crate) const MOVING: &str = "LEFT JOIN pending_ops o ON m.uid IS NULL AND o.message_id = m.id
     AND o.kind = 'move' AND o.status = 'pending'";

/// Returns `(account_id, folder_id)` for folders showing message `id` besides its location
/// (its labels, plus `Starred` when flagged or `flagged` is `true`). Empty on standard accounts.
pub(crate) fn shown(
    conn: &Connection,
    id: i64,
    flagged: bool,
) -> Result<Vec<(AccountId, FolderId)>> {
    let mut stmt = conn.prepare_cached(
        "SELECT account_id, folder_id FROM message_labels WHERE message_id = ?1
         UNION ALL
         SELECT s.account_id, s.id FROM messages m JOIN starred s ON s.account_id = m.account_id
         WHERE m.id = ?1 AND (?2 OR m.flags & 2 <> 0)",
    )?;
    let rows = stmt.query_map(params![id, flagged], |r| {
        Ok((AccountId(r.get(0)?), FolderId(r.get(1)?)))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub struct Messages<'c> {
    conn: &'c Connection,
    /// Label and `Starred` folders whose lists changed through this [`Messages`] instance
    /// (see [`touched_labels`](Self::touched_labels)).
    touched: RefCell<BTreeSet<FolderId>>,
}

impl<'c> Messages<'c> {
    pub(crate) fn new(conn: &'c Connection) -> Self {
        Self {
            conn,
            touched: RefCell::default(),
        }
    }

    /// Returns and clears Gmail label folders (including `Starred`) affected by changes made
    /// through this [`Messages`] handle.
    ///
    /// Covers [`upsert`](Self::upsert), [`update_flags`](Self::update_flags), `delete_uids`,
    /// [`delete_gone`](Self::delete_gone), and body updates ([`store_body`](Self::store_body),
    /// [`rebuild_body`](Self::rebuild_body), [`refresh_html`](Self::refresh_html)) because
    /// snippets and attachment indicators also appear in label lists. Scoped to this handle;
    /// a new handle from [`Db::messages`](crate::Db::messages) starts with an empty set.
    pub fn touched_labels(&self) -> Vec<FolderId> {
        self.touched.take().into_iter().collect()
    }

    /// Records folders showing message `id` besides its location ([`shown`]).
    fn note_shown(&self, id: i64, flagged: bool) -> Result<()> {
        let shown = shown(self.conn, id, flagged)?;
        self.touched
            .borrow_mut()
            .extend(shown.into_iter().map(|(_, folder)| folder));
        Ok(())
    }

    /// Records folders showing messages at `uids` in `folder` (or all messages in `folder`
    /// when `None`) in a single query.
    fn note_shown_in(&self, folder: FolderId, uids: Option<&[u32]>) -> Result<()> {
        // Keep two query forms so small UID lists use the `(folder_id, uid)` index rather than
        // scanning the whole folder during per-message sync deletions.
        let which = match uids {
            Some(_) => "AND uid IN (SELECT value FROM json_each(?2))",
            None => "AND ?2 IS NULL",
        };
        let mut stmt = self.conn.prepare_cached(&format!(
            "WITH m AS MATERIALIZED (
                 SELECT id, flags FROM messages WHERE folder_id = ?1 {which})
             SELECT DISTINCT folder_id FROM message_labels
             WHERE message_id IN (SELECT id FROM m)
             UNION
             SELECT s.id FROM folders f JOIN starred s ON s.account_id = f.account_id
             WHERE f.id = ?1 AND EXISTS (SELECT 1 FROM m WHERE flags & 2 <> 0)"
        ))?;
        let uids = uids.map(to_json);
        let shown = stmt.query_map(params![folder.0, uids], |r| Ok(FolderId(r.get(0)?)))?;
        let mut touched = self.touched.borrow_mut();
        for folder in shown {
            touched.insert(folder?);
        }
        Ok(())
    }
}
