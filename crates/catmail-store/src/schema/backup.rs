//! Database backup snapshots and validation for restored backups. See
//! `docs/architecture/backup.md`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use catmail_types::{AccountAuth, BackupCounts};
use rusqlite::types::Value;
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params_from_iter};

use super::to_latest;
use crate::{BUSY_TIMEOUT, Db, Error, Result, Store, private};

/// Tables included in a settings backup (state not stored on any server). A test verifies
/// that every table in the schema belongs to either `KEPT` or [`CACHE`].
const KEPT: &[&str] = &[
    "accounts",
    "identities",
    // Kept so references by ID (rules, draft copies) stay valid; cursors are cleared by
    // `FORGET_WHAT_WAS_SYNCED`.
    "folders",
    "rules",
    "blocked_senders",
    "drafts",
    "draft_attachments",
    "draft_uploads",
    "outbox",
];

/// Cached server state and dependent queues excluded from settings backups (pending ops
/// apply to cached messages that are not in the backup).
#[cfg(test)]
const CACHE: &[&str] = &[
    "messages",
    "message_labels",
    "message_bodies",
    "attachments",
    "prefetch_failures",
    "prefetch_usage",
    "pending_ops",
    // Refers to cached messages; without it the drafts taken from them are uploaded like
    // any other.
    "draft_originals",
    "messages_fts",
    // Derived from the headers of the cached messages.
    "threads",
    "thread_refs",
];

/// Clears [`KEPT`] columns that reference [`CACHE`] tables (verified by a test) and resets
/// folder sync cursors and counts. Keeping cursors without messages would prevent future
/// syncs from fetching older mail.
const FORGET_WHAT_WAS_SYNCED: &str = "
    UPDATE drafts SET reply_to_message_id = NULL;
    UPDATE folders SET uidvalidity = NULL, uidnext = NULL, highest_modseq = NULL,
                       last_synced_at = NULL, unread_count = 0, total_count = 0;";

#[cfg(test)]
const EMPTIED: &[(&str, &str)] = &[("drafts", "reply_to_message_id")];

const READ_ONLY: OpenFlags =
    OpenFlags::SQLITE_OPEN_READ_ONLY.union(OpenFlags::SQLITE_OPEN_NO_MUTEX);

impl Store {
    /// Opens a dedicated read-only connection so long snapshot copies do not block the main
    /// writer or pooled readers.
    fn own_reader(&self) -> Result<Connection> {
        let reader = Connection::open_with_flags(&self.inner.path, READ_ONLY)?;
        reader.busy_timeout(BUSY_TIMEOUT)?;
        Ok(reader)
    }

    /// Writes a settings-only backup (without cached mail or WAL files) at a single point in
    /// time to `dest`, then runs `f` on it before closing. Uses a dedicated connection so
    /// concurrent writes and reads proceed normally.
    ///
    /// Preserves `sqlite_sequence` so a restored database never reuses IDs already issued.
    pub fn snapshot_settings<T>(
        &self,
        dest: &Path,
        f: impl FnOnce(&Db<'_>) -> Result<T>,
    ) -> Result<T> {
        let mut source = self.own_reader()?;
        // Hold one consistent snapshot across all tables.
        let source = source.transaction_with_behavior(TransactionBehavior::Deferred)?;

        private::new_file(dest)?;
        let mut copy = Connection::open(dest)?;
        // Match `Store::open` by enabling incremental auto_vacuum before writing data.
        copy.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        to_latest(&mut copy)?;
        // Copy tables in arbitrary order (some reference omitted mail tables), then verify
        // foreign keys once all rows are in place.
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

    /// Writes a full vacuumed backup (including cached mail, without WAL files or free space)
    /// to `dest`, then runs `f` on it. Uses a dedicated connection so concurrent writes and
    /// reads proceed normally, though WAL checkpointing waits until the snapshot finishes.
    ///
    /// Polls `stop` periodically during the copy and aborts with an error if it returns `true`.
    pub fn snapshot_full<T>(
        &self,
        dest: &Path,
        stop: impl Fn() -> bool + Send + 'static,
        f: impl FnOnce(&Db<'_>) -> Result<T>,
    ) -> Result<T> {
        let mut source = self.own_reader()?;
        // Bind `dest` as a parameter rather than formatting it into SQL.
        let to = dest.to_str().ok_or_else(|| {
            Error::Invalid(format!("{} is no name for a database", dest.display()))
        })?;
        // Create the file with user-only permissions before `VACUUM INTO` populates it.
        private::new_file(dest)?;
        source.progress_handler(1000, Some(stop))?;
        source.execute("VACUUM INTO ?1", [to])?;
        drop(source);

        let copy = Connection::open_with_flags(dest, READ_ONLY)?;
        let out = f(&Db { conn: &copy })?;
        copy.close().map_err(|(_, e)| e)?;
        Ok(out)
    }

    /// Validates a restored database before use: checks SQLite integrity and foreign keys,
    /// and runs `VACUUM` if incremental `auto_vacuum` is missing (see [`Store::open`]).
    ///
    /// Polls `stop` periodically during the check and aborts with an error if it returns `true`.
    pub fn check(&self, stop: impl Fn() -> bool + Send + 'static) -> Result<()> {
        let mut conn = self.conn();
        conn.progress_handler(1000, Some(stop))?;
        let checked = Self::checked(&conn);
        // Clear the progress handler so it does not affect later queries on this connection.
        conn.progress_handler(0, None::<fn() -> bool>)?;
        checked
    }

    fn checked(conn: &Connection) -> Result<()> {
        let found: String = conn.query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))?;
        if found != "ok" {
            return Err(Error::Invalid(format!("the database is damaged: {found}")));
        }
        check_foreign_keys(conn)?;
        let auto_vacuum: u32 = conn.pragma_query_value(None, "auto_vacuum", |r| r.get(0))?;
        // `auto_vacuum = 2` is `INCREMENTAL`; only a full `VACUUM` converts an existing file.
        if auto_vacuum != 2 {
            conn.execute_batch("VACUUM")?;
        }
        Ok(())
    }

    /// Closes the database and checkpoints the WAL into the main file so it can be moved
    /// safely. Fails if any clone of the `Store` is still active.
    pub fn close(self) -> Result<()> {
        let inner = Arc::into_inner(self.inner)
            .ok_or_else(|| Error::Conflict("the database is still in use".into()))?;
        // Drop readers first because only the writer can checkpoint the WAL on close.
        drop(inner.readers);
        let writer = inner
            .writer
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        writer.close().map_err(|(_, e)| e)?;
        Ok(())
    }
}

/// Endpoint and credential tuple using a keyring secret: `(protocol, auth, username,
/// host, port, security)`.
type Login = (String, String, String, String, i64, String);

/// Keyring entry metadata: owner (`account` or `identity`), email address, and all
/// logins that use its secret.
struct SecretUse {
    kind: String,
    email: String,
    logins: BTreeSet<Login>,
}

/// Summary of keyring remapping performed by [`Db::rekey_secrets`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rekeyed {
    /// Entries rebound to fresh unused keyring keys so the user will be prompted to sign in again.
    pub unbound: usize,
    /// Subset of `unbound` entries whose key name exists in the local database with a
    /// different set of logins (which cannot happen during normal catmail operation).
    pub changed: usize,
    /// Entries rebound to new keys whose passwords were imported from the backup.
    pub brought: usize,
}

/// Map of keyring entry names referenced by a database to the logins that use them
/// ([`Db::secret_uses`]).
#[derive(Default)]
pub struct SecretUses(HashMap<String, SecretUse>);

impl SecretUses {
    /// Iterates over all keyring entry names.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }

    /// Returns `(kind, email)` if `key` holds a password for every login using it, or `None`
    /// if `key` is unused or stores an OAuth token.
    pub fn password_of(&self, key: &str) -> Option<(&str, &str)> {
        let used = self.0.get(key)?;
        let password = AccountAuth::Password.as_str();
        let password = used.logins.iter().all(|(_, auth, ..)| auth == password);
        password.then_some((&used.kind, &used.email))
    }
}

impl Db<'_> {
    /// Returns all keyring keys named in the database and the logins each secret is sent to:
    /// an account's key goes to its IMAP server and to SMTP for identities sharing its login,
    /// while an identity's own key goes to its SMTP server.
    pub fn secret_uses(&self) -> Result<SecretUses> {
        let mut stmt = self.conn.prepare(
            "SELECT secret_key, 'account', email, 'imap', auth, username, imap_host,
                    imap_port, imap_security
             FROM accounts
             UNION ALL
             SELECT coalesce(i.secret_key, a.secret_key),
                    CASE WHEN i.secret_key IS NULL THEN 'account' ELSE 'identity' END,
                    CASE WHEN i.secret_key IS NULL THEN a.email ELSE i.email END,
                    'smtp',
                    CASE WHEN i.secret_key IS NULL THEN a.auth ELSE 'password' END,
                    i.username, i.smtp_host, i.smtp_port, i.smtp_security
             FROM identities i JOIN accounts a ON a.id = i.account_id",
        )?;
        let mut rows = stmt.query([])?;
        let mut uses = SecretUses::default();
        while let Some(r) = rows.next()? {
            let (key, kind, email): (String, String, String) = (r.get(0)?, r.get(1)?, r.get(2)?);
            let login = (
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
            );
            let entry = uses.0.entry(key).or_insert_with(|| SecretUse {
                kind,
                email,
                logins: BTreeSet::new(),
            });
            entry.logins.insert(login);
        }
        Ok(uses)
    }

    /// Remaps keyring keys in a restored backup database for this machine.
    ///
    /// Keeps a keyring key only when `local` (this machine's database) uses the exact same
    /// key for every login in this backup; otherwise assigns a fresh unused key via
    /// `new_key(kind, email)` so a foreign backup cannot send local secrets to unexpected
    /// servers, prompting the user to sign in again. If `local` is `None` (unreadable),
    /// rebinds every key not in `brought`.
    ///
    /// For entries whose passwords were imported with the backup, `brought` maps the backup's
    /// original key to the newly created keyring key holding that password.
    pub fn rekey_secrets(
        &self,
        local: Option<&SecretUses>,
        brought: &HashMap<String, String>,
        new_key: impl Fn(&str, &str) -> String,
    ) -> Result<Rekeyed> {
        let mut rekeyed = Rekeyed::default();
        for (key, used) in self.secret_uses()?.0 {
            let known = local.and_then(|local| local.0.get(&key));
            let new = match brought.get(&key) {
                Some(new) => {
                    rekeyed.brought += 1;
                    new.clone()
                }
                None if known.is_some_and(|known| used.logins.is_subset(&known.logins)) => {
                    continue;
                }
                None => {
                    rekeyed.unbound += 1;
                    rekeyed.changed += usize::from(known.is_some());
                    new_key(&used.kind, &used.email)
                }
            };
            for table in ["accounts", "identities"] {
                let sql = format!("UPDATE {table} SET secret_key = ?2 WHERE secret_key = ?1");
                self.conn.execute(&sql, [&key, &new])?;
            }
        }
        Ok(rekeyed)
    }

    /// Returns sorted keyring keys holding passwords (for password-authenticated accounts
    /// and identities with their own login, excluding OAuth tokens).
    pub fn password_keys(&self) -> Result<Vec<String>> {
        let uses = self.secret_uses()?;
        let keys = uses.keys().filter(|key| uses.password_of(key).is_some());
        let mut keys: Vec<String> = keys.map(str::to_owned).collect();
        keys.sort();
        Ok(keys)
    }

    /// Returns every keyring key named by any account or identity row.
    pub fn secret_keys(&self) -> Result<HashSet<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT secret_key FROM accounts
             UNION SELECT secret_key FROM identities WHERE secret_key IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Counts rows in each backed-up table for the backup manifest; blob counts are left to
    /// the caller.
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
            messages: count("messages")?,
        })
    }
}

/// Returns the non-generated column names of `table` in column order.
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
    use catmail_types::{DraftContent, FlagState, NewIdentity, Security, ServerConfig};
    use rusqlite::params;

    use super::super::SCHEMA_VERSION;
    use super::*;
    use crate::NewMessage;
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

    /// Matches `CACHE` tables and SQLite's FTS shadow tables.
    fn is_cache(table: &str) -> bool {
        CACHE.contains(&table) || table.starts_with("messages_fts_")
    }

    /// Creates a settings snapshot of `store` and opens it as a `TestStore`.
    fn snapshot(store: &Store) -> TestStore {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catmail.db");
        store.snapshot_settings(&path, |_| Ok(())).unwrap();
        TestStore::at(dir, &path)
    }

    #[test]
    fn every_table_is_carried_or_left_out_on_purpose() {
        // Every table added by a migration belongs in `KEPT` (user data) or `CACHE` (re-synced
        // server state).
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
        assert_eq!(test_util::count(&copy, "accounts"), 1);
        assert_eq!(test_util::count(&copy, "identities"), 1);
        assert_eq!(
            test_util::count(&copy, "folders"),
            test_util::count(&store, "folders")
        );
        assert_eq!(test_util::count(&copy, "drafts"), 1);
        assert_eq!(test_util::count(&copy, "blocked_senders"), 1);
        assert_eq!(test_util::count(&copy, "messages"), 0);
        // Preserving folder IDs keeps rule and draft references valid.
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
        copy.check(|| false).unwrap();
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
    fn a_full_snapshot_is_the_database_as_it_is() {
        let store = test_util::store();
        let (account, folders) = test_util::gmail(&store);
        let all = folders["[Gmail]/All Mail"];
        store
            .write(|db| {
                // Stored as sync would: opening the copy has nothing left to group.
                let message = NewMessage {
                    state: FlagState {
                        uid: 7,
                        ..Default::default()
                    },
                    subject: Some("kept here too".into()),
                    ..Default::default()
                };
                db.messages().upsert(account, all, &[message])?;
                db.conn.execute(
                    "UPDATE folders SET uidvalidity = 3, uidnext = 8 WHERE id = ?1",
                    [all.0],
                )?;
                Ok(())
            })
            .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catmail.db");
        let counts = store
            .snapshot_full(&path, || false, |db| db.backup_counts())
            .unwrap();
        assert_eq!(counts.messages, 1);
        let files: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|f| f.unwrap().file_name())
            .collect();
        assert_eq!(files, ["catmail.db"], "no journal or WAL beside it");
        {
            let conn = Connection::open(&path).unwrap();
            let pragma =
                |name: &str| -> u32 { conn.pragma_query_value(None, name, |r| r.get(0)).unwrap() };
            assert_eq!(pragma("user_version"), SCHEMA_VERSION);
            assert_eq!(pragma("auto_vacuum"), 2, "INCREMENTAL");
        }

        // Full snapshots preserve every table and its sync cursors.
        let copy = TestStore::at(dir, &path);
        for table in tables(&store.conn()) {
            assert_eq!(
                test_util::count(&copy, &table),
                test_util::count(&store, &table),
                "{table}"
            );
        }
        let cursor: (Option<i64>, Option<i64>, i64) = copy
            .read(|db| {
                Ok(db.conn.query_row(
                    "SELECT uidvalidity, uidnext, total_count FROM folders WHERE id = ?1",
                    [all.0],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?)
            })
            .unwrap();
        assert_eq!(cursor, (Some(3), Some(8), 1));
        copy.check(|| false).unwrap();
    }

    #[test]
    fn a_full_snapshot_and_a_check_stop_when_told_to() {
        let store = test_util::store();
        let (account, folders) = test_util::gmail(&store);
        let all = folders["[Gmail]/All Mail"];
        // Insert enough rows so the progress handler fires mid-copy.
        store
            .write(|db| {
                for uid in 1..=2000 {
                    db.conn.execute(
                        "INSERT INTO messages (account_id, folder_id, uid, subject)
                         VALUES (?1, ?2, ?3, 'one of many')",
                        params![account.0, all.0, uid],
                    )?;
                }
                Ok(())
            })
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catmail.db");
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let stop = {
            let asked = asked.clone();
            // Stop after a few progress ticks rather than immediately.
            move || asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 3
        };
        let stopped = store.snapshot_full(&path, stop, |_| Ok(()));
        assert!(stopped.is_err());
        assert!(asked.load(std::sync::atomic::Ordering::SeqCst) > 3);

        // `check` also honors `stop` and clears its handler afterward.
        assert!(store.check(|| true).is_err());
        store.check(|| false).unwrap();
        store
            .write(|db| Ok(db.conn.execute("DELETE FROM messages", [])?))
            .unwrap();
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

    /// Creates a store with account `a@example.com` (`key:a@example.com`) and identity
    /// `news@example.com` (`key:news`).
    fn with_an_identity() -> TestStore {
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
        store
    }

    /// Returns sorted keyring keys referenced by the store.
    fn sorted_keys(store: &Store) -> Vec<String> {
        let mut keys: Vec<_> = store
            .read(|db| db.secret_keys())
            .unwrap()
            .into_iter()
            .collect();
        keys.sort();
        keys
    }

    #[test]
    fn a_snapshot_names_the_keyring_entries_its_rows_do() {
        let store = with_an_identity();
        let copy = snapshot(&store);
        assert_eq!(sorted_keys(&copy), ["key:a@example.com", "key:news"]);
    }

    #[test]
    fn a_keyring_entry_is_kept_only_for_the_logins_this_computer_stored_it_for() {
        let store = with_an_identity();
        let local = store.read(|db| db.secret_uses()).unwrap();
        let mut named: Vec<_> = local.keys().collect();
        named.sort();
        assert_eq!(named, ["key:a@example.com", "key:news"]);

        // Apply `change` to a snapshot, run `rekey_secrets`, and return `((unbound, changed), keys)`.
        let unbound = |local: Option<&SecretUses>, change: &str| {
            let copy = snapshot(&store);
            copy.conn().execute_batch(change).unwrap();
            let new_key = |kind: &str, email: &str| format!("new:{kind}:{email}");
            let none = HashMap::new();
            let renamed = copy.write(|db| db.rekey_secrets(local, &none, new_key));
            let renamed = renamed.unwrap();
            let renamed = (renamed.unbound, renamed.changed);
            (renamed, sorted_keys(&copy))
        };
        let kept = vec!["key:a@example.com".to_owned(), "key:news".to_owned()];
        let account_renamed = vec![
            "key:news".to_owned(),
            "new:account:a@example.com".to_owned(),
        ];

        // Identical configuration on this machine: keep all keys.
        assert_eq!(unbound(Some(&local), ""), ((0, 0), kept.clone()));
        // Fewer uses in the backup is safe; only destinations where the backup sends secrets matter.
        assert_eq!(
            unbound(
                Some(&local),
                "DELETE FROM identities WHERE secret_key = 'key:news'"
            ),
            ((0, 0), vec!["key:a@example.com".to_owned()])
        );

        // Changing the account's IMAP server or auth rebinds the account key.
        for change in [
            "UPDATE accounts SET imap_host = 'imap.elsewhere.example'",
            "UPDATE accounts SET imap_port = 143, imap_security = 'plain'",
            "UPDATE accounts SET username = 'someone'",
            "UPDATE accounts SET auth = 'google'",
            // Changing SMTP host on an identity sharing the account's login also rebinds the account key.
            "UPDATE identities SET smtp_host = 'smtp.elsewhere.example'
             WHERE secret_key IS NULL",
        ] {
            assert_eq!(
                unbound(Some(&local), change),
                ((1, 1), account_renamed.clone()),
                "{change}"
            );
        }
        // Changing SMTP host on an identity with its own key only rebinds that identity's key.
        assert_eq!(
            unbound(
                Some(&local),
                "UPDATE identities SET smtp_host = 'smtp.elsewhere.example'
                 WHERE secret_key = 'key:news'"
            ),
            (
                (1, 1),
                vec![
                    "key:a@example.com".to_owned(),
                    "new:identity:news@example.com".to_owned()
                ]
            )
        );
        // Moving a separate-login identity to the account login binds its SMTP server to the account key.
        assert_eq!(
            unbound(
                Some(&local),
                "UPDATE identities SET secret_key = NULL, smtp_host = 'smtp.elsewhere.example'
                 WHERE secret_key = 'key:news'"
            ),
            ((1, 1), vec!["new:account:a@example.com".to_owned()])
        );

        // Keys unknown on this machine (or when `local` is unreadable) are all rebound.
        let all = vec![
            "new:account:a@example.com".to_owned(),
            "new:identity:news@example.com".to_owned(),
        ];
        assert_eq!(
            unbound(Some(&SecretUses::default()), ""),
            ((2, 0), all.clone())
        );
        assert_eq!(unbound(None, ""), ((2, 0), all));
    }

    #[test]
    fn a_password_the_backup_brought_goes_with_its_rows_whatever_this_computer_has() {
        let store = with_an_identity();
        let local = store.read(|db| db.secret_uses()).unwrap();
        assert_eq!(
            store.read(|db| db.password_keys()).unwrap(),
            ["key:a@example.com", "key:news"]
        );
        assert_eq!(
            local.password_of("key:a@example.com"),
            Some(("account", "a@example.com"))
        );
        assert_eq!(
            local.password_of("key:news"),
            Some(("identity", "news@example.com"))
        );
        assert_eq!(local.password_of("key:nobody"), None);

        // Imported backup passwords use their new keys even when the local database has the same login.
        let brought = HashMap::from([("key:a@example.com".to_owned(), "made:a".to_owned())]);
        let new_key = |kind: &str, email: &str| format!("new:{kind}:{email}");
        let copy = snapshot(&store);
        let rekeyed = |unbound, brought| Rekeyed {
            unbound,
            changed: 0,
            brought,
        };
        let renamed = copy.write(|db| db.rekey_secrets(Some(&local), &brought, new_key));
        assert_eq!(renamed.unwrap(), rekeyed(0, 1), "none is asked for again");
        assert_eq!(sorted_keys(&copy), ["key:news", "made:a"]);
        // Without a local database, non-imported keys still require signing in again.
        let copy = snapshot(&store);
        let renamed = copy.write(|db| db.rekey_secrets(None, &brought, new_key));
        assert_eq!(renamed.unwrap(), rekeyed(1, 1));
        assert_eq!(
            sorted_keys(&copy),
            ["made:a", "new:identity:news@example.com"]
        );

        // OAuth tokens are not passwords and are never exported.
        let copy = snapshot(&store);
        copy.conn()
            .execute_batch("UPDATE accounts SET auth = 'google'")
            .unwrap();
        assert_eq!(copy.read(|db| db.password_keys()).unwrap(), ["key:news"]);
        let uses = copy.read(|db| db.secret_uses()).unwrap();
        assert_eq!(uses.password_of("key:a@example.com"), None);
    }

    #[test]
    fn a_file_says_which_schema_it_has_without_being_opened_as_a_store() {
        let dir = tempfile::tempdir().unwrap();
        // An empty file is not a database yet; `Store::open` would initialize a new one.
        let empty = dir.path().join("empty.db");
        std::fs::write(&empty, "").unwrap();
        assert_eq!(super::super::schema_version_of(&empty).unwrap(), 0);
        assert_eq!(
            std::fs::metadata(&empty).unwrap().len(),
            0,
            "left as it was"
        );

        let copy = dir.path().join("copy.db");
        let store = test_util::store();
        store.snapshot_settings(&copy, |_| Ok(())).unwrap();
        assert_eq!(
            super::super::schema_version_of(&copy).unwrap(),
            SCHEMA_VERSION
        );

        let not = dir.path().join("not.db");
        std::fs::write(&not, "not a database, though long enough to be told").unwrap();
        assert!(super::super::schema_version_of(&not).is_err());
    }

    #[test]
    fn a_damaged_database_is_told_apart() {
        let store = test_util::store();
        let account = test_util::account(&store, "a@example.com");
        store.check(|| false).unwrap();
        // Simulate corruption such as a folder referencing a nonexistent account.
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
        let err = store.check(|| false).unwrap_err();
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
        // The failed `close` dropped only its own clone, leaving the original handle open.
        store.close().unwrap();
        let mut files: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|f| f.unwrap().file_name())
            .collect();
        files.sort();
        assert_eq!(files, ["catmail.db"]);
        let again = Store::open(&path).unwrap();
        assert_eq!(test_util::count(&again, "accounts"), 1);
    }
}
