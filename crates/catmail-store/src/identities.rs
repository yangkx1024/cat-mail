use std::collections::HashSet;

use catmail_types::{AccountId, Identity, IdentityId, NewIdentity};
use rusqlite::{Connection, OptionalExtension, Row, named_params};

use crate::columns::{server, size_limit, size_limit_column};
use crate::error::is_unique_violation;
use crate::{Error, Result};

/// An identity together with the configuration needed to send mail as it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sending {
    pub identity: Identity,
    /// Capabilities its SMTP server announced during the last connection, or `None` if not yet connected.
    pub smtp: Option<SmtpAnnounced>,
    /// Keyring entry name for this identity's own password, or `None` if it authenticates
    /// using its account's credentials (the default identity created with the account).
    pub own_key: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SmtpAnnounced {
    /// `SIZE` limit (RFC 1870) for the largest accepted message, or `None` if unlimited.
    pub max_size: Option<u64>,
    /// `8BITMIME` (RFC 6152): `true` if the server accepts non-7-bit bodies.
    pub eight_bit_mime: bool,
}

const COLUMNS: &str = "id, account_id, email, display_name, username,
    smtp_host, smtp_port, smtp_security, is_default, saves_sent, created_at,
    secret_key IS NOT NULL AS own_login";

pub struct Identities<'c> {
    conn: &'c Connection,
}

impl<'c> Identities<'c> {
    pub(crate) fn new(conn: &'c Connection) -> Self {
        Self { conn }
    }

    /// Inserts a new identity for `account` using an existing keyring entry `secret_key` and
    /// optional SMTP capabilities `smtp`. Returns `None` if `account` does not exist.
    pub fn insert(
        &self,
        account: AccountId,
        new: &NewIdentity,
        secret_key: &str,
        smtp: Option<SmtpAnnounced>,
    ) -> Result<Option<Identity>> {
        self.insert_row(account, new, Some(secret_key), false, smtp)
    }

    /// Inserts the account's default identity, which authenticates with the account's credentials.
    pub(crate) fn insert_default(&self, account: AccountId, new: &NewIdentity) -> Result<()> {
        self.insert_row(account, new, None, true, None)?;
        Ok(())
    }

    fn insert_row(
        &self,
        account: AccountId,
        new: &NewIdentity,
        secret_key: Option<&str>,
        is_default: bool,
        smtp: Option<SmtpAnnounced>,
    ) -> Result<Option<Identity>> {
        let sql = format!(
            "INSERT INTO identities (account_id, email, display_name, username,
                                     smtp_host, smtp_port, smtp_security, secret_key,
                                     is_default, smtp_max_size, smtp_8bitmime)
             SELECT id, :email, :display_name, :username,
                    :smtp_host, :smtp_port, :smtp_security, :secret_key, :is_default,
                    :smtp_max_size, :smtp_8bitmime
             FROM accounts WHERE id = :account
             RETURNING {COLUMNS}"
        );
        self.conn
            .query_row(
                &sql,
                named_params! {
                    ":account": account.0,
                    ":email": new.email,
                    ":display_name": new.display_name,
                    ":username": new.username,
                    ":smtp_host": new.smtp.host,
                    ":smtp_port": new.smtp.port,
                    ":smtp_security": new.smtp.security.as_str(),
                    ":secret_key": secret_key,
                    ":is_default": is_default,
                    ":smtp_max_size": size_limit_column(smtp.and_then(|s| s.max_size)),
                    ":smtp_8bitmime": smtp.map(|s| s.eight_bit_mime),
                },
                from_row,
            )
            .optional()
            .map_err(|e| {
                if is_unique_violation(&e) {
                    Error::AlreadyExists(format!(
                        "identity {} through {}",
                        new.email, new.smtp.host
                    ))
                } else {
                    e.into()
                }
            })
    }

    pub fn get(&self, id: IdentityId) -> Result<Option<Identity>> {
        let sql = format!("SELECT {COLUMNS} FROM identities WHERE id = ?1");
        Ok(self
            .conn
            .prepare_cached(&sql)?
            .query_row([id.0], from_row)
            .optional()?)
    }

    /// Lists the account's identities, default first and then oldest first.
    pub fn list(&self, account: AccountId) -> Result<Vec<Identity>> {
        let sql = format!(
            "SELECT {COLUMNS} FROM identities WHERE account_id = ?1
             ORDER BY is_default DESC, id"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map([account.0], from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Lists every account's identities, grouped by account with each account's default first.
    pub fn all(&self) -> Result<Vec<Identity>> {
        let sql =
            format!("SELECT {COLUMNS} FROM identities ORDER BY account_id, is_default DESC, id");
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map([], from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Returns every address of the user's own in lower case: identities, and accounts even if
    /// their identity was removed.
    pub(crate) fn own_addresses(&self) -> Result<HashSet<String>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT lower(email) FROM accounts UNION SELECT lower(email) FROM identities",
        )?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Finds the account's identity matching `email` (case-insensitively), preferring the
    /// default identity when the same address uses multiple servers and otherwise the oldest.
    pub fn by_email(&self, account: AccountId, email: &str) -> Result<Option<IdentityId>> {
        // `email` uses `COLLATE NOCASE`.
        Ok(self
            .conn
            .prepare_cached(
                "SELECT id FROM identities WHERE account_id = ?1 AND email = ?2
                 ORDER BY is_default DESC, id LIMIT 1",
            )?
            .query_row((account.0, email), |r| Ok(IdentityId(r.get(0)?)))
            .optional()?)
    }

    /// Returns the account's default identity, or `None` if the account does not exist.
    pub fn default_of(&self, account: AccountId) -> Result<Option<IdentityId>> {
        Ok(self
            .conn
            .prepare_cached("SELECT id FROM identities WHERE account_id = ?1 AND is_default")?
            .query_row([account.0], |r| Ok(IdentityId(r.get(0)?)))
            .optional()?)
    }

    /// Sets `id` as its account's default identity, replacing the previous default. Returns
    /// the account ID, or `None` if `id` does not exist.
    pub fn set_default(&self, id: IdentityId) -> Result<Option<AccountId>> {
        let Some(account) = self.account_of(id)? else {
            return Ok(None);
        };
        // Clear the old default first so the unique index never sees two defaults.
        self.conn.execute(
            "UPDATE identities SET is_default = 0 WHERE account_id = ?1 AND is_default",
            [account.0],
        )?;
        self.conn
            .execute("UPDATE identities SET is_default = 1 WHERE id = ?1", [id.0])?;
        Ok(Some(account))
    }

    pub(crate) fn account_of(&self, id: IdentityId) -> Result<Option<AccountId>> {
        Ok(self
            .conn
            .prepare_cached("SELECT account_id FROM identities WHERE id = ?1")?
            .query_row([id.0], |r| Ok(AccountId(r.get(0)?)))
            .optional()?)
    }

    /// Returns sending details for `account`'s identity `id`, or `None` if missing.
    pub fn sending(&self, account: AccountId, id: IdentityId) -> Result<Option<Sending>> {
        let sql = format!(
            "SELECT {COLUMNS}, smtp_max_size, smtp_8bitmime,
                    secret_key
             FROM identities
             WHERE account_id = :account AND id = :id"
        );
        Ok(self
            .conn
            .prepare_cached(&sql)?
            .query_row(named_params! { ":account": account.0, ":id": id.0 }, |r| {
                let max_size = size_limit(r, "smtp_max_size")?;
                let eight_bit: Option<bool> = r.get("smtp_8bitmime")?;
                Ok(Sending {
                    identity: from_row(r)?,
                    // Both SMTP columns are recorded together before any connection uses them.
                    smtp: eight_bit.map(|eight_bit_mime| SmtpAnnounced {
                        max_size,
                        eight_bit_mime,
                    }),
                    own_key: r.get("secret_key")?,
                })
            })
            .optional()?)
    }

    pub fn set_smtp_announced(&self, id: IdentityId, smtp: SmtpAnnounced) -> Result<()> {
        self.conn.execute(
            "UPDATE identities SET smtp_max_size = ?2, smtp_8bitmime = ?3 WHERE id = ?1",
            (id.0, size_limit_column(smtp.max_size), smtp.eight_bit_mime),
        )?;
        Ok(())
    }

    /// Records whether this identity's SMTP server saves sent messages automatically (`None`
    /// resets to auto-detection). Returns the account ID, or `None` if `id` does not exist.
    pub fn set_saves_sent(&self, id: IdentityId, saves: Option<bool>) -> Result<Option<AccountId>> {
        Ok(self
            .conn
            .query_row(
                "UPDATE identities SET saves_sent = ?2 WHERE id = ?1 RETURNING account_id",
                (id.0, saves),
                |r| Ok(AccountId(r.get(0)?)),
            )
            .optional()?)
    }

    /// Updates the identity's display name (`None` clears it). Returns the account ID and
    /// whether the name changed, or `None` if `id` does not exist.
    pub(crate) fn set_display_name(
        &self,
        id: IdentityId,
        name: Option<&str>,
    ) -> Result<Option<(AccountId, bool)>> {
        let Some(identity) = self.get(id)? else {
            return Ok(None);
        };
        let account = identity.account_id;
        if identity.display_name.as_deref() == name {
            return Ok(Some((account, false)));
        }
        self.conn.execute(
            "UPDATE identities SET display_name = ?2 WHERE id = ?1",
            (id.0, name),
        )?;
        Ok(Some((account, true)))
    }

    /// Returns the IDs of `account`'s identities that send with their own password instead of
    /// the account's credentials.
    pub fn own_logins(&self, account: AccountId) -> Result<Vec<IdentityId>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id FROM identities WHERE account_id = ?1 AND secret_key IS NOT NULL",
        )?;
        let rows = stmt.query_map([account.0], |r| r.get(0).map(IdentityId))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Returns the keyring entry names for `account`'s identities that have their own
    /// credentials, for cleanup when deleting the account.
    pub fn secret_keys(&self, account: AccountId) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT secret_key FROM identities
             WHERE account_id = ?1 AND secret_key IS NOT NULL",
        )?;
        let rows = stmt.query_map([account.0], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Validates deletion of `id` and returns `(account, default_identity)`. Fails if `id` is
    /// the default identity or still has outbox entries (which would lose their SMTP server).
    /// Returns `None` if `id` does not exist.
    pub(crate) fn successor(&self, id: IdentityId) -> Result<Option<(AccountId, IdentityId)>> {
        let Some(identity) = self.get(id)? else {
            return Ok(None);
        };
        if identity.is_default {
            return Err(Error::Conflict(format!(
                "identity {id} is the account's default; make another one the default first"
            )));
        }
        let queued: i64 = self.conn.query_row(
            "SELECT count(*) FROM outbox WHERE identity_id = ?1",
            [id.0],
            |r| r.get(0),
        )?;
        if queued > 0 {
            return Err(Error::Conflict(format!(
                "identity {id} has messages in the outbox; wait for them to be sent, or \
                 cancel them first"
            )));
        }
        let account = identity.account_id;
        let default = self
            .default_of(account)?
            .ok_or_else(|| Error::Conflict(format!("account {account} has no default identity")))?;
        Ok(Some((account, default)))
    }

    /// Deletes identity `id` after [`successor`](Self::successor) confirms no drafts or outbox
    /// entries depend on it. Returns its own keyring key if it had one.
    pub(crate) fn delete(&self, id: IdentityId) -> Result<Option<String>> {
        Ok(self.conn.query_row(
            "DELETE FROM identities WHERE id = ?1 RETURNING secret_key",
            [id.0],
            |r| r.get(0),
        )?)
    }

    /// Resolves `id` (or the account's default when `None`), failing if `id` belongs to a
    /// different account.
    pub(crate) fn resolve(&self, account: AccountId, id: Option<IdentityId>) -> Result<IdentityId> {
        let Some(id) = id else {
            return self
                .default_of(account)?
                .ok_or_else(|| Error::Invalid(format!("account {account} not found")));
        };
        match self.account_of(id)? {
            Some(owner) if owner == account => Ok(id),
            Some(_) => Err(Error::Invalid(format!(
                "identity {id} belongs to another account"
            ))),
            None => Err(Error::Invalid(format!("identity {id} not found"))),
        }
    }
}

fn from_row(row: &Row<'_>) -> rusqlite::Result<Identity> {
    Ok(Identity {
        id: IdentityId(row.get("id")?),
        account_id: AccountId(row.get("account_id")?),
        email: row.get("email")?,
        display_name: row.get("display_name")?,
        username: row.get("username")?,
        smtp: server(row, "smtp")?,
        is_default: row.get("is_default")?,
        own_login: row.get("own_login")?,
        saves_sent: row.get("saves_sent")?,
        created_at: row.get("created_at")?,
    })
}

#[cfg(test)]
mod tests {
    use catmail_types::{BlobHash, DraftContent, DraftId, Security, ServerConfig};

    use super::*;
    use crate::DeletedIdentity;
    use crate::outbox::NewOutboxEntry;
    use crate::test_util::{self, TestStore};

    fn new_identity(email: &str) -> NewIdentity {
        NewIdentity {
            email: email.into(),
            display_name: Some("Newsletter".into()),
            username: "resend".into(),
            smtp: ServerConfig {
                host: "smtp.resend.com".into(),
                port: 465,
                security: Security::Tls,
            },
        }
    }

    fn add(store: &TestStore, account: AccountId, email: &str) -> Identity {
        store
            .write(|db| {
                db.identities().insert(
                    account,
                    &new_identity(email),
                    &format!("key:{account}:{email}"),
                    None,
                )
            })
            .unwrap()
            .unwrap()
    }

    fn default_of(store: &TestStore, account: AccountId) -> IdentityId {
        store
            .read(|db| db.identities().default_of(account))
            .unwrap()
            .unwrap()
    }

    fn draft(store: &TestStore, account: AccountId, identity: Option<IdentityId>) -> DraftId {
        store
            .write(|db| {
                db.drafts()
                    .insert(account, identity, &DraftContent::default(), None, 1)
            })
            .unwrap()
    }

    fn identity_of(store: &TestStore, draft: DraftId) -> IdentityId {
        store
            .read(|db| db.drafts().get(draft))
            .unwrap()
            .unwrap()
            .identity
    }

    #[test]
    fn insert_list_and_refuse_duplicates() {
        let store = test_util::store();
        let a = test_util::account(&store, "a@example.com");
        let own = default_of(&store, a);
        let first = add(&store, a, "news@example.com");
        assert_eq!(first.account_id, a);
        assert!(!first.is_default);
        // The account's own address through another SMTP server behaves like any other identity.
        let again = add(&store, a, "a@example.com");
        let list: Vec<_> = store
            .read(|db| db.identities().list(a))
            .unwrap()
            .into_iter()
            .map(|i| i.id)
            .collect();
        assert_eq!(list, [own, first.id, again.id], "the default first");
        let sending = |id| {
            store
                .read(|db| db.identities().sending(a, id))
                .unwrap()
                .unwrap()
        };
        assert_eq!(sending(own).identity.id, own);
        assert_eq!(sending(own).own_key, None, "the account's login");
        assert_eq!(
            sending(first.id).own_key,
            Some(format!("key:{a}:news@example.com")),
            "its own password"
        );
        assert_eq!(sending(first.id).smtp, None);
        let announced = SmtpAnnounced {
            max_size: Some(1000),
            eight_bit_mime: false,
        };
        store
            .write(|db| db.identities().set_smtp_announced(first.id, announced))
            .unwrap();
        assert_eq!(sending(first.id).smtp, Some(announced));

        // Duplicate address, SMTP server, and login.
        let twice = store.write(|db| {
            db.identities()
                .insert(a, &new_identity("NEWS@example.com"), "key:other", None)
        });
        assert!(matches!(twice, Err(Error::AlreadyExists(_))), "{twice:?}");
        // Another account may still use the same address.
        let b = test_util::account(&store, "b@example.com");
        add(&store, b, "news@example.com");
        let missing = store.write(|db| {
            db.identities()
                .insert(AccountId(99), &new_identity("x@example.com"), "key:x", None)
        });
        assert!(matches!(missing, Ok(None)));
    }

    #[test]
    fn drafts_are_written_as_the_default_unless_told() {
        let store = test_util::store();
        let a = test_util::account(&store, "a@example.com");
        let b = test_util::account(&store, "b@example.com");
        let theirs = add(&store, b, "news@example.com");
        let id = draft(&store, a, None);
        assert_eq!(identity_of(&store, id), default_of(&store, a));

        // Drafts must use an identity belonging to the same account.
        let content = DraftContent::default();
        let insert = store.write(|db| db.drafts().insert(a, Some(theirs.id), &content, None, 1));
        assert!(matches!(insert, Err(Error::Invalid(_))), "{insert:?}");

        let mine = add(&store, a, "news@example.com");
        store
            .write(|db| db.drafts().update(id, mine.id, &content, 3))
            .unwrap();
        assert_eq!(identity_of(&store, id), mine.id);
    }

    #[test]
    fn a_draft_may_be_sent_as_any_accounts_identity() {
        let store = test_util::store();
        let a = test_util::account(&store, "a@example.com");
        let b = test_util::account(&store, "b@example.com");
        let theirs = add(&store, b, "news@example.com");
        let mine = add(&store, a, "news@example.com");
        let id = draft(&store, b, None);
        let senders: Vec<IdentityId> = store
            .read(|db| db.drafts().senders(id))
            .unwrap()
            .into_iter()
            .map(|i| i.id)
            .collect();
        assert_eq!(
            senders,
            [
                default_of(&store, a),
                mine.id,
                default_of(&store, b),
                theirs.id
            ],
            "by account, the default first"
        );
        assert!(
            store
                .read(|db| db.drafts().senders(DraftId(99)))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn the_default_can_be_changed_but_not_deleted() {
        let store = test_util::store();
        let a = test_util::account(&store, "a@example.com");
        let own = default_of(&store, a);
        let news = add(&store, a, "news@example.com");
        let refused = store.write(|db| db.delete_identity(own, 5));
        assert!(matches!(refused, Err(Error::Conflict(_))), "{refused:?}");

        assert_eq!(
            store
                .write(|db| db.identities().set_default(news.id))
                .unwrap(),
            Some(a)
        );
        assert_eq!(default_of(&store, a), news.id);
        let list = store.read(|db| db.identities().list(a)).unwrap();
        assert_eq!((list[0].id, list[0].is_default), (news.id, true));
        assert_eq!((list[1].id, list[1].is_default), (own, false));
        // New drafts now use the new default, so the old default can be deleted.
        let id = draft(&store, a, None);
        assert_eq!(identity_of(&store, id), news.id);
        let deleted = store.write(|db| db.delete_identity(own, 5)).unwrap();
        assert_eq!(
            deleted.map(|d| d.secret_key),
            Some(None),
            "it had the account's"
        );
        assert_eq!(
            store
                .write(|db| db.identities().set_default(IdentityId(99)))
                .unwrap(),
            None
        );
    }

    #[test]
    fn saves_sent_is_unset_until_told_and_can_be_unset_again() {
        let store = test_util::store();
        let a = test_util::account(&store, "a@example.com");
        let news = add(&store, a, "news@example.com");
        assert_eq!(news.saves_sent, None);
        let saves_sent = |id| {
            store
                .read(|db| db.identities().get(id))
                .unwrap()
                .unwrap()
                .saves_sent
        };
        for saves in [Some(true), Some(false), None] {
            assert_eq!(
                store
                    .write(|db| db.identities().set_saves_sent(news.id, saves))
                    .unwrap(),
                Some(a)
            );
            assert_eq!(saves_sent(news.id), saves);
        }
        assert_eq!(saves_sent(default_of(&store, a)), None, "only that one");
        assert_eq!(
            store
                .write(|db| db.identities().set_saves_sent(IdentityId(99), Some(true)))
                .unwrap(),
            None
        );
    }

    #[test]
    fn renaming_one_uploads_its_drafts_again() {
        let store = test_util::store();
        let a = test_util::account(&store, "a@example.com");
        let own = default_of(&store, a);
        let news = add(&store, a, "news@example.com");
        let mine = draft(&store, a, Some(news.id));
        let other = draft(&store, a, None);
        let snapshot = |id| store.read(|db| db.drafts().snapshot(id)).unwrap().unwrap();
        let revision = |id| snapshot(id).revision;
        let (before, other_before) = (revision(mine), revision(other));
        let rename = |id, name| store.write(|db| db.set_identity_name(id, name)).unwrap();
        let name = |id| {
            store
                .read(|db| db.identities().get(id))
                .unwrap()
                .unwrap()
                .display_name
        };

        assert_eq!(rename(news.id, Some("Weekly")), Some((a, 1)));
        assert_eq!(name(news.id).as_deref(), Some("Weekly"));
        assert_eq!(name(own), None, "only that one");
        assert_eq!(revision(mine), before + 1);
        assert_eq!(revision(other), other_before, "written as another");
        assert_eq!(snapshot(mine).draft.updated_at, 1, "not edited by the user");
        // Re-setting the same display name makes no change.
        assert_eq!(rename(news.id, Some("Weekly")), Some((a, 0)));
        assert_eq!(revision(mine), before + 1);

        assert_eq!(rename(news.id, None), Some((a, 1)));
        assert_eq!(name(news.id), None);
        assert_eq!(rename(IdentityId(99), Some("x")), None);
    }

    #[test]
    fn by_email_prefers_the_default_then_the_oldest() {
        let store = test_util::store();
        let a = test_util::account(&store, "a@example.com");
        let b = test_util::account(&store, "b@example.com");
        let own = default_of(&store, a);
        let by_email = |account, email: &str| {
            store
                .read(|db| db.identities().by_email(account, email))
                .unwrap()
        };
        let first = add(&store, a, "news@example.com");
        let second = store
            .write(|db| {
                let other_login = NewIdentity {
                    username: "other".into(),
                    ..new_identity("news@example.com")
                };
                db.identities().insert(a, &other_login, "key:other", None)
            })
            .unwrap()
            .unwrap();
        assert_eq!(by_email(a, "NEWS@example.com"), Some(first.id));
        store
            .write(|db| db.identities().set_default(second.id))
            .unwrap();
        assert_eq!(by_email(a, "news@example.com"), Some(second.id));
        // For the account's own address on another server, the default identity is older.
        add(&store, a, "a@example.com");
        assert_eq!(by_email(a, "a@example.com"), Some(own));
        assert_eq!(by_email(a, "b@example.com"), None, "another account's");
        assert_eq!(by_email(b, "news@example.com"), None);
    }

    #[test]
    fn deleting_one_hands_its_drafts_to_the_default_but_not_its_outbox() {
        let store = test_util::store();
        let a = test_util::account(&store, "a@example.com");
        let identity = add(&store, a, "news@example.com");
        let written = draft(&store, a, Some(identity.id));
        let sending = draft(&store, a, Some(identity.id));
        let revision = |id| {
            store
                .read(|db| Ok(db.drafts().snapshot(id)?.unwrap().revision))
                .unwrap()
        };
        let before = revision(written);
        let outbox = store
            .write(|db| {
                db.outbox().queue(
                    &NewOutboxEntry {
                        account: a,
                        draft: sending,
                        revision: revision(sending),
                        raw: BlobHash::parse(&"a".repeat(64)).unwrap(),
                        message_id: "m@example.com".into(),
                        subject: "s".into(),
                        envelope_from: "news@example.com".into(),
                        recipients: vec!["b@example.com".into()],
                        scheduled_at: None,
                    },
                    1,
                )
            })
            .unwrap();
        let entry = store.read(|db| db.outbox().get(outbox)).unwrap().unwrap();
        assert_eq!(entry.identity, identity.id, "the draft's");

        let refused = store.write(|db| db.delete_identity(identity.id, 5));
        assert!(matches!(refused, Err(Error::Conflict(_))), "{refused:?}");
        store.write(|db| db.cancel_outbox(outbox)).unwrap();
        let deleted = store
            .write(|db| db.delete_identity(identity.id, 5))
            .unwrap();
        assert_eq!(
            deleted,
            Some(DeletedIdentity {
                account: a,
                secret_key: Some(format!("key:{a}:news@example.com")),
                // The cancelled outbox entry returns its draft to editable state.
                drafts: 2,
            })
        );
        let written = store.read(|db| db.drafts().get(written)).unwrap().unwrap();
        assert_eq!(written.identity, default_of(&store, a));
        assert_eq!(revision(written.id), before + 1, "uploaded again");
        assert_eq!(written.updated_at, 5);
        // A caller using the stale identity ID still saves the draft under the default identity.
        let saved = DraftContent {
            subject: "later".into(),
            ..written.content.clone()
        };
        store
            .write(|db| db.drafts().update(written.id, identity.id, &saved, 6))
            .unwrap();
        let again = store
            .read(|db| db.drafts().get(written.id))
            .unwrap()
            .unwrap();
        assert_eq!(again.content, saved);
        assert_eq!(again.identity, default_of(&store, a));
        assert_eq!(
            store
                .write(|db| db.delete_identity(identity.id, 5))
                .unwrap(),
            None
        );
    }

    #[test]
    fn they_go_with_their_account() {
        let store = test_util::store();
        let a = test_util::account(&store, "a@example.com");
        let identity = add(&store, a, "news@example.com");
        draft(&store, a, Some(identity.id));
        assert_eq!(
            store.read(|db| db.identities().secret_keys(a)).unwrap(),
            [format!("key:{a}:news@example.com")]
        );
        store.write(|db| db.accounts().delete(a)).unwrap();
        assert_eq!(
            store.read(|db| db.identities().get(identity.id)).unwrap(),
            None
        );
        assert!(store.read(|db| db.identities().list(a)).unwrap().is_empty());
    }
}
