//! Copies of the database for a backup, and what a restored one needs before it takes the
//! live one's place. See `docs/architecture/backup.md`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use catmail_types::{AccountAuth, BackupCounts};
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

const READ_ONLY: OpenFlags =
    OpenFlags::SQLITE_OPEN_READ_ONLY.union(OpenFlags::SQLITE_OPEN_NO_MUTEX);

impl Store {
    /// A connection of a snapshot's own to read the database with: neither the one
    /// writer nor one of the readers waits for a copy that takes a while.
    fn own_reader(&self) -> Result<Connection> {
        let reader = Connection::open_with_flags(&self.inner.path, READ_ONLY)?;
        reader.busy_timeout(BUSY_TIMEOUT)?;
        Ok(reader)
    }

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
        let mut source = self.own_reader()?;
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

    /// Writes the whole database, the mail kept here included, as it is at one moment, to
    /// the new file `dest`, and runs `f` on it. One file, without a WAL and without the
    /// room deleted rows left. On a connection of its own: writes and other reads go on
    /// meanwhile, though the WAL can't be folded in before it ends.
    ///
    /// `stop` is asked now and then while the copy is made (seconds, of a large
    /// database); once it says so, the copy is given up and this fails.
    pub fn snapshot_full<T>(
        &self,
        dest: &Path,
        stop: impl Fn() -> bool + Send + 'static,
        f: impl FnOnce(&Db<'_>) -> Result<T>,
    ) -> Result<T> {
        let mut source = self.own_reader()?;
        // Bound, never written into the statement; SQLite takes the name as text.
        let to = dest.to_str().ok_or_else(|| {
            Error::Invalid(format!("{} is no name for a database", dest.display()))
        })?;
        // Made here, for the user alone; SQLite fills a file that is there and empty.
        private::new_file(dest)?;
        source.progress_handler(1000, Some(stop))?;
        source.execute("VACUUM INTO ?1", [to])?;
        drop(source);

        let copy = Connection::open_with_flags(dest, READ_ONLY)?;
        let out = f(&Db { conn: &copy })?;
        copy.close().map_err(|(_, e)| e)?;
        Ok(out)
    }

    /// Checks a database that came from elsewhere (a backup) before it is used: that the
    /// file is sound and no row points at one that isn't there. Lets it shrink as rows
    /// are deleted, if it was made unable to (see [`Store::open`]).
    ///
    /// `stop` is asked now and then meanwhile (a large database takes a while to read
    /// through); once it says so, the check is given up and this fails.
    pub fn check(&self, stop: impl Fn() -> bool + Send + 'static) -> Result<()> {
        let mut conn = self.conn();
        conn.progress_handler(1000, Some(stop))?;
        let checked = Self::checked(&conn);
        // The connection is the store's, for whatever it does next.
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

/// A login a keyring entry's secret is presented to: `(protocol, auth, username, host,
/// port, security)`.
type Login = (String, String, String, String, i64, String);

/// A keyring entry the rows name: whose it is (`account` or `identity`, and the address),
/// and every login that presents its secret.
struct SecretUse {
    kind: String,
    email: String,
    logins: BTreeSet<Login>,
}

/// What [`Db::rekey_secrets`] did to the keyring entries a database names.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rekeyed {
    /// Entries renamed to one that doesn't exist, for the login to be asked for again.
    pub unbound: usize,
    /// Of those, the ones this computer names but uses otherwise, which nothing catmail
    /// does brings about.
    pub changed: usize,
    /// Entries renamed to the one their password came into with the backup.
    pub brought: usize,
}

/// The keyring entries a database names, and where the secret of each is sent
/// ([`Db::secret_uses`]).
#[derive(Default)]
pub struct SecretUses(HashMap<String, SecretUse>);

impl SecretUses {
    /// The entries' names.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }

    /// Whose password the entry `key` holds, as `(kind, address)`: `None` for an entry
    /// no row names, and for one that holds a provider's sign-in.
    pub fn password_of(&self, key: &str) -> Option<(&str, &str)> {
        let used = self.0.get(key)?;
        let password = AccountAuth::Password.as_str();
        let password = used.logins.iter().all(|(_, auth, ..)| auth == password);
        password.then_some((&used.kind, &used.email))
    }
}

impl Db<'_> {
    /// Every keyring entry a row names, with the logins its secret is presented to: an
    /// account's to its IMAP server, and to the SMTP server of each sending address that
    /// logs in as the account; a sending address's own to its SMTP server.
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

    /// Names the keyring entries of a database that came from elsewhere (a backup) for
    /// this computer. It keeps a keyring entry's name
    /// only where `local`, the database of this computer, names the same entry and sends
    /// its secret to every login this one would; the other rows are given a new name
    /// (`new_key` of the kind and the address), which no entry has yet. A file that isn't
    /// what this computer wrote can then send no secret kept here to a server it wasn't
    /// stored for: the login is asked for again instead. Without `local` (it couldn't be
    /// read) every row is renamed.
    ///
    /// An entry whose password came with the backup is neither: `brought` maps its name
    /// to the entry the password was put in, new as well, which its rows are given.
    ///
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

    /// The keyring entries that hold a password: those of the accounts that log in with
    /// one, and of the sending addresses with a login of their own. Not a provider's
    /// sign-in.
    pub fn password_keys(&self) -> Result<Vec<String>> {
        let uses = self.secret_uses()?;
        let keys = uses.keys().filter(|key| uses.password_of(key).is_some());
        let mut keys: Vec<String> = keys.map(str::to_owned).collect();
        keys.sort();
        Ok(keys)
    }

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

    /// How many of each thing a backup carries there are, for its manifest. The files are
    /// the caller's to count.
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
                db.conn.execute(
                    "INSERT INTO messages (account_id, folder_id, uid, subject)
                     VALUES (?1, ?2, 7, 'kept here too')",
                    params![account.0, all.0],
                )?;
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

        // Every table, row for row; the cursors with the mail they are about.
        let copy = TestStore::at(dir, &path);
        for table in tables(&store.conn()) {
            assert_eq!(count(&copy, &table), count(&store, &table), "{table}");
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
        // Enough rows for the copy to be asked while it is under way.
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
            // Not at once: partway through.
            move || asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 3
        };
        let stopped = store.snapshot_full(&path, stop, |_| Ok(()));
        assert!(stopped.is_err());
        assert!(asked.load(std::sync::atomic::Ordering::SeqCst) > 3);

        // So does reading through one that came from elsewhere, and the store goes on
        // as it was: nothing asks any more.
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

    /// A store with the account `a@example.com` (`key:a@example.com`) and its sending
    /// address `news@example.com`, which has a login of its own (`key:news`).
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

    /// The keyring entries the store's rows name, in order.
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

        // What a file changed in a copy, and what is then renamed in it: how many, how
        // many of those this computer names, and the entries the copy names after.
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

        // As this computer has it: nothing to rename.
        assert_eq!(unbound(Some(&local), ""), ((0, 0), kept.clone()));
        // What this computer has less of than the copy is no reason either way: only
        // where the copy would send a secret counts.
        assert_eq!(
            unbound(
                Some(&local),
                "DELETE FROM identities WHERE secret_key = 'key:news'"
            ),
            ((0, 0), vec!["key:a@example.com".to_owned()])
        );

        // The account's password would go to another IMAP server, or log in another way.
        for change in [
            "UPDATE accounts SET imap_host = 'imap.elsewhere.example'",
            "UPDATE accounts SET imap_port = 143, imap_security = 'plain'",
            "UPDATE accounts SET username = 'someone'",
            "UPDATE accounts SET auth = 'google'",
            // To the SMTP server of the sending address that logs in as the account.
            "UPDATE identities SET smtp_host = 'smtp.elsewhere.example'
             WHERE secret_key IS NULL",
        ] {
            assert_eq!(
                unbound(Some(&local), change),
                ((1, 1), account_renamed.clone()),
                "{change}"
            );
        }
        // A sending address's own.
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
        // One made to log in as its account sends the account's there.
        assert_eq!(
            unbound(
                Some(&local),
                "UPDATE identities SET secret_key = NULL, smtp_host = 'smtp.elsewhere.example'
                 WHERE secret_key = 'key:news'"
            ),
            ((1, 1), vec!["new:account:a@example.com".to_owned()])
        );

        // Another computer's database names none of them, and one that can't be read
        // vouches for none.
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

        // The account's came with the backup, into an entry made for it: its rows name
        // that one, though this computer keeps the old entry for the very same login.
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
        // On a computer that has neither, the other is asked for again.
        let copy = snapshot(&store);
        let renamed = copy.write(|db| db.rekey_secrets(None, &brought, new_key));
        assert_eq!(renamed.unwrap(), rekeyed(1, 1));
        assert_eq!(
            sorted_keys(&copy),
            ["made:a", "new:identity:news@example.com"]
        );

        // A provider's sign-in is no password, and none is carried for it.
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
        // An empty file is no database yet: opened as a store, it would become a new one.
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
