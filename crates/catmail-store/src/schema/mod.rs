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
