//! Copies of the database for a backup, and what a restored one needs before it takes the
//! live one's place. See `docs/architecture/backup.md`.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use catmail_types::BackupCounts;
use rusqlite::types::Value;
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params_from_iter};

use super::to_latest;
use crate::{BUSY_TIMEOUT, Db, Error, Result, Store, private};

/// The tables a settings backup carries: what no server has. A test sorts every table
/// of the schema into these or [`CACHE`].
const KEPT: &[&str] = &[
    "accounts",
    "identities",
    // For what the rest refers to by id (a rule's target, a draft's copy on the server);
    // without their cursors, see `forget_what_was_synced`.
    "folders",
    "rules",
    "blocked_senders",
    "drafts",
    "draft_attachments",
    "draft_uploads",
    "outbox",
];

/// What a sync brings back, and what only means something beside it: the changes waiting
/// to reach the server changed the mail kept here, which is not in the copy.
#[cfg(test)]
const CACHE: &[&str] = &[
    "messages",
    "message_labels",
    "message_bodies",
    "attachments",
    "prefetch_failures",
    "prefetch_usage",
    "pending_ops",
    "messages_fts",
];

/// Columns of [`KEPT`] tables that point into [`CACHE`] ones, emptied in the copy (a test
/// checks none is missing), and the folders' cursors: a cursor promises that the mail
/// below it is kept, and none is, so with it that mail would never be fetched again.
/// The counts are the triggers' to keep, of mail that isn't there.
const FORGET_WHAT_WAS_SYNCED: &str = "
    UPDATE drafts SET reply_to_message_id = NULL;
    UPDATE folders SET uidvalidity = NULL, uidnext = NULL, highest_modseq = NULL,
                       last_synced_at = NULL, unread_count = 0, total_count = 0;";

#[cfg(test)]
const EMPTIED: &[(&str, &str)] = &[("drafts", "reply_to_message_id")];

impl Store {
    /// Writes a database holding what no server has, as it is at one moment, to the new
    /// file `dest`, and runs `f` on it before it is closed. One file, without a WAL.
    /// On a connection of its own: writes and other reads go on meanwhile.
    ///
    /// The ids are the ones here, and the next ones too (a restored database hands out
    /// none that this one used).
    pub fn snapshot_settings<T>(
        &self,
        dest: &Path,
        f: impl FnOnce(&Db<'_>) -> Result<T>,
    ) -> Result<T> {
        let mut source = Connection::open_with_flags(
            &self.inner.path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        source.busy_timeout(BUSY_TIMEOUT)?;
        // One snapshot for every table.
        let source = source.transaction_with_behavior(TransactionBehavior::Deferred)?;

        private::new_file(dest)?;
        let mut copy = Connection::open(dest)?;
        // As `Store::open`: before anything is written.
        copy.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        to_latest(&mut copy)?;
        // Rows arrive table by table, and some point at mail that isn't copied; checked
        // once all are in.
        copy.pragma_update(None, "foreign_keys", false)?;
        let tx = copy.transaction()?;
        for table in KEPT {
            copy_table(&source, &tx, table)?;
        }
        tx.execute_batch("DELETE FROM sqlite_sequence")?;
        copy_rows(&source, &tx, "sqlite_sequence", &["name", "seq"])?;
        tx.execute_batch(FORGET_WHAT_WAS_SYNCED)?;
        check_foreign_keys(&tx)?;
        let out = f(&Db { conn: &tx })?;
        tx.commit()?;
        copy.close().map_err(|(_, e)| e)?;
        Ok(out)
    }

    /// Checks a database that came from elsewhere (a backup) before it is used: that the
    /// file is sound and no row points at one that isn't there. Lets it shrink as rows
    /// are deleted, if it was made unable to (see [`Store::open`]).
    pub fn check(&self) -> Result<()> {
        let conn = self.conn();
        let found: String = conn.query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))?;
        if found != "ok" {
            return Err(Error::Invalid(format!("the database is damaged: {found}")));
        }
        check_foreign_keys(&conn)?;
        let auto_vacuum: u32 = conn.pragma_query_value(None, "auto_vacuum", |r| r.get(0))?;
        // 2 is INCREMENTAL. It was asked for on opening; only a VACUUM puts it in place.
        if auto_vacuum != 2 {
            conn.execute_batch("VACUUM")?;
        }
        Ok(())
    }

    /// Closes the database, leaving all of it in its one file: for a file about to be
    /// moved, whose WAL would stay behind. Fails if a clone of the store is still held.
    pub fn close(self) -> Result<()> {
        let inner = Arc::into_inner(self.inner)
            .ok_or_else(|| Error::Conflict("the database is still in use".into()))?;
        // The readers first: the last connection to close folds the WAL in, which a
        // read-only one can't.
        drop(inner.readers);
        let writer = inner
            .writer
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        writer.close().map_err(|(_, e)| e)?;
        Ok(())
    }
}

impl Db<'_> {
    /// Every keyring entry a row names: the accounts', and those of the sending addresses
    /// with a login of their own.
    pub fn secret_keys(&self) -> Result<HashSet<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT secret_key FROM accounts
             UNION SELECT secret_key FROM identities WHERE secret_key IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// How many of each thing a settings backup carries there are, for its manifest. The
    /// files are the caller's to count.
    pub fn backup_counts(&self) -> Result<BackupCounts> {
        let count = |table: &str| -> Result<u64> {
            let sql = format!("SELECT count(*) FROM {table}");
            let count: i64 = self.conn.query_row(&sql, [], |r| r.get(0))?;
            Ok(count as u64)
        };
        Ok(BackupCounts {
            identities: count("identities")?,
            rules: count("rules")?,
            blocked_senders: count("blocked_senders")?,
            drafts: count("drafts")?,
            outbox: count("outbox")?,
            blobs: 0,
        })
    }
}

/// The table's columns that hold values: not the generated ones.
fn columns(conn: &Connection, table: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT name FROM pragma_table_info(?1) ORDER BY cid")?;
    let rows = stmt.query_map([table], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn copy_table(source: &Connection, copy: &Connection, table: &str) -> Result<()> {
    let columns = columns(copy, table)?;
    let columns: Vec<&str> = columns.iter().map(String::as_str).collect();
    copy_rows(source, copy, table, &columns)
}

fn copy_rows(source: &Connection, copy: &Connection, table: &str, columns: &[&str]) -> Result<()> {
    let names = columns.join(", ");
    let values = vec!["?"; columns.len()].join(", ");
    let mut select = source.prepare(&format!("SELECT {names} FROM {table}"))?;
    let mut insert = copy.prepare(&format!("INSERT INTO {table} ({names}) VALUES ({values})"))?;
    let mut rows = select.query([])?;
    while let Some(row) = rows.next()? {
        let values = (0..columns.len()).map(|i| row.get::<_, Value>(i));
        let values = values.collect::<rusqlite::Result<Vec<_>>>()?;
        insert.execute(params_from_iter(values))?;
    }
    Ok(())
}

fn check_foreign_keys(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare("PRAGMA foreign_key_check")?;
    let mut rows = stmt.query([])?;
    match rows.next()? {
        Some(row) => {
            let table: String = row.get(0)?;
            Err(Error::Invalid(format!(
                "the database is damaged: a row of {table} points at one that isn't there"
            )))
        }
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use catmail_types::{DraftContent, NewIdentity, Security, ServerConfig};
    use rusqlite::params;

    use super::super::SCHEMA_VERSION;
    use super::*;
    use crate::test_util::{self, TestStore};

    fn tables(conn: &Connection) -> Vec<String> {
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_schema
                 WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
            )
            .unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    /// An FTS table's own tables go with it.
    fn is_cache(table: &str) -> bool {
        CACHE.contains(&table) || table.starts_with("messages_fts_")
    }

    /// A snapshot of `store`, opened as a store of its own.
    fn snapshot(store: &Store) -> TestStore {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catmail.db");
        store.snapshot_settings(&path, |_| Ok(())).unwrap();
        TestStore::at(dir, &path)
    }

    fn count(store: &Store, table: &str) -> i64 {
        let sql = format!("SELECT count(*) FROM {table}");
        store
            .read(|db| Ok(db.conn.query_row(&sql, [], |r| r.get(0))?))
            .unwrap()
    }

    #[test]
    fn every_table_is_carried_or_left_out_on_purpose() {
        // A migration's new table belongs in KEPT (a backup without it loses what the
        // user made) or in CACHE (a sync brings it back).
        let store = test_util::store();
        for table in tables(&store.conn()) {
            let kept = KEPT.contains(&table.as_str());
            assert!(
                kept != is_cache(&table),
                "{table} is in neither KEPT nor CACHE, or in both"
            );
        }
        let all = tables(&store.conn());
        for table in KEPT.iter().chain(CACHE) {
            assert!(all.iter().any(|t| t == table), "no table {table}");
        }
    }

    #[test]
    fn what_points_at_mail_left_out_is_emptied() {
        let store = test_util::store();
        let conn = store.conn();
        for table in KEPT {
            let mut stmt = conn
                .prepare("SELECT \"table\", \"from\" FROM pragma_foreign_key_list(?1)")
                .unwrap();
            let keys: Vec<(String, String)> = stmt
                .query_map([table], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            for (target, column) in keys {
                if !is_cache(&target) {
                    continue;
                }
                assert!(
                    EMPTIED.contains(&(table, column.as_str())),
                    "{table}.{column} points at {target}, which a settings backup leaves out"
                );
                assert!(
                    FORGET_WHAT_WAS_SYNCED.contains(&format!("UPDATE {table} SET {column} = NULL")),
                    "{table}.{column} is not emptied"
                );
            }
        }
    }

    #[test]
    fn a_snapshot_holds_what_no_server_has_and_no_mail() {
        let store = test_util::store();
        let (account, folders) = test_util::gmail(&store);
        let inbox = folders["INBOX"];
        let all = folders["[Gmail]/All Mail"];
        store
            .write(|db| {
                db.conn.execute(
                    "INSERT INTO messages (account_id, folder_id, uid, subject)
                     VALUES (?1, ?2, 7, 'kept on the server')",
                    params![account.0, all.0],
                )?;
                db.conn.execute(
                    "UPDATE folders SET uidnext = 8, highest_modseq = 40, last_synced_at = 5
                     WHERE id = ?1",
                    [all.0],
                )?;
                let message = db.conn.last_insert_rowid();
                let draft = db
                    .drafts()
                    .insert(account, None, &DraftContent::default(), None, 1)?;
                db.conn.execute(
                    "UPDATE drafts SET reply_to_message_id = ?1 WHERE id = ?2",
                    params![message, draft.0],
                )?;
                db.conn.execute(
                    "INSERT INTO blocked_senders (address) VALUES ('spam@example.com')",
                    [],
                )?;
                Ok(())
            })
            .unwrap();

        let copy = snapshot(&store);
        assert_eq!(count(&copy, "accounts"), 1);
        assert_eq!(count(&copy, "identities"), 1);
        assert_eq!(count(&copy, "folders"), count(&store, "folders"));
        assert_eq!(count(&copy, "drafts"), 1);
        assert_eq!(count(&copy, "blocked_senders"), 1);
        assert_eq!(count(&copy, "messages"), 0);
        // The ids are the same, so what refers to a folder still finds it.
        let ids = |store: &Store| store.read(|db| db.folders().list(account)).unwrap();
        let kept: Vec<_> = ids(&copy).iter().map(|f| (f.id, f.name.clone())).collect();
        let was: Vec<_> = ids(&store).iter().map(|f| (f.id, f.name.clone())).collect();
        assert_eq!(kept, was);
        assert!(kept.iter().any(|(id, _)| *id == inbox));

        let cursors: (Option<i64>, Option<i64>, Option<i64>, Option<i64>, i64) = copy
            .read(|db| {
                Ok(db.conn.query_row(
                    "SELECT uidvalidity, uidnext, highest_modseq, last_synced_at, total_count
                     FROM folders WHERE id = ?1",
                    [all.0],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )?)
            })
            .unwrap();
        assert_eq!(cursors, (None, None, None, None, 0));
        let reply_to: Option<i64> = copy
            .read(|db| {
                Ok(db
                    .conn
                    .query_row("SELECT reply_to_message_id FROM drafts", [], |r| r.get(0))?)
            })
            .unwrap();
        assert_eq!(reply_to, None);
        copy.check().unwrap();
    }

    #[test]
    fn a_snapshot_is_one_file_that_shrinks_and_has_this_schema() {
        let store = test_util::store();
        test_util::account(&store, "a@example.com");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catmail.db");
        let counts = store
            .snapshot_settings(&path, |db| db.backup_counts())
            .unwrap();
        assert_eq!(counts.identities, 1);
        let files: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|f| f.unwrap().file_name())
            .collect();
        assert_eq!(files, ["catmail.db"], "no journal or WAL beside it");
        let conn = Connection::open(&path).unwrap();
        let pragma =
            |name: &str| -> u32 { conn.pragma_query_value(None, name, |r| r.get(0)).unwrap() };
        assert_eq!(pragma("user_version"), SCHEMA_VERSION);
        assert_eq!(pragma("auto_vacuum"), 2, "INCREMENTAL");
    }

    #[test]
    fn a_restored_database_hands_out_no_id_the_old_one_used() {
        let store = test_util::store();
        let first = test_util::account(&store, "a@example.com");
        store.write(|db| db.accounts().delete(first)).unwrap();
        let copy = snapshot(&store);
        let second = test_util::account(&copy, "b@example.com");
        assert!(second.0 > first.0, "{second} after {first}");
    }

    #[test]
    fn a_snapshot_names_the_keyring_entries_its_rows_do() {
        let store = test_util::store();
        let account = test_util::account(&store, "a@example.com");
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
        store
            .write(|db| db.identities().insert(account, &new, "key:news", None))
            .unwrap();
        let copy = snapshot(&store);
        let mut keys: Vec<_> = copy
            .read(|db| db.secret_keys())
            .unwrap()
            .into_iter()
            .collect();
        keys.sort();
        assert_eq!(keys, ["key:a@example.com", "key:news"]);
    }

    #[test]
    fn a_damaged_database_is_told_apart() {
        let store = test_util::store();
        let account = test_util::account(&store, "a@example.com");
        store.check().unwrap();
        // As a file put together by hand might be: a folder of no account.
        {
            let conn = store.conn();
            conn.pragma_update(None, "foreign_keys", false).unwrap();
            conn.execute(
                "INSERT INTO folders (account_id, remote_name, name) VALUES (?1, 'x', 'x')",
                [account.0 + 1],
            )
            .unwrap();
            conn.pragma_update(None, "foreign_keys", true).unwrap();
        }
        let err = store.check().unwrap_err();
        assert!(err.to_string().contains("folders"), "{err}");
    }

    #[test]
    fn a_closed_store_leaves_one_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catmail.db");
        let store = Store::open(&path).unwrap();
        test_util::account(&store, "a@example.com");
        let clone = store.clone();
        assert!(clone.close().is_err(), "still held");
        // The failed close let go of its own handle only.
        store.close().unwrap();
        let mut files: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|f| f.unwrap().file_name())
            .collect();
        files.sort();
        assert_eq!(files, ["catmail.db"]);
        let again = Store::open(&path).unwrap();
        assert_eq!(count(&again, "accounts"), 1);
    }
}
