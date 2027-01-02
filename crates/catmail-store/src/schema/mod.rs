//! Database schema management: running migrations to the latest version ([`migrate`]) and
//! creating or checking backups of local-only state ([`backup`]). Kept together because a
//! test enforces that every new migration table is classified for backups.

mod backup;
mod migrate;

use std::path::Path;

use rusqlite::{Connection, OpenFlags};

pub use self::backup::{Rekeyed, SecretUses};
use crate::Result;

/// Ordered list of SQL migrations; see [`migrate`].
const MIGRATIONS: &[&str] = &[
    include_str!("../../migrations/0001_init.sql"),
    include_str!("../../migrations/0002_rules.sql"),
    include_str!("../../migrations/0003_threads.sql"),
    include_str!("../../migrations/0004_draft_originals.sql"),
];

/// Latest schema version (`PRAGMA user_version`). Backups record their schema version and
/// refuse restores from newer versions.
pub const SCHEMA_VERSION: u32 = MIGRATIONS.len() as u32;

/// Reads the `PRAGMA user_version` of `file` without modifying it. Returns `0` for an
/// unmigrated or empty file (opening it with `Store::open` would initialize it). Used to
/// check incoming backup files before opening them.
pub fn schema_version_of(file: &Path) -> Result<u32> {
    let conn = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    Ok(conn.pragma_query_value(None, "user_version", |row| row.get(0))?)
}

/// Migrates the database to [`SCHEMA_VERSION`], failing on databases from a newer version.
pub(crate) fn to_latest(conn: &mut Connection) -> Result<()> {
    migrate::to_latest(conn, MIGRATIONS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    /// The other tests migrate an empty database in one go. An update of the app runs the
    /// later migrations over rows, which a migration can break where it can't on none
    /// (a column that can't be NULL, a table rebuilt, a key that points at nothing).
    #[test]
    fn a_database_of_every_earlier_version_opens_with_what_it_held() {
        for version in 1..MIGRATIONS.len() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("catmail.db");
            {
                let mut conn = Connection::open(&path).unwrap();
                conn.pragma_update(None, "foreign_keys", true).unwrap();
                migrate::to_latest(&mut conn, &MIGRATIONS[..version]).unwrap();
                conn.execute_batch(
                    "INSERT INTO accounts (id, email, username, imap_host, imap_port,
                                           imap_security, secret_key)
                     VALUES (1, 'a@example.com', 'a', 'imap', 993, 'tls', 'ka');
                     INSERT INTO folders (id, account_id, remote_name, name, uidvalidity)
                     VALUES (20, 1, 'INBOX', 'INBOX', 7), (21, 1, 'Sent', 'Sent', 7);
                     INSERT INTO messages (account_id, folder_id, uid, date, subject,
                                           message_id_hdr, in_reply_to_hdr)
                     VALUES (1, 20, 1, 1, 'hello', 'a', NULL),
                            (1, 21, 1, 2, 'Re: hello', 'b', 'a'),
                            (1, 20, 2, 3, 'other', 'c', NULL);",
                )
                .unwrap();
            }
            assert_eq!(schema_version_of(&path).unwrap(), version as u32);

            let store = Store::open(&path).unwrap();
            assert_eq!(schema_version_of(&path).unwrap(), SCHEMA_VERSION);
            let rows: Vec<(String, i64)> = store
                .read(|db| {
                    let mut stmt = db
                        .conn
                        .prepare("SELECT subject, thread_id FROM messages ORDER BY date")?;
                    let rows = stmt
                        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                        .collect::<rusqlite::Result<_>>()?;
                    Ok(rows)
                })
                .unwrap();
            let subjects: Vec<_> = rows.iter().map(|(subject, _)| subject.as_str()).collect();
            assert_eq!(subjects, ["hello", "Re: hello", "other"], "from {version}");
            // Grouped at this open, whichever version stored them.
            assert_eq!(rows[0].1, rows[1].1, "from {version}");
            assert_ne!(rows[0].1, rows[2].1, "from {version}");
            // And written to as any other: the message goes, its conversation with it.
            store
                .write(|db| Ok(db.conn.execute("DELETE FROM messages WHERE uid = 2", [])?))
                .unwrap();
            assert_eq!(
                crate::test_util::count(&store, "threads"),
                1,
                "from {version}"
            );
        }
    }
}
