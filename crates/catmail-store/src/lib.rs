//! Local persistence for catmail: the SQLite database and the on-disk blob store.
//!
//! Everything here is synchronous. `catmail-core` calls into it from blocking tasks.

#![forbid(unsafe_code)]

mod accounts;
mod blob;
mod cascade;
mod columns;
mod drafts;
mod error;
mod folders;
mod identities;
mod messages;
mod ops;
mod outbox;
mod private;
mod schema;
mod touched;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use catmail_types::BlobHash;
use rusqlite::{Connection, OpenFlags, TransactionBehavior};

pub use accounts::Accounts;
pub use blob::{BlobStore, remove_if_exists};
pub use cascade::{DeletedIdentity, Reconciled};
pub use drafts::{
    DraftOriginal, DraftReply, DraftSnapshot, DraftSource, DraftUpload, Drafts, NewDraftAttachment,
    OriginalCopy, UploadDue,
};
pub use error::{Error, Result};
pub use folders::{FolderSyncState, Folders, RemoteFolder};
pub use identities::{Identities, Sending, SmtpAnnounced};
pub use messages::{
    AttachmentSource, Attachments, Candidates, MessageLocation, Messages, NewAttachment, NewBody,
    NewMessage, Prefetch, StaleBody, Upserted, Usage, WordsFound,
};
pub use ops::rules::{Rules, RulesRun};
pub use ops::{CopyCheckpoint, Moved, PendingOps, ReplayFolder, ReplayKind, ReplayOp};
pub use outbox::{NewOutboxEntry, Outbox, OutboxJob};
pub use private::{create_private_dir, private_file_options};
pub use schema::{Rekeyed, SCHEMA_VERSION, SecretUses, schema_version_of};
pub use touched::Touched;

/// Union of every `*_blob_hash` column (a test verifies that none are missing).
const BLOB_REFERENCES: &str = "
    SELECT raw_blob_hash AS hash FROM message_bodies WHERE raw_blob_hash IS NOT NULL
    UNION ALL SELECT blob_hash FROM attachments WHERE blob_hash IS NOT NULL
    UNION ALL SELECT blob_hash FROM draft_attachments
    UNION ALL SELECT raw_blob_hash FROM outbox";

/// Number of pooled read-only connections opened with the store; additional concurrent
/// reads block until one is returned.
const READERS: usize = 4;

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum WAL file size retained after a checkpoint (64 MiB).
const JOURNAL_SIZE_LIMIT: i64 = 64 << 20;

/// Number of free pages [`Store::release_free_pages`] returns to the OS per lock
/// acquisition (16 MiB worth of 4 KiB pages) so other writes can interleave.
const RELEASED_AT_ONCE: u64 = 4096;

/// How many messages `Store::group_stored` groups per transaction.
const GROUPED_AT_ONCE: usize = 2000;

/// Handle to the SQLite database. Cheap to clone.
///
/// All access goes through [`Store::read`] or [`Store::write`], which pass the closure a
/// [`Db`] whose repositories share one transaction. Multi-table updates (such as a local
/// edit and its `pending_ops` row, or synced messages and the folder cursor) therefore
/// commit atomically or roll back together.
///
/// Uses one mutex-guarded write connection and a pool of read-only connections. Reads
/// (such as the message list) therefore do not wait behind a sync batch's write
/// transaction; WAL mode gives each read the latest committed snapshot. Closures must
/// never call back into the same `Store`: nested writes deadlock, a read inside a write
/// misses uncommitted changes, and nested reads can exhaust the connection pool.
#[derive(Clone)]
pub struct Store {
    inner: Arc<Inner>,
}

struct Inner {
    /// Path to the database file, used to open separate snapshot connections.
    path: PathBuf,
    // Declared first so readers drop first: the last connection to close checkpoints the WAL,
    // which a read-only connection cannot do.
    readers: Readers,
    writer: Mutex<Connection>,
}

struct Readers {
    idle: Mutex<Vec<Connection>>,
    returned: Condvar,
}

impl Readers {
    fn open(path: &Path) -> Result<Self> {
        let open = || -> Result<Connection> {
            // Open read-only so any accidental write inside a `read` closure fails immediately
            // instead of acquiring a write lock.
            let conn = Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            conn.busy_timeout(BUSY_TIMEOUT)?;
            Ok(conn)
        };
        Ok(Self {
            idle: Mutex::new((0..READERS).map(|_| open()).collect::<Result<_>>()?),
            returned: Condvar::new(),
        })
    }

    /// Lends an idle read connection, blocking until one is returned if all are in use.
    fn get(&self) -> Reader<'_> {
        let mut idle = self
            .returned
            .wait_while(lock(&self.idle), |idle| idle.is_empty())
            .unwrap_or_else(PoisonError::into_inner);
        Reader {
            readers: self,
            conn: idle.pop(),
        }
    }
}

/// A pooled read connection, returned to the pool when dropped.
struct Reader<'r> {
    readers: &'r Readers,
    /// `Some` while checked out; `None` once returned on drop.
    conn: Option<Connection>,
}

impl Reader<'_> {
    fn conn(&mut self) -> &mut Connection {
        self.conn.as_mut().expect("lent out while idle")
    }
}

impl Drop for Reader<'_> {
    fn drop(&mut self) {
        // The transaction guard already rolled back or ended on drop, including during a panic.
        if let Some(conn) = self.conn.take() {
            lock(&self.readers.idle).push(conn);
            self.readers.returned.notify_one();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Any panic while holding the lock drops the transaction guard and rolls back
    // uncommitted work, so the connection stays consistent.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Repositories bound to a single connection and transaction. Multi-repository
/// cascades live on `Db` directly (see `cascade`).
pub struct Db<'c> {
    conn: &'c Connection,
}

impl<'c> Db<'c> {
    pub fn accounts(&self) -> Accounts<'c> {
        Accounts::new(self.conn)
    }

    pub fn folders(&self) -> Folders<'c> {
        Folders::new(self.conn)
    }

    /// Returns a fresh [`Messages`] handle with its own
    /// [`touched_folders`](Messages::touched_folders) buffer. Reuse the same handle across
    /// mutations before reading `touched_folders`, because a new `Messages` starts empty.
    pub fn messages(&self) -> Messages<'c> {
        Messages::new(self.conn)
    }

    pub fn attachments(&self) -> Attachments<'c> {
        Attachments::new(self.conn)
    }

    pub fn drafts(&self) -> Drafts<'c> {
        Drafts::new(self.conn)
    }

    pub fn identities(&self) -> Identities<'c> {
        Identities::new(self.conn)
    }

    pub fn outbox(&self) -> Outbox<'c> {
        Outbox::new(self.conn)
    }

    pub fn ops(&self) -> PendingOps<'c> {
        PendingOps::new(self.conn)
    }

    /// Runs `f` inside a savepoint and rolls back all changes afterward while keeping its
    /// return value. Used inside a write transaction to preview a change without modifying the
    /// surrounding transaction.
    pub fn rolled_back<T>(&self, f: impl FnOnce(&Db<'_>) -> Result<T>) -> Result<T> {
        self.conn.execute_batch("SAVEPOINT rolled_back")?;
        let out = f(self);
        self.conn
            .execute_batch("ROLLBACK TO rolled_back; RELEASE rolled_back")?;
        out
    }

    pub fn prefetch(&self) -> Prefetch<'c> {
        Prefetch::new(self.conn)
    }

    pub fn rules(&self) -> Rules<'c> {
        Rules::new(self.conn)
    }

    /// Returns every blob hash referenced by any table, for [`BlobStore::collect_garbage`].
    /// Add every new `*_blob_hash` column to `BLOB_REFERENCES` so GC does not delete live blobs.
    pub fn blob_references(&self) -> Result<HashSet<BlobHash>> {
        let mut stmt = self.conn.prepare(BLOB_REFERENCES)?;
        let rows = stmt.query_map([], |r| columns::parse_text(r, "hash"))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

impl Store {
    /// Opens or creates the database at `path` and migrates it to the latest schema. Sets
    /// permissions on the database and its WAL files so only the current user can read them.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        private::new_file(path)?;
        // SQLite copies the main database's mode when creating WAL files, but pre-existing WAL
        // files from an earlier session keep their old permissions.
        for suffix in ["", "-wal", "-shm"] {
            let mut file = path.as_os_str().to_owned();
            file.push(suffix);
            private::make_private(Path::new(&file))?;
        }
        let mut conn = Connection::open(path)?;
        // Set incremental auto_vacuum before writing any data (switching an existing database
        // requires a full VACUUM). SQLite tracks page locations so `release_free_pages` can
        // shrink the file later without moving pages until requested.
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // `NORMAL` commits survive app crashes, not power loss; see `write_durable`.
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        // Zero deleted rows and freed pages so deleted accounts or messages leave no text in
        // the file. This adds WAL writes for freed pages, including FTS merges.
        conn.pragma_update(None, "secure_delete", true)?;
        // Cap the WAL size after checkpoints. Otherwise the WAL keeps the peak size of the
        // largest transaction (for example, hundreds of MB when deleting an account) forever.
        conn.pragma_update(None, "journal_size_limit", JOURNAL_SIZE_LIMIT)?;
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        schema::to_latest(&mut conn)?;
        Self::group_stored(&mut conn)?;
        Ok(Self {
            inner: Arc::new(Inner {
                path: path.to_path_buf(),
                // Open readers after migrating so no reader ever observes an older schema.
                readers: Readers::open(path)?,
                writer: Mutex::new(conn),
            }),
        })
    }

    /// Groups the messages stored before messages had conversations (migration 0003), from
    /// the headers they were stored with, before anything can read them.
    ///
    /// Not part of the migration, so that it runs the code and the schema of today, and
    /// commits as it goes: stopped halfway, it goes on at the next open. With nothing to
    /// group it reads one index entry.
    fn group_stored(conn: &mut Connection) -> Result<()> {
        while Self::transact(conn, |db| db.messages().group_some(GROUPED_AT_ONCE))?
            == GROUPED_AT_ONCE
        {}
        Ok(())
    }

    /// Runs `f` against a consistent read-only snapshot. Every query sees the database state
    /// as of the first query (at least everything committed before this call). Does not block
    /// on active write transactions.
    pub fn read<T>(&self, f: impl FnOnce(&Db<'_>) -> Result<T>) -> Result<T> {
        let mut reader = self.inner.readers.get();
        // Dropped without commit: the read-only transaction ends automatically.
        let tx = reader
            .conn()
            .transaction_with_behavior(TransactionBehavior::Deferred)?;
        f(&Db { conn: &tx })
    }

    /// Runs `f` in a write transaction, committing only if `f` returns `Ok`.
    ///
    /// Emit change events only after this returns, never inside `f`: changes are not visible
    /// until commit.
    pub fn write<T>(&self, f: impl FnOnce(&Db<'_>) -> Result<T>) -> Result<T> {
        Self::transact(&mut self.conn(), f)
    }

    /// Like [`write`](Self::write), but syncs the commit to disk before returning so it
    /// survives OS crashes and power loss (along with earlier commits). Use before
    /// irreversible steps such as sending the final SMTP dot.
    pub fn write_durable<T>(&self, f: impl FnOnce(&Db<'_>) -> Result<T>) -> Result<T> {
        let mut conn = self.conn();
        conn.pragma_update(None, "synchronous", "FULL")?;
        let out = Self::transact(&mut conn, f);
        // If restoring `NORMAL` fails, subsequent commits remain durable at a small speed cost.
        let _ = conn.pragma_update(None, "synchronous", "NORMAL");
        out
    }

    fn transact<T>(conn: &mut Connection, f: impl FnOnce(&Db<'_>) -> Result<T>) -> Result<T> {
        // Use `IMMEDIATE` to acquire the write lock up front instead of failing on lock upgrade.
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let out = f(&Db { conn: &tx })?;
        tx.commit()?;
        Ok(out)
    }

    /// Returns free pages from deletions back to the OS filesystem so the database file
    /// shrinks. Without this, SQLite keeps freed pages indefinitely (such as space from a
    /// deleted account). Releases a few pages per transaction so other writes can interleave,
    /// and returns the number of bytes reclaimed.
    pub fn release_free_pages(&self) -> Result<u64> {
        let free = |conn: &Connection| -> Result<u64> {
            Ok(conn.pragma_query_value(None, "freelist_count", |r| r.get::<_, u32>(0))? as u64)
        };
        let mut released = 0;
        loop {
            let conn = self.conn();
            let before = free(&conn)?;
            if before == 0 {
                break;
            }
            conn.execute_batch(&format!("PRAGMA incremental_vacuum({RELEASED_AT_ONCE})"))?;
            let after = free(&conn)?;
            // No pages freed: databases created before `auto_vacuum` was enabled cannot shrink.
            if after >= before {
                break;
            }
            released += before - after;
        }
        let page_size: u32 = self
            .conn()
            .pragma_query_value(None, "page_size", |r| r.get(0))?;
        Ok(released * page_size as u64)
    }

    /// Acquires the write connection lock.
    fn conn(&self) -> MutexGuard<'_, Connection> {
        lock(&self.inner.writer)
    }
}

#[cfg(test)]
pub(crate) mod test_util {
    use std::collections::HashMap;

    use catmail_types::{
        AccountAuth, AccountId, FolderId, FolderKind, FolderRole, MessageId, NewAccount, Security,
        ServerConfig,
    };
    use tempfile::TempDir;

    use crate::{RemoteFolder, Store};

    /// Temporary database deleted on drop. Uses a real file instead of in-memory storage so
    /// pooled read connections open the same database.
    pub(crate) struct TestStore {
        store: Store,
        _dir: TempDir,
    }

    impl TestStore {
        /// Wraps the database at `path` inside `dir`, keeping `dir` alive until drop.
        pub(crate) fn at(dir: TempDir, path: &std::path::Path) -> Self {
            Self {
                store: Store::open(path).unwrap(),
                _dir: dir,
            }
        }
    }

    impl std::ops::Deref for TestStore {
        type Target = Store;

        fn deref(&self) -> &Store {
            &self.store
        }
    }

    pub(crate) fn store() -> TestStore {
        let dir = tempfile::tempdir().unwrap();
        TestStore {
            store: Store::open(&dir.path().join("catmail.db")).unwrap(),
            _dir: dir,
        }
    }

    pub(crate) fn count(store: &Store, table: &str) -> i64 {
        let sql = format!("SELECT count(*) FROM {table}");
        store
            .read(|db| Ok(db.conn.query_row(&sql, [], |r| r.get(0))?))
            .unwrap()
    }

    pub(crate) fn message_id(store: &Store, folder: FolderId, uid: u32) -> MessageId {
        store
            .read(|db| {
                Ok(db.conn.query_row(
                    "SELECT id FROM messages WHERE folder_id = ?1 AND uid IS ?2",
                    rusqlite::params![folder.0, uid],
                    |r| Ok(MessageId(r.get(0)?)),
                )?)
            })
            .unwrap()
    }

    pub(crate) fn account(store: &Store, email: &str) -> AccountId {
        let server = ServerConfig {
            host: "localhost".into(),
            port: 993,
            security: Security::Tls,
        };
        let new = NewAccount {
            email: email.into(),
            display_name: None,
            username: email.into(),
            imap: server.clone(),
            smtp: server,
        };
        store
            .write(|db| db.insert_account(&new, AccountAuth::Password, &format!("key:{email}")))
            .unwrap()
            .id
    }

    /// Creates a Gmail account and returns its folder map: All Mail, Trash, and Spam are
    /// locations (`UIDVALIDITY = 1`), and all other mailboxes are labels.
    pub(crate) fn gmail(store: &Store) -> (AccountId, HashMap<&'static str, FolderId>) {
        let account = account(store, "a@gmail.com");
        let mailboxes = [
            ("INBOX", Some(FolderRole::Inbox), FolderKind::Label),
            (
                "[Gmail]/All Mail",
                Some(FolderRole::All),
                FolderKind::Location,
            ),
            (
                "[Gmail]/Trash",
                Some(FolderRole::Trash),
                FolderKind::Location,
            ),
            ("[Gmail]/Spam", Some(FolderRole::Junk), FolderKind::Location),
            (
                "[Gmail]/Important",
                Some(FolderRole::Important),
                FolderKind::Label,
            ),
            (
                "[Gmail]/Starred",
                Some(FolderRole::Flagged),
                FolderKind::Label,
            ),
            ("Work", None, FolderKind::Label),
        ];
        let remote: Vec<_> = mailboxes
            .iter()
            .map(|&(name, role, kind)| RemoteFolder {
                remote_name: name.into(),
                name: name.into(),
                delimiter: Some('/'),
                role,
                kind,
                selectable: true,
                inferiors: true,
            })
            .collect();
        let ids = store
            .write(|db| {
                db.reconcile_folders(account, &remote)?;
                let folders = db.folders().list(account)?;
                let mut ids = HashMap::new();
                for (name, _, kind) in mailboxes {
                    let id = folders.iter().find(|f| f.name == name).unwrap().id;
                    if kind == FolderKind::Location {
                        db.reset_uidvalidity(id, 1)?;
                    }
                    ids.insert(name, id);
                }
                Ok(ids)
            })
            .unwrap();
        (account, ids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed(conn: &Connection) {
        conn.execute_batch(
            "INSERT INTO accounts (id, email, username, imap_host, imap_port, imap_security,
                                   secret_key)
             VALUES (1, 'a@example.com', 'a', 'imap', 993, 'tls', 'ka'),
                    (2, 'b@example.com', 'b', 'imap', 993, 'tls', 'kb');
             INSERT INTO folders (id, account_id, remote_name, name, uidvalidity)
             VALUES (20, 1, 'INBOX', 'INBOX', 7),
                    (21, 2, 'INBOX', 'INBOX', 7);",
        )
        .unwrap();
    }

    fn is_constraint_violation(err: &rusqlite::Error) -> bool {
        err.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation)
    }

    #[cfg(unix)]
    #[test]
    fn database_files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catmail.db");
        let wal = dir.path().join("catmail.db-wal");
        // Simulate files left with permissive modes by an older version.
        for file in [&path, &wal] {
            std::fs::write(file, b"").unwrap();
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        let store = Store::open(&path).unwrap();
        store
            .write(|db| {
                seed(db.conn);
                Ok(())
            })
            .unwrap();
        for suffix in ["", "-wal", "-shm"] {
            let file = dir.path().join(format!("catmail.db{suffix}"));
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{suffix}: {mode:o}");
        }
    }

    #[test]
    fn deleted_content_is_overwritten() {
        let store = test_util::store();
        let secure_delete: i64 = store
            .conn()
            .pragma_query_value(None, "secure_delete", |r| r.get(0))
            .unwrap();
        assert_eq!(secure_delete, 1);
    }

    #[test]
    fn the_wal_has_a_size_limit() {
        let store = test_util::store();
        let limit: i64 = store
            .conn()
            .pragma_query_value(None, "journal_size_limit", |r| r.get(0))
            .unwrap();
        assert_eq!(limit, JOURNAL_SIZE_LIMIT);
    }

    #[test]
    fn free_pages_are_released() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catmail.db");
        let store = Store::open(&path).unwrap();
        // 100 messages exceed the page count released in a single incremental vacuum step.
        let text = "x".repeat(200_000);
        assert!(100 * text.len() as u64 > RELEASED_AT_ONCE * 4096);
        store
            .write(|db| {
                seed(db.conn);
                for id in 1..=100 {
                    db.conn.execute(
                        "INSERT INTO messages (id, account_id, folder_id, uid) VALUES (?1, 1, 20, ?1)",
                        [id],
                    )?;
                    db.conn.execute(
                        "INSERT INTO message_bodies (message_id, text_plain) VALUES (?1, ?2)",
                        rusqlite::params![id, text],
                    )?;
                }
                Ok(())
            })
            .unwrap();
        let size = || {
            // Checkpoint so the file size reflects freed pages.
            store
                .conn()
                .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
                .unwrap();
            std::fs::metadata(&path).unwrap().len()
        };
        let full = size();
        assert_eq!(store.release_free_pages().unwrap(), 0, "none free yet");

        store
            .write(|db| Ok(db.conn.execute("DELETE FROM accounts WHERE id = 1", [])?))
            .unwrap();
        assert_eq!(size(), full, "SQLite keeps the pages");
        let released = store.release_free_pages().unwrap();
        assert!(released > 100 * text.len() as u64, "{released} of {full}");
        // The pointer-map pages tracking freed pages are released too.
        assert!(size() <= full - released);
        assert_eq!(store.release_free_pages().unwrap(), 0);
        // Verify that remaining data is intact.
        let check: String = store
            .conn()
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap();
        assert_eq!(check, "ok");
        assert_eq!(store.read(|db| db.accounts().list()).unwrap().len(), 1);
    }

    #[test]
    fn durable_writes_are_synced() {
        let store = test_util::store();
        let synchronous = |conn: &Connection| -> i64 {
            conn.pragma_query_value(None, "synchronous", |r| r.get(0))
                .unwrap()
        };
        let journal: String = store
            .conn()
            .pragma_query_value(None, "journal_mode", |r| r.get(0))
            .unwrap();
        assert_eq!(journal, "wal");
        // SQLite encodes `NORMAL` as 1 and `FULL` as 2.
        assert_eq!(store.write(|db| Ok(synchronous(db.conn))).unwrap(), 1);
        assert_eq!(
            store.write_durable(|db| Ok(synchronous(db.conn))).unwrap(),
            2
        );
        assert_eq!(synchronous(&store.conn()), 1, "only for that commit");
    }

    /// Verifies that body blob references come from their covering index without scanning rows.
    #[test]
    fn blob_references_of_bodies_come_from_their_index() {
        let store = test_util::store();
        let conn = store.conn();
        let plan: Vec<String> = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {BLOB_REFERENCES}"))
            .unwrap()
            .query_map([], |r| r.get(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(
            plan.iter()
                .any(|step| step.contains("COVERING INDEX message_bodies_raw")),
            "{plan:#?}"
        );
    }

    #[test]
    fn blob_references_cover_every_blob_column() {
        // GC deletes any blob whose column is missing from `BLOB_REFERENCES`.
        let store = test_util::store();
        let conn = store.conn();
        let columns: Vec<(String, String)> = conn
            .prepare(
                "SELECT m.name, p.name FROM sqlite_master m, pragma_table_info(m.name) p
                 WHERE m.type = 'table' AND p.name LIKE '%blob_hash'",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(columns.len(), 4, "{columns:?}");
        let sql = BLOB_REFERENCES
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        for (table, column) in columns {
            assert!(
                sql.contains(&format!("SELECT {column} FROM {table}"))
                    || sql.contains(&format!("SELECT {column} AS hash FROM {table}")),
                "{table}.{column} is not in BLOB_REFERENCES"
            );
        }
    }

    #[test]
    fn deleting_account_cascades_to_messages_and_fts() {
        let store = test_util::store();
        let conn = store.conn();
        seed(&conn);
        conn.execute_batch(
            "INSERT INTO messages (id, account_id, folder_id, uid, subject)
             VALUES (10, 1, 20, 1, 'hello world');
             INSERT INTO messages_fts (rowid, subject) VALUES (10, 'hello world');",
        )
        .unwrap();
        let hits = |conn: &Connection| -> i64 {
            conn.query_row(
                "SELECT count(*) FROM messages_fts WHERE messages_fts MATCH 'hello'",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(hits(&conn), 1);

        conn.execute("DELETE FROM accounts WHERE id = 1", [])
            .unwrap();
        assert_eq!(hits(&conn), 0);
        let messages: i64 = conn
            .query_row("SELECT count(*) FROM messages", [], |r| r.get(0))
            .unwrap();
        assert_eq!(messages, 0);
    }

    #[test]
    fn rows_cannot_reference_another_accounts_folder() {
        let store = test_util::store();
        let conn = store.conn();
        seed(&conn);
        // Folder 21 belongs to account 2.
        for sql in [
            "INSERT INTO messages (account_id, folder_id, uid) VALUES (1, 21, 1)",
            "INSERT INTO pending_ops (account_id, folder_id, uidvalidity, uid, kind)
             VALUES (1, 21, 7, 1, 'delete')",
            "INSERT INTO pending_ops (account_id, folder_id, uidvalidity, uid, kind,
                                      target_folder_id)
             VALUES (1, 20, 7, 1, 'move', 21)",
        ] {
            let err = conn.execute(sql, []).unwrap_err();
            assert!(is_constraint_violation(&err), "{sql}: {err}");
        }
        conn.execute(
            "INSERT INTO messages (account_id, folder_id, uid) VALUES (1, 20, 1)",
            [],
        )
        .unwrap();
    }

    /// The other composite `(id, account_id)` keys: each statement fails for account 1 naming
    /// account 2's row (id 2 or 21), and goes through naming its own (id 1 or 20), so that
    /// what fails it is the key and nothing else about the row.
    #[test]
    fn rows_cannot_reference_another_accounts_rows() {
        let store = test_util::store();
        let conn = store.conn();
        seed(&conn);
        conn.execute_batch(
            "INSERT INTO messages (id, account_id, folder_id, uid) VALUES (1, 1, 20, 1), (2, 2, 21, 1);
             INSERT INTO identities (id, account_id, email, username, smtp_host, smtp_port,
                                     smtp_security)
             VALUES (1, 1, 'a@example.com', 'a', 'smtp', 465, 'tls'),
                    (2, 2, 'b@example.com', 'b', 'smtp', 465, 'tls');
             INSERT INTO threads (id, account_id) VALUES (1, 1), (2, 2);",
        )
        .unwrap();
        for (what, sql, own, other) in [
            (
                "message_labels → messages",
                "INSERT INTO message_labels (message_id, folder_id, account_id, list_date)
                 VALUES (?1, 20, 1, 0)",
                1,
                2,
            ),
            (
                "message_labels → folders",
                "INSERT INTO message_labels (message_id, folder_id, account_id, list_date)
                 VALUES (1, ?1, 1, 0)",
                20,
                21,
            ),
            (
                "drafts → identities",
                "INSERT INTO drafts (account_id, identity_id) VALUES (1, ?1)",
                1,
                2,
            ),
            (
                "outbox → identities",
                "INSERT INTO outbox (account_id, identity_id, raw_blob_hash, message_id_hdr,
                                     subject, envelope_from, recipients_json)
                 VALUES (1, ?1, 'hash', 'id@example.com', '', 'a@example.com', '[]')",
                1,
                2,
            ),
            (
                "draft_uploads → folders",
                "INSERT INTO draft_uploads (account_id, folder_id, message_id_hdr, revision)
                 VALUES (1, ?1, 'id@example.com', 0)",
                20,
                21,
            ),
            (
                "thread_refs → threads",
                "INSERT INTO thread_refs (account_id, message_id_hdr, thread_id)
                 VALUES (1, 'id@example.com', ?1)",
                1,
                2,
            ),
            (
                "draft_originals → messages",
                "INSERT INTO draft_originals (message_id, account_id, revision)
                 VALUES (?1, 1, 0)",
                1,
                2,
            ),
        ] {
            let err = conn.execute(sql, [other]).unwrap_err();
            assert!(is_constraint_violation(&err), "{what}: {err}");
            // The label of the first case would collide with the second's.
            conn.execute("DELETE FROM message_labels", []).unwrap();
            conn.execute(sql, [own])
                .unwrap_or_else(|err| panic!("{what}, its own: {err}"));
        }
    }

    #[test]
    fn same_uid_in_two_folders_has_independent_flags() {
        let store = test_util::store();
        let conn = store.conn();
        seed(&conn);
        conn.execute_batch(
            "INSERT INTO folders (id, account_id, remote_name, name) VALUES (22, 1, 'Archive', 'Archive');
             INSERT INTO messages (account_id, folder_id, uid, flags) VALUES (1, 20, 5, 1);
             INSERT INTO messages (account_id, folder_id, uid, flags) VALUES (1, 22, 5, 0);",
        )
        .unwrap();
        let err = conn
            .execute(
                "INSERT INTO messages (account_id, folder_id, uid) VALUES (1, 20, 5)",
                [],
            )
            .unwrap_err();
        assert!(is_constraint_violation(&err), "{err}");
    }

    #[test]
    fn reads_do_not_wait_for_a_write() {
        use std::sync::mpsc;
        let store = test_util::store();
        test_util::account(&store, "a@example.com");
        // Hold the write open while spawning a read on this thread; a blocked read hits the
        // timeout instead of hanging the test.
        let (done, read) = mpsc::channel();
        let writer = std::thread::spawn({
            let store = store.clone();
            move || {
                store.write(|db| {
                    db.conn.execute("DELETE FROM accounts", [])?;
                    let seen = store.read(|db| db.accounts().list())?.len();
                    done.send(seen).unwrap();
                    Ok(())
                })
            }
        });
        let seen = read
            .recv_timeout(Duration::from_secs(5))
            .expect("the read waited for the write");
        assert_eq!(seen, 1, "the last committed snapshot");
        writer.join().unwrap().unwrap();
        assert!(store.read(|db| db.accounts().list()).unwrap().is_empty());
    }

    #[test]
    fn reads_cannot_write() {
        let store = test_util::store();
        let result = store.read(|db| {
            db.conn
                .execute("DELETE FROM accounts", [])
                .map_err(Error::from)
        });
        let Err(Error::Sqlite(err)) = result else {
            panic!("{result:?}");
        };
        assert_eq!(
            err.sqlite_error_code(),
            Some(rusqlite::ErrorCode::ReadOnly),
            "{err}"
        );
    }

    #[test]
    fn more_concurrent_reads_than_connections() {
        let store = test_util::store();
        test_util::account(&store, "a@example.com");
        let threads = 3 * READERS;
        let start = Arc::new(std::sync::Barrier::new(threads));
        let handles: Vec<_> = (0..threads)
            .map(|i| {
                let store = store.clone();
                let start = start.clone();
                std::thread::spawn(move || {
                    start.wait();
                    for j in 0..20 {
                        // Concurrent reads during commits must not fail with `SQLITE_BUSY`.
                        if i == 0 {
                            test_util::account(&store, &format!("{j}@example.com"));
                        }
                        assert!(!store.read(|db| db.accounts().list()).unwrap().is_empty());
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(
            lock(&store.inner.readers.idle).len(),
            READERS,
            "all returned"
        );
    }

    #[test]
    fn write_rolls_back_on_error() {
        let store = test_util::store();
        let result: Result<()> = store.write(|db| {
            db.conn.execute(
                "INSERT INTO accounts (email, username, imap_host, imap_port, imap_security,
                                       smtp_host, smtp_port, smtp_security, secret_key)
                 VALUES ('a@example.com', 'a', 'i', 993, 'tls', 's', 465, 'tls', 'k')",
                [],
            )?;
            Err(Error::AlreadyExists(
                "simulated failure after the first write".into(),
            ))
        });
        assert!(result.is_err());
        assert!(store.read(|db| db.accounts().list()).unwrap().is_empty());
    }
}
