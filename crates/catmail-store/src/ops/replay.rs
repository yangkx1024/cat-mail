//! Operation replay queries and settlement bookkeeping.

use std::collections::HashMap;

use catmail_types::{AccountId, Flags, FolderId, GmailLabel, MessageId, OpKind, PendingOpId};
use rusqlite::{OptionalExtension, Params, Row, params};

use super::{PendingOps, kind};
use crate::Result;
use crate::columns::parse_opt_text;
use crate::messages::shown;
use crate::touched::Touched;

/// Evaluates to `true` when operation `o` is waiting on an in-flight move (`after_op`).
const WAITING: &str =
    "EXISTS (SELECT 1 FROM pending_ops w WHERE w.id = o.after_op AND w.status = 'pending')";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayOp {
    pub id: PendingOpId,
    /// Expected `UIDVALIDITY` generation for `uid`; replay runs only if the server matches.
    pub uidvalidity: u32,
    pub uid: u32,
    pub kind: ReplayKind,
    /// Checkpoint for moves on servers without `MOVE`, recording where an earlier `COPY` may
    /// have placed the message.
    pub copy: Option<CopyCheckpoint>,
    /// Destination UID from `COPYUID` if the earlier `COPY` returned one.
    pub copy_uid: Option<u32>,
    /// Earlier label changes on the same `(uid, label)` (oldest first) superseded by this
    /// operation; settled together with it.
    pub superseded: Vec<ReplayOp>,
}

impl ReplayOp {
    /// Iterates over all operations settled by this one: superseded ops oldest first, then `self`.
    pub fn settled(&self) -> impl Iterator<Item = &ReplayOp> {
        self.superseded.iter().chain(std::iter::once(self))
    }
}

/// Snapshot of the destination folder immediately before sending `COPY`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CopyCheckpoint {
    pub folder: FolderId,
    /// `None` if the destination folder was deleted afterward.
    pub remote_name: Option<String>,
    pub uidvalidity: u32,
    /// Lower bound on the destination UID assigned to the copied message.
    pub uidnext: u32,
}

/// [`OpKind`] enriched with the remote folder name for moves and the [`GmailLabel`] for
/// label changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplayKind {
    Flags {
        add: Flags,
        remove: Flags,
    },
    Move {
        to: FolderId,
        remote_name: String,
    },
    Delete,
    Label {
        label: FolderId,
        name: GmailLabel,
        add: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayFolder {
    pub id: FolderId,
    pub name: String,
    pub remote_name: String,
    /// Operation IDs returned by [`pending`](PendingOps::pending) at the time of the query.
    pub ops: Vec<PendingOpId>,
}

/// Server response to a move (`COPYUID`): destination `UIDVALIDITY` and old-to-new UID map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moved {
    pub uidvalidity: u32,
    pub uids: HashMap<u32, u32>,
}

impl PendingOps<'_> {
    /// Lists folders in `account` with pending replay operations, `INBOX` first.
    pub fn pending_folders(&self, account: AccountId) -> Result<Vec<ReplayFolder>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT f.id, f.name, f.remote_name, o.id FROM pending_ops o
             JOIN folders f ON f.id = o.folder_id
             WHERE o.account_id = ?1 AND o.status = 'pending' AND NOT {WAITING}
             ORDER BY f.remote_name <> 'INBOX', f.id, o.id"
        ))?;
        let mut folders: Vec<ReplayFolder> = Vec::new();
        let mut rows = stmt.query([account.0])?;
        while let Some(r) = rows.next()? {
            let (id, op) = (FolderId(r.get(0)?), PendingOpId(r.get(3)?));
            match folders.last_mut() {
                Some(last) if last.id == id => last.ops.push(op),
                _ => folders.push(ReplayFolder {
                    id,
                    name: r.get(1)?,
                    remote_name: r.get(2)?,
                    ops: vec![op],
                }),
            }
        }
        Ok(folders)
    }

    /// Lists pending operations in `folder` in replay order, grouped so each kind batches into
    /// a single IMAP command: flags first, then labels, then moves and deletes.
    ///
    /// Ordering only matters between multiple flag changes or label changes on the same
    /// message, so operations run in per-message rounds (first change per message, then second,
    /// and so on). Each message has at most one pending move or delete (subsequent moves/deletes
    /// rewrite it), or a move to Trash with the delete that waits for it (Gmail deletes nothing
    /// in All Mail). Label changes queued after a pending move wait on `after_op` too, and
    /// follow the message to its destination.
    ///
    /// For repeated changes to the same `(uid, label)`, only the final operation runs; earlier
    /// operations sit in [`ReplayOp::superseded`] and settle alongside it. Because all label
    /// ops in a folder precede any move, a cancelled restore from `Trash` never sends `+\Inbox`
    /// while the message is still in `Trash`.
    pub fn pending(&self, folder: FolderId) -> Result<Vec<ReplayOp>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT o.id, o.uidvalidity, o.uid, o.kind, o.flags_add, o.flags_remove,
                    o.target_folder_id, o.label_add, t.remote_name, t.name, t.role,
                    o.copy_folder_id, c.remote_name AS copy_remote_name, o.copy_uidvalidity,
                    o.copy_uidnext, o.copy_uid
             FROM pending_ops o
             LEFT JOIN folders t ON t.id = o.target_folder_id
             LEFT JOIN folders c ON c.id = o.copy_folder_id
             WHERE o.folder_id = ?1 AND o.status = 'pending' AND NOT {WAITING}
             ORDER BY o.kind <> 'flags', o.kind <> 'label',
                      row_number() OVER (PARTITION BY o.kind, o.uid, o.target_folder_id
                                         ORDER BY o.id),
                      o.kind, o.flags_add, o.flags_remove, o.label_add, o.target_folder_id, o.id"
        ))?;
        let rows = stmt.query_map([folder.0], |r| {
            Ok(ReplayOp {
                id: PendingOpId(r.get("id")?),
                uidvalidity: r.get("uidvalidity")?,
                uid: r.get("uid")?,
                kind: match kind(r)? {
                    OpKind::Flags { add, remove } => ReplayKind::Flags { add, remove },
                    // Operations cascade-delete with their target folder, so `remote_name` is present.
                    OpKind::Move { to } => ReplayKind::Move {
                        to,
                        remote_name: r.get("remote_name")?,
                    },
                    OpKind::Delete => ReplayKind::Delete,
                    OpKind::Label { label, add } => ReplayKind::Label {
                        label,
                        name: gmail_label(r)?,
                        add,
                    },
                },
                copy: match r.get::<_, Option<i64>>("copy_folder_id")? {
                    Some(folder) => Some(CopyCheckpoint {
                        folder: FolderId(folder),
                        remote_name: r.get("copy_remote_name")?,
                        uidvalidity: r.get("copy_uidvalidity")?,
                        uidnext: r.get("copy_uidnext")?,
                    }),
                    None => None,
                },
                copy_uid: r.get("copy_uid")?,
                superseded: Vec::new(),
            })
        })?;
        let ops: Vec<ReplayOp> = rows.collect::<rusqlite::Result<_>>()?;
        Ok(supersede(ops))
    }

    /// Marks flag changes, label changes, or deletions as applied by the server.
    pub fn applied(&self, ops: &[ReplayOp]) -> Result<()> {
        let mut delete = self
            .conn
            .prepare_cached("DELETE FROM pending_ops WHERE id = ?1 AND status = 'pending'")?;
        for op in ops {
            delete.execute([op.id.0])?;
        }
        Ok(())
    }

    /// Settles moves from `folder` (at `uidvalidity`) to `to`, applying `COPYUID` mappings when
    /// `moved` is present. Moves to the same folder settle locally without hitting the server.
    ///
    /// Unchanged operations update the local message row with its new UID (or drop the row if
    /// `moved` is missing so the next sync re-fetches it). Other pending operations referencing
    /// the old location (including this move if redirected mid-flight) follow the message to its
    /// new UID, or become conflicts if the new location is unknown. Returns affected folders.
    pub fn moved(
        &self,
        folder: FolderId,
        uidvalidity: u32,
        to: FolderId,
        ops: &[ReplayOp],
        moved: Option<&Moved>,
    ) -> Result<Touched> {
        let mut touched = Touched::new();
        let current: Option<u32> = self
            .conn
            .query_row(
                "SELECT uidvalidity FROM folders WHERE id = ?1",
                [to.0],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let moved = moved.filter(|m| Some(m.uidvalidity) == current);
        // Target `(uidvalidity, uid)` where the message landed.
        let place_of = |uid: u32| {
            if to == folder {
                return Some((uidvalidity, uid));
            }
            moved.and_then(|m| Some((m.uidvalidity, *m.uids.get(&uid)?)))
        };
        for op in ops {
            let new_place = place_of(op.uid);
            let row: Option<Option<i64>> = self
                .conn
                .prepare_cached(
                    "DELETE FROM pending_ops
                     WHERE id = ?1 AND status = 'pending' AND kind = 'move'
                       AND target_folder_id = ?2
                     RETURNING message_id",
                )?
                .query_row(params![op.id.0, to.0], |r| r.get(0))
                .optional()?;
            if let Some(Some(row)) = row {
                let placed = self.place(
                    MessageId(row),
                    to,
                    new_place.map(|(_, uid)| uid),
                    &mut touched,
                )?;
                touched.folders.extend(placed);
            }
            match new_place {
                Some((new_uidvalidity, new_uid)) => {
                    self.conn
                        .prepare_cached(
                            "UPDATE pending_ops SET folder_id = ?4, uidvalidity = ?5, uid = ?6,
                                 copy_folder_id = NULL, copy_uidvalidity = NULL,
                                 copy_uidnext = NULL, copy_uid = NULL
                             WHERE folder_id = ?1 AND uidvalidity = ?2 AND uid = ?3
                               AND status = 'pending'",
                        )?
                        .execute(params![
                            folder.0,
                            uidvalidity,
                            op.uid,
                            to.0,
                            new_uidvalidity,
                            new_uid
                        ])?;
                }
                None => touched.merge(self.conflict(
                    "folder_id = ?1 AND uidvalidity = ?2 AND uid = ?3",
                    params![folder.0, uidvalidity, op.uid],
                )?),
            }
        }
        Ok(touched)
    }

    /// Marks `ops` in `folder` as failed and reverts their local changes: flags and labels
    /// recompute from the remaining pending operations, moved messages return to their source
    /// UID, and label changes waiting on a failed move fail with it.
    ///
    /// Deleted messages cannot be restored here and are re-fetched on the next sync. Moves
    /// redirected to a new target while in flight remain pending. Returns affected folders.
    pub fn failed(&self, folder: FolderId, ops: &[ReplayOp], error: &str) -> Result<Touched> {
        let mut touched = Touched::new();
        for op in ops {
            // Only moves and label ops check `target_folder_id`, so a move redirected in flight does
            // not fail against its old target.
            let target = match op.kind {
                ReplayKind::Move { to, .. } | ReplayKind::Label { label: to, .. } => Some(to),
                _ => None,
            };
            let Some(row) = self.fail(op.id, target, error, &mut touched)? else {
                continue;
            };
            if matches!(op.kind, ReplayKind::Move { .. }) {
                // A message deleted since has no row left to put back.
                if let Some(row) = row {
                    touched.merge(self.restore(row, folder, op.uid)?);
                }
                self.fail_waiting(op.id, error, &mut touched)?;
                continue;
            }
            let Some(row) = row else {
                continue;
            };
            match op.kind {
                ReplayKind::Flags { .. } => {
                    // Check `Starred` visibility both before and after unwinding flags.
                    self.touch_shown(row, false, &mut touched)?;
                    touched.folders.extend(self.unwind_flags(row, op.id)?);
                    self.touch_shown(row, false, &mut touched)?;
                }
                ReplayKind::Label { label, .. } => {
                    touched
                        .folders
                        .extend(self.unwind_label(row, label, op.id)?);
                    self.touch_shown(row, false, &mut touched)?;
                }
                ReplayKind::Move { .. } | ReplayKind::Delete => {}
            }
        }
        Ok(touched)
    }

    /// Marks pending operation `id` (matching `target`) as failed and adds its account to
    /// `touched.refused`. Returns `None` if it wasn't failed (changed or settled since), else
    /// the message row it has, if any.
    fn fail(
        &self,
        id: PendingOpId,
        target: Option<FolderId>,
        error: &str,
        touched: &mut Touched,
    ) -> Result<Option<Option<MessageId>>> {
        let failed: Option<(i64, Option<i64>)> = self
            .conn
            .prepare_cached(
                "UPDATE pending_ops SET status = 'failed', last_error = ?2
                 WHERE id = ?1 AND status = 'pending' AND target_folder_id IS ?3
                 RETURNING account_id, message_id",
            )?
            .query_row(params![id.0, error, target.map(|f| f.0)], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        Ok(failed.map(|(account, row)| {
            touched.refused.insert(AccountId(account));
            row.map(MessageId)
        }))
    }

    /// Fails pending operations waiting on failed move `moved` (`after_op`), since they were
    /// meant for the destination: label changes, and the delete of a message Gmail only
    /// deletes in Trash, which would do nothing where the message still is.
    fn fail_waiting(&self, moved: PendingOpId, error: &str, touched: &mut Touched) -> Result<()> {
        let waiting: Vec<(PendingOpId, Option<FolderId>)> = self
            .conn
            .prepare_cached(
                "SELECT id, target_folder_id FROM pending_ops
                 WHERE after_op = ?1 AND kind IN ('label', 'delete') AND status = 'pending'
                 ORDER BY id",
            )?
            .query_map([moved.0], |r| {
                let label: Option<i64> = r.get(1)?;
                Ok((PendingOpId(r.get(0)?), label.map(FolderId)))
            })?
            .collect::<rusqlite::Result<_>>()?;
        // Unwind oldest first so each label op sees the state left by preceding ones.
        for (id, label) in waiting {
            let row = self.fail(id, label, error, touched)?.flatten();
            if let (Some(row), Some(label)) = (row, label) {
                touched.folders.extend(self.unwind_label(row, label, id)?);
            }
        }
        Ok(())
    }

    /// Records the destination state before a `COPY` command ([`CopyCheckpoint`]). Commit
    /// durably so retries do not duplicate the copy.
    pub fn before_copy(&self, ops: &[ReplayOp], checkpoint: &CopyCheckpoint) -> Result<()> {
        let mut update = self.conn.prepare_cached(
            "UPDATE pending_ops SET copy_folder_id = ?2, copy_uidvalidity = ?3, copy_uidnext = ?4,
                 copy_uid = NULL
             WHERE id = ?1 AND status = 'pending'",
        )?;
        for op in ops {
            update.execute(params![
                op.id.0,
                checkpoint.folder.0,
                checkpoint.uidvalidity,
                checkpoint.uidnext
            ])?;
        }
        Ok(())
    }

    /// Records the copied UIDs from `COPYUID` after [`before_copy`](Self::before_copy). Commit
    /// durably before deleting the source messages.
    pub fn copied(&self, copies: &[(PendingOpId, u32)]) -> Result<()> {
        let mut update = self.conn.prepare_cached(
            "UPDATE pending_ops SET copy_uid = ?2
             WHERE id = ?1 AND status = 'pending' AND copy_folder_id IS NOT NULL",
        )?;
        for &(op, uid) in copies {
            update.execute(params![op.0, uid])?;
        }
        Ok(())
    }

    /// Clears `COPY` checkpoints after confirming no prior `COPY` duplicated the messages.
    pub fn forget_checkpoints(&self, ops: &[ReplayOp]) -> Result<()> {
        let mut update = self.conn.prepare_cached(
            "UPDATE pending_ops
             SET copy_folder_id = NULL, copy_uidvalidity = NULL, copy_uidnext = NULL,
                 copy_uid = NULL
             WHERE id = ?1",
        )?;
        for op in ops {
            update.execute([op.id.0])?;
        }
        Ok(())
    }

    /// Reverts a refused flag change `failed` on `row` and returns its `(account, folder)`.
    ///
    /// Walks backward through `failed` and all pending flag ops to recover the pre-op flags,
    /// then replays the remaining pending ops forward and updates their stored delta bits so
    /// later failures still unwind cleanly. Simply inverting `failed` alone would misbehave
    /// when a later change depended on it (for example, marking read then unread).
    fn unwind_flags(
        &self,
        row: MessageId,
        failed: PendingOpId,
    ) -> Result<Option<(AccountId, FolderId)>> {
        let current: Option<(u32, (AccountId, FolderId))> = self
            .conn
            .prepare_cached("SELECT flags, account_id, folder_id FROM messages WHERE id = ?1")?
            .query_row([row.0], |r| {
                Ok((r.get(0)?, (AccountId(r.get(1)?), FolderId(r.get(2)?))))
            })
            .optional()?;
        let Some((current, folder)) = current else {
            return Ok(None);
        };
        let changes: Vec<(i64, Flags, Flags)> = self
            .conn
            .prepare_cached(
                "SELECT id, flags_add, flags_remove FROM pending_ops
                 WHERE message_id = ?1 AND kind = 'flags' AND (status = 'pending' OR id = ?2)
                 ORDER BY id",
            )?
            .query_map(params![row.0, failed.0], |r| {
                Ok((
                    r.get(0)?,
                    Flags::from_bits(r.get(1)?),
                    Flags::from_bits(r.get(2)?),
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut flags = changes
            .iter()
            .rev()
            .fold(Flags::from_bits(current), |flags, &(_, add, remove)| {
                flags.difference(add) | remove
            });
        let mut rerecord = self.conn.prepare_cached(
            "UPDATE pending_ops SET flags_add = ?2, flags_remove = ?3 WHERE id = ?1",
        )?;
        for &(id, add, remove) in changes.iter().filter(|(id, ..)| *id != failed.0) {
            let (add, remove) = (add.difference(flags), remove.intersection(flags));
            rerecord.execute(params![id, add.bits(), remove.bits()])?;
            flags = flags.apply(add, remove);
        }
        self.conn
            .prepare_cached("UPDATE messages SET flags = ?2 WHERE id = ?1")?
            .execute(params![row.0, flags.bits()])?;
        Ok(Some(folder))
    }

    /// Reverts a refused label change `failed` on `row` for `label` and returns affected
    /// folders. Inverts the first op to recover the initial state, then replays remaining
    /// pending ops and drops no-ops.
    fn unwind_label(
        &self,
        row: MessageId,
        label: FolderId,
        failed: PendingOpId,
    ) -> Result<Vec<(AccountId, FolderId)>> {
        let changes: Vec<(i64, bool)> = self
            .conn
            .prepare_cached(
                "SELECT id, label_add FROM pending_ops
                 WHERE message_id = ?1 AND kind = 'label' AND target_folder_id = ?2
                   AND (status = 'pending' OR id = ?3)
                 ORDER BY id",
            )?
            .query_map(params![row.0, label.0, failed.0], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let Some(&(_, first)) = changes.first() else {
            return Ok(Vec::new());
        };
        let mut has = !first;
        let mut drop = self
            .conn
            .prepare_cached("DELETE FROM pending_ops WHERE id = ?1")?;
        for &(id, add) in changes.iter().filter(|(id, _)| *id != failed.0) {
            if add == has {
                drop.execute([id])?;
            }
            has = add;
        }
        self.set_label(row, label, has)?;
        let folder: Option<(AccountId, FolderId)> = self
            .conn
            .prepare_cached("SELECT account_id, folder_id FROM messages WHERE id = ?1")?
            .query_row([row.0], folder_of)
            .optional()?;
        Ok(folder
            .into_iter()
            .flat_map(|(account, folder)| [(account, folder), (account, label)])
            .collect())
    }

    /// Increments attempt counts and records `error` for ops interrupted by a connection loss.
    pub fn attempted(&self, ops: &[ReplayOp], error: &str) -> Result<()> {
        let mut update = self.conn.prepare_cached(
            "UPDATE pending_ops SET attempts = attempts + 1, last_error = ?2
             WHERE id = ?1 AND status = 'pending'",
        )?;
        for op in ops {
            update.execute(params![op.id.0, error])?;
        }
        Ok(())
    }

    /// Cleans up pending ops before deleting `folder`: drops locally moved messages
    /// leaving `folder` and restores locally moved messages entering `folder` back to their
    /// server locations. Returns other affected folders.
    pub(crate) fn forget_folder(&self, folder: FolderId) -> Result<Touched> {
        let mut touched = self.drop_moving_rows("folder_id = ?1", [folder.0])?;
        let moves_in: Vec<(i64, i64, u32)> = self
            .conn
            .prepare(
                "SELECT message_id, folder_id, uid FROM pending_ops
                 WHERE target_folder_id = ?1 AND folder_id <> ?1 AND kind = 'move'
                   AND status = 'pending' AND message_id IS NOT NULL",
            )?
            .query_map([folder.0], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (row, source, uid) in moves_in {
            touched.merge(self.restore(MessageId(row), FolderId(source), uid)?);
        }
        touched.folders.retain(|&(_, f)| f != folder);
        touched.shown.retain(|&(_, f)| f != folder);
        Ok(touched)
    }

    /// Marks pending ops in `folder` outside `keep` as conflicts and drops unplaced rows of
    /// pending moves, because those UIDs are invalid. Called by sync on a new generation and by
    /// replay before applying ops (label mailboxes such as Gmail `Drafts` never sync).
    pub fn end_generation(&self, folder: FolderId, keep: Option<u32>) -> Result<Touched> {
        self.conflict(
            "folder_id = ?1 AND uidvalidity IS NOT ?2",
            params![folder.0, keep],
        )
    }

    /// Marks pending ops matching `filter` as conflicts and drops unplaced local move rows
    /// whose server locations are no longer known. Returns affected folders and accounts.
    fn conflict(&self, filter: &str, params: impl Params + Clone) -> Result<Touched> {
        let mut touched = self.drop_moving_rows(filter, params.clone())?;
        let mut stmt = self.conn.prepare_cached(&format!(
            "UPDATE pending_ops SET status = 'conflict'
             WHERE {filter} AND status = 'pending'
             RETURNING account_id, folder_id"
        ))?;
        for row in stmt.query_map(params, folder_of)? {
            let (account, folder) = row?;
            touched.folders.insert((account, folder));
            touched.refused.insert(account);
        }
        Ok(touched)
    }

    /// Deletes unplaced message rows (`uid IS NULL`) for pending moves matching `filter` and
    /// returns affected folders and shown lists.
    fn drop_moving_rows(&self, filter: &str, params: impl Params) -> Result<Touched> {
        let rows: Vec<MessageId> = self
            .conn
            .prepare_cached(&format!(
                "SELECT id FROM messages WHERE uid IS NULL AND id IN (
                     SELECT message_id FROM pending_ops
                     WHERE {filter} AND kind = 'move' AND status = 'pending')"
            ))?
            .query_map(params, |r| Ok(MessageId(r.get(0)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut touched = Touched::new();
        for row in rows {
            let dropped = self.drop_unplaced(row, &mut touched)?;
            touched.folders.extend(dropped);
        }
        Ok(touched)
    }

    /// Deletes a locally moved message row without a UID so the next sync re-fetches it at
    /// its server location, returning its folder if deleted.
    fn drop_unplaced(
        &self,
        row: MessageId,
        touched: &mut Touched,
    ) -> Result<Option<(AccountId, FolderId)>> {
        // Deleting the row cascades its labels without emitting label-removal changes.
        let shown = shown(self.conn, row.0, false)?;
        let dropped = self
            .conn
            .prepare_cached(
                "DELETE FROM messages WHERE id = ?1 AND uid IS NULL
                 RETURNING account_id, folder_id",
            )?
            .query_row([row.0], folder_of)
            .optional()?;
        if dropped.is_some() {
            touched.shown.extend(shown);
        }
        Ok(dropped)
    }

    /// Assigns `uid` to a locally moved message in `folder`, or drops the row if `uid` is
    /// missing or already synced (the synced row wins). Returns the message's folder.
    fn place(
        &self,
        row: MessageId,
        folder: FolderId,
        uid: Option<u32>,
        touched: &mut Touched,
    ) -> Result<Option<(AccountId, FolderId)>> {
        if let Some(uid) = uid {
            let placed = self
                .conn
                .prepare_cached(
                    "UPDATE OR IGNORE messages SET uid = ?3
                     WHERE id = ?1 AND folder_id = ?2 AND uid IS NULL
                     RETURNING account_id, folder_id",
                )?
                .query_row(params![row.0, folder.0, uid], folder_of)
                .optional()?;
            if placed.is_some() {
                return Ok(placed);
            }
        }
        self.drop_unplaced(row, touched)
    }

    /// Restores a locally moved message back to `uid` in `folder`, returning source and
    /// destination folders.
    fn restore(&self, row: MessageId, folder: FolderId, uid: u32) -> Result<Touched> {
        let Some(moved_to) = self
            .conn
            .prepare_cached(
                "SELECT account_id, folder_id FROM messages WHERE id = ?1 AND uid IS NULL",
            )?
            .query_row([row.0], folder_of)
            .optional()?
        else {
            return Ok(Touched::new());
        };
        let mut touched = Touched::new();
        self.touch_shown(row, false, &mut touched)?;
        let restored = self
            .conn
            .prepare_cached(
                "UPDATE OR IGNORE messages SET folder_id = ?2, uid = ?3
                 WHERE id = ?1 AND uid IS NULL
                 RETURNING account_id, folder_id",
            )?
            .query_row(params![row.0, folder.0, uid], folder_of)
            .optional()?;
        if restored.is_none() {
            self.drop_unplaced(row, &mut touched)?;
        }
        touched
            .folders
            .extend([Some(moved_to), restored].into_iter().flatten());
        Ok(touched)
    }
}

fn folder_of(r: &Row<'_>) -> rusqlite::Result<(AccountId, FolderId)> {
    Ok((AccountId(r.get(0)?), FolderId(r.get(1)?)))
}

/// Folds earlier changes per `(uid, label)` into the final op's `superseded` list (see
/// [`PendingOps::pending`]), preserving order.
fn supersede(ops: Vec<ReplayOp>) -> Vec<ReplayOp> {
    let key = |op: &ReplayOp| match op.kind {
        ReplayKind::Label { label, .. } => Some((op.uid, label)),
        _ => None,
    };
    let mut last = HashMap::new();
    for (i, op) in ops.iter().enumerate() {
        if let Some(key) = key(op) {
            last.insert(key, i);
        }
    }
    let mut earlier: HashMap<(u32, FolderId), Vec<ReplayOp>> = HashMap::new();
    let mut kept = Vec::with_capacity(ops.len());
    for (i, mut op) in ops.into_iter().enumerate() {
        match key(&op) {
            Some(key) if last[&key] != i => earlier.entry(key).or_default().push(op),
            Some(key) => {
                op.superseded = earlier.remove(&key).unwrap_or_default();
                kept.push(op);
            }
            None => kept.push(op),
        }
    }
    kept
}

/// Builds a [`GmailLabel`] from a label op's folder attributes.
fn gmail_label(r: &Row<'_>) -> rusqlite::Result<GmailLabel> {
    Ok(GmailLabel::for_mailbox(
        parse_opt_text(r, "role")?,
        r.get("remote_name")?,
        r.get("name")?,
    ))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use catmail_types::{DeleteMode, FolderRole, OpStatus};

    use super::*;
    use crate::ops::fixtures::*;

    #[test]
    fn refused_flag_changes_are_undone_unless_changed_again() {
        let f = setup();
        let (m1, m2) = (f.message(f.inbox, 1), f.message(f.inbox, 2));
        f.write(|db| {
            db.ops()
                .set_flags(&[m1, m2], Flags::FLAGGED, Flags::SEEN, 0)?;
            db.ops().set_flags(&[m2], Flags::empty(), Flags::FLAGGED, 0)
        });
        let ops = f.pending(f.inbox);
        let touched = f.write(|db| db.ops().failed(f.inbox, &ops[..2], "NO read-only"));
        assert_eq!(touched.refused, BTreeSet::from([f.account]));
        // `m1` returns to `\Seen`; `m2` keeps its remaining pending unread op.
        assert_eq!(f.row(m1).unwrap().2, Flags::SEEN);
        assert_eq!(f.row(m2).unwrap().2, Flags::empty());
        let statuses: Vec<_> = f.ops().into_iter().map(|op| op.status).collect();
        assert_eq!(
            statuses,
            [OpStatus::Failed, OpStatus::Failed, OpStatus::Pending]
        );
        assert_eq!(f.ops()[0].last_error.as_deref(), Some("NO read-only"));
    }

    #[test]
    fn refused_changes_in_a_row_restore_where_they_started() {
        let f = setup();
        let m2 = f.message(f.inbox, 2);
        // Start unread: mark read, then unread again, and fail both.
        f.write(|db| {
            db.ops().set_flags(&[m2], Flags::SEEN, Flags::empty(), 0)?;
            db.ops().set_flags(&[m2], Flags::empty(), Flags::SEEN, 0)
        });
        let ops = f.pending(f.inbox);
        f.write(|db| {
            db.ops().failed(f.inbox, &ops[..1], "NO")?;
            db.ops().failed(f.inbox, &ops[1..], "NO")
        });
        assert_eq!(f.row(m2).unwrap().2, Flags::empty());

        // Mark read and flagged, then unflag; fail only the first op.
        f.write(|db| {
            db.ops()
                .set_flags(&[m2], Flags::SEEN | Flags::FLAGGED, Flags::empty(), 0)?;
            db.ops().set_flags(&[m2], Flags::empty(), Flags::FLAGGED, 0)
        });
        let ops = f.pending(f.inbox);
        f.write(|db| db.ops().failed(f.inbox, &ops[..1], "NO"));
        assert_eq!(f.row(m2).unwrap().2, Flags::empty());
    }

    #[test]
    fn moves_without_new_uids_leave_it_to_the_next_sync() {
        let f = setup();
        let (m2, m3) = (f.message(f.inbox, 2), f.message(f.inbox, 3));
        f.write(|db| db.ops().move_messages(&[m2, m3], None, f.archive, 0));
        let ops = f.pending(f.inbox);
        // Server omitted `COPYUID` or returned a different `UIDVALIDITY`.
        f.write(|db| {
            db.ops().moved(f.inbox, 7, f.archive, &ops[..1], None)?;
            db.ops()
                .moved(f.inbox, 7, f.archive, &ops[1..], Some(&moved(8, &[(3, 9)])))
        });
        assert_eq!((f.row(m2), f.row(m3)), (None, None));
        assert!(f.ops().is_empty());
        assert_eq!(f.counts(f.archive), (0, 0));
    }

    #[test]
    fn a_message_moved_on_while_in_flight_follows_it() {
        let f = setup();
        let m2 = f.message(f.inbox, 2);
        f.write(|db| db.ops().move_messages(&[m2], None, f.archive, 0));
        let in_flight = f.pending(f.inbox);
        // While moving `m2` to `Archive`, the user moves it on to `Trash` and marks it seen.
        f.write(|db| {
            db.ops().move_messages(&[m2], None, f.trash, 0)?;
            db.ops().set_flags(&[m2], Flags::SEEN, Flags::empty(), 0)
        });
        f.write(|db| {
            db.ops().moved(
                f.inbox,
                7,
                f.archive,
                &in_flight,
                Some(&moved(7, &[(2, 40)])),
            )
        });
        assert_eq!(f.row(m2), Some((f.trash, None, Flags::SEEN)));
        assert!(f.pending(f.inbox).is_empty());
        let next = f.pending(f.archive);
        let kinds: Vec<(u32, OpKind)> = next.iter().map(|op| (op.uid, op.kind.op_kind())).collect();
        assert_eq!(
            kinds,
            [
                (
                    40,
                    OpKind::Flags {
                        add: Flags::SEEN,
                        remove: Flags::empty()
                    }
                ),
                (40, OpKind::Move { to: f.trash }),
            ]
        );
        // Downloads now look for the message in `Archive`.
        let location = f
            .store
            .read(|db| db.messages().location(m2))
            .unwrap()
            .unwrap();
        assert_eq!(
            (location.remote_name.as_str(), location.uid),
            ("Archive", 40)
        );
    }

    #[test]
    fn moving_back_is_settled_locally() {
        let f = setup();
        let m2 = f.message(f.inbox, 2);
        f.write(|db| {
            db.ops().move_messages(&[m2], None, f.archive, 0)?;
            db.ops().move_messages(&[m2], None, f.inbox, 0)
        });
        assert_eq!(f.row(m2), Some((f.inbox, None, Flags::empty())));
        let ops = f.pending(f.inbox);
        assert_eq!(ops[0].kind.op_kind(), OpKind::Move { to: f.inbox });
        // Replay settles a move back to the same folder locally.
        f.write(|db| db.ops().moved(f.inbox, 7, f.inbox, &ops, None));
        assert_eq!(f.row(m2), Some((f.inbox, Some(2), Flags::empty())));
        assert!(f.ops().is_empty());
        assert_eq!(f.counts(f.inbox), (3, 2));
    }

    #[test]
    fn refused_moves_go_back() {
        let f = setup();
        let m2 = f.message(f.inbox, 2);
        f.write(|db| db.ops().move_messages(&[m2], None, f.archive, 0));
        let ops = f.pending(f.inbox);
        f.write(|db| db.ops().failed(f.inbox, &ops, "NO [TRYCREATE]"));
        assert_eq!(f.row(m2), Some((f.inbox, Some(2), Flags::empty())));
        assert_eq!(f.ops()[0].status, OpStatus::Failed);
        assert_eq!((f.counts(f.inbox), f.counts(f.archive)), ((3, 2), (0, 0)));

        // A move redirected to another target stays pending for its new target.
        let m3 = f.message(f.inbox, 3);
        f.write(|db| db.ops().move_messages(&[m3], None, f.archive, 0));
        let ops = f.pending(f.inbox);
        f.write(|db| {
            db.ops().move_messages(&[m3], None, f.trash, 0)?;
            db.ops().failed(f.inbox, &ops, "NO")
        });
        assert_eq!(f.row(m3), Some((f.trash, None, Flags::empty())));
        assert_eq!(
            f.pending(f.inbox)[0].kind.op_kind(),
            OpKind::Move { to: f.trash }
        );
    }

    #[test]
    fn flag_changes_replay_in_rounds() {
        let f = setup();
        let (m1, m2, m3) = (
            f.message(f.inbox, 1),
            f.message(f.inbox, 2),
            f.message(f.inbox, 3),
        );
        let (seen, flagged, none) = (Flags::SEEN, Flags::FLAGGED, Flags::empty());
        // Interleave edits as a user triaging the list might; message 1 starts read.
        f.write(|db| {
            db.ops().set_flags(&[m1], none, seen, 0)?;
            db.ops().set_flags(&[m2], flagged, none, 0)?;
            db.ops().set_flags(&[m3], flagged, none, 0)?;
            db.ops().set_flags(&[m1], seen, none, 0)?;
            db.ops().set_flags(&[m2], seen, none, 0)
        });
        let order: Vec<(u32, OpKind)> = f
            .pending(f.inbox)
            .iter()
            .map(|op| (op.uid, op.kind.op_kind()))
            .collect();
        let change = |add, remove| OpKind::Flags { add, remove };
        assert_eq!(
            order,
            [
                // First op per message, grouped by kind...
                (1, change(none, seen)),
                (2, change(flagged, none)),
                (3, change(flagged, none)),
                // ...then second ops, preserving per-message order.
                (1, change(seen, none)),
                (2, change(seen, none)),
            ]
        );
    }

    #[test]
    fn moves_replay_grouped_by_target() {
        let f = setup();
        let (m1, m2, m3) = (
            f.message(f.inbox, 1),
            f.message(f.inbox, 2),
            f.message(f.inbox, 3),
        );
        // Interleave targets (`Archive`, `Trash`, `Archive`) as a user triaging might.
        f.write(|db| {
            db.ops().move_messages(&[m1], None, f.archive, 0)?;
            db.ops().delete_messages(&[m2], DeleteMode::ToTrash, 0)?;
            db.ops().move_messages(&[m3], None, f.archive, 0)
        });
        let order: Vec<(u32, OpKind)> = f
            .pending(f.inbox)
            .iter()
            .map(|op| (op.uid, op.kind.op_kind()))
            .collect();
        let to = |to| OpKind::Move { to };
        assert_eq!(
            order,
            [(1, to(f.archive)), (3, to(f.archive)), (2, to(f.trash))]
        );
    }

    #[test]
    fn a_new_generation_turns_ops_into_conflicts() {
        let f = setup();
        let (m1, m2) = (f.message(f.inbox, 1), f.message(f.inbox, 2));
        f.write(|db| {
            db.ops()
                .set_flags(&[m1], Flags::FLAGGED, Flags::empty(), 0)?;
            db.ops().move_messages(&[m2], None, f.archive, 0)
        });
        let touched = f.write(|db| db.reset_uidvalidity(f.inbox, 8));
        assert_eq!(touched.refused, BTreeSet::from([f.account]));
        // The moved row also depended on the old `UIDVALIDITY` and is dropped.
        assert_eq!(f.row(m2), None);
        assert!(f.ops().iter().all(|op| op.status == OpStatus::Conflict));
        assert!(f.pending(f.inbox).is_empty());
        assert_eq!(f.counts(f.archive), (0, 0));
    }

    #[test]
    fn a_new_generation_keeps_messages_on_their_way_in() {
        let f = setup();
        let m2 = f.message(f.inbox, 2);
        f.write(|db| db.ops().move_messages(&[m2], None, f.archive, 0));
        // Rebuilding `Archive` keeps the pending move because it references `INBOX`'s UID.
        let touched = f.write(|db| db.reset_uidvalidity(f.archive, 8));
        assert!(touched.refused.is_empty());
        assert_eq!(f.row(m2), Some((f.archive, None, Flags::empty())));
        assert_eq!(f.counts(f.archive), (1, 1));
        let ops = f.ops();
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].status, OpStatus::Pending);
        assert_eq!(ops[0].message_id, Some(m2));
    }

    #[test]
    fn deleted_folders_take_their_ops_along() {
        let f = setup();
        let (m2, m3) = (f.message(f.inbox, 2), f.message(f.inbox, 3));
        f.write(|db| {
            db.ops().move_messages(&[m2], None, f.archive, 0)?;
            db.ops().move_messages(&[m3], None, f.trash, 0)
        });
        // Deleting `Archive` restores `m2` to `INBOX`, where the server holds it.
        f.write(|db| {
            db.reconcile_folders(
                f.account,
                &[
                    folder("INBOX", Some(FolderRole::Inbox)),
                    folder("Trash", Some(FolderRole::Trash)),
                ],
            )
        });
        assert_eq!(f.row(m2), Some((f.inbox, Some(2), Flags::empty())));
        // Deleting `INBOX` removes `m3`, which was moved out of `INBOX`.
        f.write(|db| db.reconcile_folders(f.account, &[folder("Trash", Some(FolderRole::Trash))]));
        assert_eq!(f.row(m3), None);
        assert!(f.ops().is_empty());
        assert_eq!(f.counts(f.trash), (0, 0));
    }

    #[test]
    fn refused_label_changes_are_undone_unless_changed_again() {
        let g = gmail();
        let (m1, work) = (g.message(1), g.f["Work"]);
        // Adding, removing, then re-adding `Work` keeps only the final add, with the first two in `superseded`.
        g.write(|db| {
            db.ops().label_messages(&[m1], &[work], &[], 0)?;
            db.ops().label_messages(&[m1], &[], &[work], 0)?;
            db.ops().label_messages(&[m1], &[work], &[], 0)
        });
        let ops = g.replay_ops("All Mail");
        assert_eq!(g.pending("All Mail"), [(1, g.label("Work", true))]);
        assert_eq!(ops[0].superseded.len(), 2);
        // Fail only the first op (simulating a connection loss mid-batch).
        let first = &ops[0].superseded[..1];
        let touched = g.write(|db| db.ops().failed(g.f["All Mail"], first, "NO"));
        assert_eq!(touched.refused, BTreeSet::from([g.account]));
        assert!(touched.folders.contains(&(g.account, work)));
        // Without the first op, removing `Work` becomes a no-op and drops, leaving only the re-add.
        let ops = g.replay_ops("All Mail");
        assert_eq!(g.pending("All Mail"), [(1, g.label("Work", true))]);
        assert!(ops[0].superseded.is_empty());
        assert_eq!(g.state(m1).2, ["INBOX", "Important", "Work"]);
        // Failing the remaining op reverts the message to its initial labels.
        g.write(|db| db.ops().failed(g.f["All Mail"], &ops, "NO"));
        assert_eq!(g.state(m1).2, ["INBOX", "Important"]);
        assert_eq!(g.count("Work"), (0, 0));
    }

    #[test]
    fn a_label_change_waits_for_the_move_out_of_trash() {
        let g = gmail();
        let (m2, f) = (g.message(2), &g.f);
        g.write(|db| {
            db.ops()
                .move_messages(&[m2], Some(f["Trash"]), f["INBOX"], 0)
        });
        assert_eq!(g.state(m2), ("All Mail", None, vec!["INBOX"]));
        assert_eq!(g.count("INBOX"), (2, 2));
        // Gmail applies label changes in `All Mail`, so the label waits on the move.
        assert_eq!(
            g.pending("Trash"),
            [(2, OpKind::Move { to: f["All Mail"] })]
        );
        let ops = g.replay_ops("Trash");
        g.write(|db| {
            db.ops().moved(
                f["Trash"],
                1,
                f["All Mail"],
                &ops,
                Some(&moved(1, &[(2, 50)])),
            )
        });
        assert_eq!(g.state(m2), ("All Mail", Some(50), vec!["INBOX"]));
        assert_eq!(g.pending("All Mail"), [(50, g.label("INBOX", true))]);

        // Failing the move also fails the waiting label ops (`-\Inbox` from `Trash` and `+\Work`).
        let m1 = g.message(1);
        g.write(|db| {
            db.ops().delete_messages(&[m1], DeleteMode::ToTrash, 0)?;
            db.ops()
                .move_messages(&[m1], Some(f["Trash"]), f["Work"], 0)
        });
        assert_eq!(g.state(m1), ("All Mail", None, vec!["Important", "Work"]));
        let ops = g.replay_ops("All Mail");
        let moving: Vec<ReplayOp> = ops.into_iter().filter(|op| op.uid == 1).collect();
        assert_eq!(moving.len(), 1, "{moving:?}");
        g.write(|db| db.ops().failed(f["All Mail"], &moving, "NO"));
        assert_eq!(
            g.state(m1),
            ("All Mail", Some(1), vec!["INBOX", "Important"])
        );
        let failed = g
            .store
            .read(|db| db.ops().list(None))
            .unwrap()
            .into_iter()
            .filter(|op| op.status == OpStatus::Failed)
            .count();
        assert_eq!(failed, 3);
    }

    /// The delete that waits for a refused move to Trash would do nothing in All Mail, where
    /// the message still is, and be settled as made.
    #[test]
    fn a_delete_fails_with_the_move_to_trash_it_waits_for() {
        let g = gmail();
        let (m1, f) = (g.message(1), &g.f);
        g.write(|db| db.ops().delete_messages(&[m1], DeleteMode::Permanent, 0));
        let ops = g.replay_ops("All Mail");
        let touched = g.write(|db| db.ops().failed(f["All Mail"], &ops, "NO"));
        assert_eq!(touched.refused, BTreeSet::from([g.account]));
        assert!(g.pending("All Mail").is_empty());
        let ops = g.store.read(|db| db.ops().list(None)).unwrap();
        let kinds: Vec<_> = ops.iter().map(|op| (op.kind, op.status)).collect();
        assert_eq!(
            kinds,
            [
                (OpKind::Move { to: f["Trash"] }, OpStatus::Failed),
                (OpKind::Delete, OpStatus::Failed)
            ]
        );
    }

    #[test]
    fn moved_back_while_the_move_to_trash_is_made_it_gets_inbox_again() {
        let g = gmail();
        let (m1, f) = (g.message(1), &g.f);
        g.write(|db| db.ops().delete_messages(&[m1], DeleteMode::ToTrash, 0));
        let in_flight = g.replay_ops("All Mail");
        g.write(|db| {
            db.ops()
                .move_messages(&[m1], Some(f["Trash"]), f["INBOX"], 0)
        });
        g.write(|db| {
            db.ops().moved(
                f["All Mail"],
                1,
                f["Trash"],
                &in_flight,
                Some(&moved(1, &[(1, 50)])),
            )
        });
        let back = g.replay_ops("Trash");
        g.write(|db| {
            db.ops().moved(
                f["Trash"],
                1,
                f["All Mail"],
                &back,
                Some(&moved(1, &[(50, 60)])),
            )
        });
        // Gmail stripped `\Inbox` on the move to `Trash`, so the return move must re-add it.
        assert!(
            g.pending("All Mail")
                .contains(&(60, g.label("INBOX", true))),
            "{:?}",
            g.pending("All Mail")
        );
    }

    #[test]
    fn dropped_rows_change_the_lists_that_showed_them() {
        let gone = |g: &Gmail, m| {
            g.store
                .read(|db| db.messages().location(m))
                .unwrap()
                .is_none()
        };
        let shown = |g: &Gmail, names: &[&str]| -> BTreeSet<_> {
            names.iter().map(|name| (g.account, g.f[name])).collect()
        };
        // Message in `Starred` and `Important` moved to `Trash`; server omits `COPYUID`.
        let g = gmail();
        let (m1, f) = (g.message(1), &g.f);
        g.write(|db| {
            db.ops()
                .set_flags(&[m1], Flags::FLAGGED, Flags::empty(), 0)?;
            db.ops().delete_messages(&[m1], DeleteMode::ToTrash, 0)
        });
        let ops: Vec<ReplayOp> = g
            .replay_ops("All Mail")
            .into_iter()
            .filter(|op| matches!(op.kind, ReplayKind::Move { .. }))
            .collect();
        let touched = g.write(|db| db.ops().moved(f["All Mail"], 1, f["Trash"], &ops, None));
        assert!(gone(&g, m1));
        assert_eq!(touched.shown, shown(&g, &["Important", "Starred"]));

        // A new `UIDVALIDITY` on the source folder drops the unplaced row the same way.
        let g = gmail();
        let (m1, f) = (g.message(1), &g.f);
        g.write(|db| db.ops().delete_messages(&[m1], DeleteMode::ToTrash, 0));
        let touched = g.write(|db| db.ops().end_generation(f["All Mail"], Some(2)));
        assert!(gone(&g, m1));
        assert_eq!(touched.shown, shown(&g, &["Important"]));
    }

    #[test]
    fn a_restore_cancelled_before_it_is_made_adds_no_inbox_in_trash() {
        let g = gmail();
        let (m2, f) = (g.message(2), &g.f);
        g.write(|db| {
            db.ops()
                .move_messages(&[m2], Some(f["Trash"]), f["INBOX"], 0)
        });
        g.write(|db| db.ops().delete_messages(&[m2], DeleteMode::ToTrash, 0));
        let ops = g.replay_ops("Trash");
        g.write(|db| db.ops().moved(f["Trash"], 1, f["Trash"], &ops, None));
        // Only the final `INBOX` removal replays, with the earlier add in `superseded`.
        assert_eq!(g.pending("Trash"), [(2, g.label("INBOX", false))]);
        assert_eq!(g.replay_ops("Trash")[0].settled().count(), 2);
    }
}
