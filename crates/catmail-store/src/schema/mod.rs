//! The database's schema: its migrations, bringing a database to the last of them
//! ([`migrate`]), and copying what no server has into a new database at that schema
//! ([`backup`]). Kept together: a migration that adds a table also says which side of a
//! backup the table is on, and a test fails until it does.

mod backup;
mod migrate;

use std::path::Path;

use rusqlite::{Connection, OpenFlags};

pub use self::backup::{Rekeyed, SecretUses};
use crate::Result;

/// In order; see [`migrate`].
const MIGRATIONS: &[&str] = &[
    include_str!("../../migrations/0001_init.sql"),
    include_str!("../../migrations/0002_rules.sql"),
];

/// The schema this catmail's migrations end at (`PRAGMA user_version`): a backup says
/// which one its database has, and one from a later schema can't be restored.
pub const SCHEMA_VERSION: u32 = MIGRATIONS.len() as u32;

/// The schema the database in `file` says it has, read without changing the file: 0 for
/// one no migration has run on, an empty file among them, which opening it as a store
/// would make a new database of. For a file that came from elsewhere (a backup), to hold
/// it to what came with it before it is opened.
pub fn schema_version_of(file: &Path) -> Result<u32> {
    let conn = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    Ok(conn.pragma_query_value(None, "user_version", |row| row.get(0))?)
}

/// Brings the database to this schema; an error for one from a newer catmail.
pub(crate) fn to_latest(conn: &mut Connection) -> Result<()> {
    migrate::to_latest(conn, MIGRATIONS)
}
