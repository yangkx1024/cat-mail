use catmail_types::{Account, AccountAuth, AccountId, AccountMode, NewAccount};
use rusqlite::{Connection, OptionalExtension, Row, named_params};

use crate::columns::{parse_opt_text, parse_text, server, size_limit, size_limit_column};
use crate::error::is_unique_violation;
use crate::{Error, Result};

const COLUMNS: &str = "id, email, username,
    imap_host, imap_port, imap_security, auth, mode, gmail_server, server_saves_sent,
    created_at";

pub struct Accounts<'c> {
    conn: &'c Connection,
}

impl<'c> Accounts<'c> {
    pub(crate) fn new(conn: &'c Connection) -> Self {
        Self { conn }
    }

    /// Inserts an account using `secret_key` (which must already name a keyring entry for
    /// `auth`). Does not create a default identity; use `Db::insert_account` instead.
    pub(crate) fn insert(
        &self,
        new: &NewAccount,
        auth: AccountAuth,
        secret_key: &str,
    ) -> Result<Account> {
        let conn = self.conn;
        let sql = format!(
            "INSERT INTO accounts (email, username,
                                   imap_host, imap_port, imap_security, auth, secret_key)
             VALUES (:email, :username,
                     :imap_host, :imap_port, :imap_security, :auth, :secret_key)
             RETURNING {COLUMNS}"
        );
        let account = conn
            .query_row(
                &sql,
                named_params! {
                    ":email": new.email,
                    ":username": new.username,
                    ":imap_host": new.imap.host,
                    ":imap_port": new.imap.port,
                    ":imap_security": new.imap.security.as_str(),
                    ":auth": auth.as_str(),
                    ":secret_key": secret_key,
                },
                from_row,
            )
            .map_err(|e| {
                if is_unique_violation(&e) {
                    Error::AlreadyExists(format!("account {}", new.email))
                } else {
                    Error::from(e)
                }
            })?;
        Ok(account)
    }

    pub fn get(&self, id: AccountId) -> Result<Option<Account>> {
        let conn = self.conn;
        let sql = format!("SELECT {COLUMNS} FROM accounts WHERE id = ?1");
        Ok(conn.query_row(&sql, [id.0], from_row).optional()?)
    }

    /// Case-insensitive lookup by email address.
    pub fn find_by_email(&self, email: &str) -> Result<Option<Account>> {
        let conn = self.conn;
        let sql = format!("SELECT {COLUMNS} FROM accounts WHERE email = ?1");
        Ok(conn.query_row(&sql, [email], from_row).optional()?)
    }

    pub fn list(&self) -> Result<Vec<Account>> {
        let conn = self.conn;
        let sql = format!("SELECT {COLUMNS} FROM accounts ORDER BY id");
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map([], from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Keyring entry name for the account's password or refresh token.
    pub fn secret_key(&self, id: AccountId) -> Result<Option<String>> {
        let conn = self.conn;
        Ok(conn
            .query_row(
                "SELECT secret_key FROM accounts WHERE id = ?1",
                [id.0],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Returns the `APPENDLIMIT` last announced by the IMAP server, or `None` if never
    /// connected, no limit exists, or the account is missing. Refreshed on every connection
    /// because servers can change this limit at any time.
    pub fn append_limit(&self, id: AccountId) -> Result<Option<u64>> {
        Ok(self
            .conn
            .query_row(
                "SELECT imap_append_limit FROM accounts WHERE id = ?1",
                [id.0],
                |r| size_limit(r, 0),
            )
            .optional()?
            .flatten())
    }

    /// Records the `APPENDLIMIT` announced by the IMAP server (`None` means no limit).
    pub fn set_append_limit(&self, id: AccountId, limit: Option<u64>) -> Result<()> {
        self.conn.execute(
            "UPDATE accounts SET imap_append_limit = ?2 WHERE id = ?1",
            (id.0, size_limit_column(limit)),
        )?;
        Ok(())
    }

    /// Records the account mode discovered during sync and returns whether it changed. Leaves
    /// folders and messages untouched; the caller rebuilds them in the same transaction.
    pub fn set_mode(&self, id: AccountId, mode: AccountMode) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE accounts SET mode = ?2 WHERE id = ?1 AND mode IS NOT ?2",
            (id.0, mode.as_str()),
        )? > 0)
    }

    /// Returns whether the account's IMAP server supports text search. Defaults to `true` before
    /// the first connection or if the account is missing.
    pub fn searches_text(&self, id: AccountId) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT searches_text FROM accounts WHERE id = ?1",
                [id.0],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(true))
    }

    pub fn set_searches_text(&self, id: AccountId, searches: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE accounts SET searches_text = ?2 WHERE id = ?1",
            (id.0, searches),
        )?;
        Ok(())
    }

    /// Records whether the provider's SMTP server automatically saves sent messages to Sent
    /// ([`Account::server_saves_sent`]).
    pub fn set_server_saves_sent(&self, id: AccountId, saves: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE accounts SET server_saves_sent = ?2 WHERE id = ?1",
            (id.0, saves),
        )?;
        Ok(())
    }

    /// Records whether the account uses a Gmail IMAP server, as detected on connection, and
    /// returns whether the value changed.
    pub fn set_gmail_server(&self, id: AccountId, gmail: bool) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE accounts SET gmail_server = ?2 WHERE id = ?1 AND gmail_server <> ?2",
            (id.0, gmail),
        )? > 0)
    }

    /// Deletes the account and, via cascades, everything stored for it.
    /// Returns the deleted account's secret key, or `None` if there was no such account.
    pub fn delete(&self, id: AccountId) -> Result<Option<String>> {
        let conn = self.conn;
        // Delete drafts before the account cascade runs. A draft's server copy stores
        // `remote_folder_id` (`ON DELETE SET NULL`) along with UIDVALIDITY and UID under a
        // CHECK constraint, so cascading away folders before drafts would fail that check.
        conn.execute("DELETE FROM drafts WHERE account_id = ?1", [id.0])?;
        Ok(conn
            .query_row(
                "DELETE FROM accounts WHERE id = ?1 RETURNING secret_key",
                [id.0],
                |r| r.get(0),
            )
            .optional()?)
    }
}

fn from_row(row: &Row<'_>) -> rusqlite::Result<Account> {
    Ok(Account {
        id: AccountId(row.get("id")?),
        email: row.get("email")?,
        username: row.get("username")?,
        imap: server(row, "imap")?,
        auth: parse_text(row, "auth")?,
        mode: parse_opt_text(row, "mode")?,
        gmail_server: row.get("gmail_server")?,
        server_saves_sent: row.get("server_saves_sent")?,
        created_at: row.get("created_at")?,
    })
}

#[cfg(test)]
mod tests {
    use catmail_types::{Security, ServerConfig};
    use rusqlite::types::Type;

    use super::*;
    use crate::{Db, test_util};

    fn new_account(email: &str) -> NewAccount {
        NewAccount {
            email: email.into(),
            display_name: Some("Test".into()),
            username: email.into(),
            imap: ServerConfig {
                host: "imap.example.com".into(),
                port: 993,
                security: Security::Tls,
            },
            smtp: ServerConfig {
                host: "smtp.example.com".into(),
                port: 587,
                security: Security::StartTls,
            },
        }
    }

    fn key(email: &str) -> String {
        format!("key:{email}")
    }

    /// Inserts a password-authenticated account.
    fn insert(accounts: &Accounts<'_>, email: &str) -> Result<Account> {
        accounts.insert(&new_account(email), AccountAuth::Password, &key(email))
    }

    #[test]
    fn insert_get_list_delete() {
        let store = test_util::store();
        let conn = store.conn();
        let accounts = Accounts::new(&conn);

        let a = insert(&accounts, "a@example.com").unwrap();
        let b = insert(&accounts, "b@example.com").unwrap();
        assert_eq!(a.imap.security, Security::Tls);
        assert!(a.created_at > 0);

        assert_eq!(accounts.get(a.id).unwrap().as_ref(), Some(&a));
        assert_eq!(accounts.list().unwrap(), vec![a.clone(), b.clone()]);
        assert_eq!(
            accounts
                .find_by_email("A@Example.com")
                .unwrap()
                .map(|x| x.id),
            Some(a.id)
        );

        assert_eq!(
            accounts.secret_key(a.id).unwrap().as_deref(),
            Some("key:a@example.com")
        );
        assert_eq!(
            accounts.delete(a.id).unwrap().as_deref(),
            Some("key:a@example.com")
        );
        assert_eq!(accounts.delete(a.id).unwrap(), None);
        assert_eq!(accounts.list().unwrap(), vec![b]);
    }

    #[test]
    fn keeps_how_it_logs_in() {
        let store = test_util::store();
        let conn = store.conn();
        let accounts = Accounts::new(&conn);
        let google = AccountAuth::OAuth(catmail_types::OAuthProvider::Google);
        let a = accounts
            .insert(&new_account("a@example.com"), google, &key("a@example.com"))
            .unwrap();
        let b = insert(&accounts, "b@example.com").unwrap();
        assert_eq!((a.auth, b.auth), (google, AccountAuth::Password));
        assert_eq!(accounts.get(a.id).unwrap().unwrap().auth, google);
    }

    #[test]
    fn insert_makes_the_default_identity() {
        let store = test_util::store();
        let conn = store.conn();
        let db = Db { conn: &conn };
        let new = new_account("a@example.com");
        let a = db
            .insert_account(&new, AccountAuth::Password, &key("a@example.com"))
            .unwrap();
        let identities = db.identities().list(a.id).unwrap();
        assert_eq!(identities.len(), 1);
        let own = &identities[0];
        assert!(own.is_default);
        assert_eq!(
            (own.email.as_str(), &own.smtp),
            ("a@example.com", &new.smtp)
        );
        assert_eq!(own.username, new.username);
        assert_eq!(
            db.identities()
                .sending(a.id, own.id)
                .unwrap()
                .map(|s| s.own_key),
            Some(None),
            "the account's login"
        );
        assert!(db.identities().secret_keys(a.id).unwrap().is_empty());
    }

    #[test]
    fn searching_text_is_recorded() {
        let store = test_util::store();
        let conn = store.conn();
        let accounts = Accounts::new(&conn);
        let a = insert(&accounts, "a@example.com").unwrap();
        assert!(accounts.searches_text(a.id).unwrap());
        accounts.set_searches_text(a.id, false).unwrap();
        assert!(!accounts.searches_text(a.id).unwrap());
    }

    #[test]
    fn append_limit_is_replaced() {
        let store = test_util::store();
        let conn = store.conn();
        let accounts = Accounts::new(&conn);
        let a = insert(&accounts, "a@example.com").unwrap();
        assert_eq!(accounts.append_limit(a.id).unwrap(), None);
        accounts.set_append_limit(a.id, Some(u64::MAX)).unwrap();
        assert_eq!(accounts.append_limit(a.id).unwrap(), Some(i64::MAX as u64));
        accounts.set_append_limit(a.id, None).unwrap();
        assert_eq!(accounts.append_limit(a.id).unwrap(), None);
    }

    #[test]
    fn mode_is_unknown_until_found() {
        let store = test_util::store();
        let conn = store.conn();
        let accounts = Accounts::new(&conn);
        let a = insert(&accounts, "a@example.com").unwrap();
        assert_eq!(a.mode, None);
        assert!(accounts.set_mode(a.id, AccountMode::Standard).unwrap());
        assert!(accounts.set_mode(a.id, AccountMode::Gmail).unwrap());
        assert!(!accounts.set_mode(a.id, AccountMode::Gmail).unwrap());
        assert_eq!(
            accounts.get(a.id).unwrap().unwrap().mode,
            Some(AccountMode::Gmail)
        );
        assert!(!a.gmail_server);
        assert!(accounts.set_gmail_server(a.id, true).unwrap());
        assert!(!accounts.set_gmail_server(a.id, true).unwrap());
        assert!(accounts.get(a.id).unwrap().unwrap().gmail_server);

        assert!(!a.server_saves_sent);
        accounts.set_server_saves_sent(a.id, true).unwrap();
        assert!(accounts.get(a.id).unwrap().unwrap().server_saves_sent);
    }

    #[test]
    fn ids_are_not_reused() {
        let store = test_util::store();
        let a = insert(&Accounts::new(&store.conn()), "a@example.com").unwrap();
        Accounts::new(&store.conn()).delete(a.id).unwrap();
        let b = insert(&Accounts::new(&store.conn()), "a@example.com").unwrap();
        assert!(b.id > a.id);
    }

    #[test]
    fn duplicate_email_is_rejected() {
        let store = test_util::store();
        insert(&Accounts::new(&store.conn()), "a@example.com").unwrap();
        let err = insert(&Accounts::new(&store.conn()), "A@example.com").unwrap_err();
        assert!(matches!(err, Error::AlreadyExists(_)), "{err:?}");
    }

    #[test]
    fn corrupt_enum_is_reported() {
        let store = test_util::store();
        let a = insert(&Accounts::new(&store.conn()), "a@example.com").unwrap();
        store
            .conn()
            .execute("UPDATE accounts SET imap_security = 'ssl3'", [])
            .unwrap();
        let err = Accounts::new(&store.conn()).get(a.id).unwrap_err();
        assert!(
            matches!(
                err,
                Error::Sqlite(rusqlite::Error::FromSqlConversionFailure(_, Type::Text, _))
            ),
            "{err:?}"
        );
    }
}
