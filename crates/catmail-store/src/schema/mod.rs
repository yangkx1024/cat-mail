//! The database's schema: its migrations, bringing a database to the last of them
//! ([`migrate`]), and copying what no server has into a new database at that schema
//! ([`backup`]). Kept together: a migration that adds a table also says which side of a
//! backup the table is on, and a test fails until it does.

mod backup;
mod migrate;

use rusqlite::Connection;

use crate::Result;

/// In order; see [`migrate`].
const MIGRATIONS: &[&str] = &[
    include_str!("../../migrations/0001_init.sql"),
    include_str!("../../migrations/0002_rules.sql"),
];

/// The schema this catmail's migrations end at (`PRAGMA user_version`): a backup says
/// which one its database has, and one from a later schema can't be restored.
pub const SCHEMA_VERSION: u32 = MIGRATIONS.len() as u32;

/// Brings the database to this schema; an error for one from a newer catmail.
pub(crate) fn to_latest(conn: &mut Connection) -> Result<()> {
    migrate::to_latest(conn, MIGRATIONS)
}
