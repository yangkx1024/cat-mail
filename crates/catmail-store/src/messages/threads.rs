//! Conversations: which stored messages belong together.
//!
//! Every stored message has a conversation (`messages.thread_id`), given in the write that
//! stores it. On Gmail it is the server's `X-GM-THRID`. On a standard account it comes from
//! the headers: `thread_refs` maps each `Message-ID` a message has or names (`In-Reply-To`,
//! `References`) to a conversation, and a message joins the conversations of the IDs it
//! names, so the order of arrival doesn't matter and neither does the folder.

use catmail_types::{AccountId, ConversationMessage, FolderId, MessageId};
use rusqlite::{OptionalExtension, params};

use super::lists::{SUMMARY_COLUMNS, summary_from_row};
use super::{Messages, NewMessage};
use crate::Result;
use crate::columns::{id_list, to_json};

impl Messages<'_> {
    /// Returns the messages of `id`'s conversation, `id` included, oldest first: every
    /// row of the account in it, whichever folder holds it. Copies of one message (the same
    /// `Message-ID` in two folders) are each a row. Empty if `id` does not exist.
    pub fn conversation(&self, id: MessageId) -> Result<Vec<ConversationMessage>> {
        let sql = format!(
            "SELECT {SUMMARY_COLUMNS}, m.message_id_hdr FROM messages m
             WHERE m.thread_id = (SELECT thread_id FROM messages WHERE id = ?1)
             ORDER BY m.list_date, m.id"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map([id.0], |r| {
            Ok(ConversationMessage {
                summary: summary_from_row(r)?,
                message_id: r.get("message_id_hdr")?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Puts the newly stored row `id` in its conversation.
    pub(super) fn group_new(&self, account: AccountId, id: i64, m: &NewMessage) -> Result<()> {
        let ids = (m.message_id.iter())
            .chain(&m.in_reply_to)
            .chain(&m.references)
            .map(String::as_str);
        self.group(account.0, id, m.gm_thrid.map(|v| v as i64), ids)
    }

    /// Groups up to `limit` rows that have no conversation (stored before messages had
    /// one), oldest first, from the headers they were stored with. Returns how many there
    /// were: fewer than `limit` means none are left.
    pub(crate) fn group_some(&self, limit: usize) -> Result<usize> {
        let rows: Vec<(i64, i64, Option<i64>, Vec<String>)> = self
            .conn
            .prepare_cached(
                "SELECT id, account_id, gm_thrid, message_id_hdr, in_reply_to_hdr, references_hdr
                 FROM messages WHERE thread_id IS NULL ORDER BY id LIMIT ?1",
            )?
            .query_map([limit as i64], |r| {
                let mut ids = id_list(r, "message_id_hdr")?;
                ids.extend(id_list(r, "in_reply_to_hdr")?);
                ids.extend(id_list(r, "references_hdr")?);
                Ok((r.get("id")?, r.get("account_id")?, r.get("gm_thrid")?, ids))
            })?
            .collect::<rusqlite::Result<_>>()?;
        for (id, account, gm_thrid, ids) in &rows {
            self.group(*account, *id, *gm_thrid, ids.iter().map(String::as_str))?;
        }
        Ok(rows.len())
    }

    /// Sets the conversation of row `id`: the one of `gm_thrid` on Gmail, else the one
    /// the Message-IDs in `ids` (its own and those it refers to) belong to.
    fn group<'a>(
        &self,
        account: i64,
        id: i64,
        gm_thrid: Option<i64>,
        ids: impl Iterator<Item = &'a str>,
    ) -> Result<()> {
        let thread = match gm_thrid {
            Some(gm_thrid) => self.gmail_thread(account, gm_thrid)?,
            None => self.thread_of(account, &ids.collect::<Vec<_>>())?,
        };
        self.conn
            .prepare_cached("UPDATE messages SET thread_id = ?2 WHERE id = ?1")?
            .execute(params![id, thread])?;
        Ok(())
    }

    /// Returns the account's conversation for Gmail's `gm_thrid`, new if it had none.
    fn gmail_thread(&self, account: i64, gm_thrid: i64) -> Result<i64> {
        let known = self
            .conn
            .prepare_cached("SELECT id FROM threads WHERE account_id = ?1 AND gm_thrid = ?2")?
            .query_row(params![account, gm_thrid], |r| r.get(0))
            .optional()?;
        if let Some(thread) = known {
            return Ok(thread);
        }
        self.conn
            .prepare_cached("INSERT INTO threads (account_id, gm_thrid) VALUES (?1, ?2)")?
            .execute(params![account, gm_thrid])?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Returns the conversation that the Message-IDs `ids` belong to on a standard account,
    /// and records them as its own. IDs that were in different conversations bring those
    /// together into the oldest (a reply stored before what it answers, or a message naming
    /// two conversations); none known starts a new one, as does a message with no IDs.
    fn thread_of(&self, account: i64, ids: &[&str]) -> Result<i64> {
        let ids = to_json(ids);
        let known: Vec<i64> = self
            .conn
            .prepare_cached(
                "SELECT DISTINCT thread_id FROM thread_refs
                 WHERE account_id = ?1 AND message_id_hdr IN (SELECT value FROM json_each(?2))
                 ORDER BY thread_id",
            )?
            .query_map(params![account, ids], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let thread = match known.split_first() {
            Some((&oldest, joining)) => {
                for &joined in joining {
                    self.join(joined, oldest)?;
                }
                oldest
            }
            None => {
                self.conn
                    .prepare_cached("INSERT INTO threads (account_id) VALUES (?1)")?
                    .execute([account])?;
                self.conn.last_insert_rowid()
            }
        };
        // `WHERE true` keeps the parser from reading ON as a join's.
        self.conn
            .prepare_cached(
                "INSERT INTO thread_refs (account_id, message_id_hdr, thread_id)
                 SELECT ?1, value, ?3 FROM json_each(?2) WHERE true
                 ON CONFLICT DO NOTHING",
            )?
            .execute(params![account, ids, thread])?;
        Ok(thread)
    }

    /// Moves everything in conversation `from` to `into`, of the same account, and notes
    /// the folders of the rows that move (see [`touched_folders`](Self::touched_folders)):
    /// their lists hold rows of another conversation now, wherever the message that brought
    /// the two together was stored. Only standard accounts get here, so a row's folder is
    /// all that shows it.
    fn join(&self, from: i64, into: i64) -> Result<()> {
        let mut moved = self.conn.prepare_cached(
            "UPDATE messages SET thread_id = ?2 WHERE thread_id = ?1 RETURNING folder_id",
        )?;
        let folders = moved.query_map(params![from, into], |r| Ok(FolderId(r.get(0)?)))?;
        for folder in folders {
            self.touched.borrow_mut().insert(folder?);
        }
        self.conn
            .prepare_cached("UPDATE thread_refs SET thread_id = ?2 WHERE thread_id = ?1")?
            .execute(params![from, into])?;
        self.conn
            .prepare_cached("DELETE FROM threads WHERE id = ?1")?
            .execute([from])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use catmail_types::{ConversationRow, FolderRole, MessageSummary, ThreadId};

    use super::super::fixtures::{copy, folders, inbox, inserted, setup};
    use super::*;
    use crate::Store;
    use crate::test_util::{self, TestStore};

    /// A message whose subject is its `Message-ID`, referring to `references`; `date` is
    /// its UID.
    fn mail(uid: u32, id: &str, references: &[&str]) -> NewMessage {
        NewMessage {
            subject: Some(id.into()),
            references: references.iter().map(|r| r.to_string()).collect(),
            ..copy(uid, Some(id))
        }
    }

    /// The conversation of the message at `uid` in `folder`, and its subjects in order.
    fn conversation(store: &Store, folder: FolderId, uid: u32) -> (ThreadId, Vec<String>) {
        let id = test_util::message_id(store, folder, uid);
        let found = store.read(|db| db.messages().conversation(id)).unwrap();
        let found: Vec<_> = found.into_iter().map(|m| m.summary).collect();
        let thread = found[0].thread_id;
        assert!(found.iter().all(|m| m.thread_id == thread));
        assert!(found.iter().any(|m| m.id == id));
        (
            thread,
            found.into_iter().map(|m| m.subject.unwrap()).collect(),
        )
    }

    #[test]
    fn a_reply_joins_what_it_answers_in_whichever_folder() {
        let (store, account, _) = setup();
        let at = folders(
            &store,
            account,
            &[
                ("INBOX", None),
                ("Sent", Some(FolderRole::Sent)),
                ("Kept", None),
            ],
        );
        let (inbox, sent, kept) = (at["INBOX"], at["Sent"], at["Kept"]);
        inserted(&store, account, inbox, &[mail(1, "a", &[])]);
        inserted(&store, account, sent, &[mail(2, "b", &["a"])]);
        // One naming its parent in In-Reply-To alone, one unrelated, and a copy of "a".
        let replied = NewMessage {
            in_reply_to: vec!["b".into()],
            ..mail(3, "c", &[])
        };
        inserted(&store, account, inbox, &[replied, mail(4, "other", &[])]);
        inserted(&store, account, kept, &[mail(5, "a", &[])]);

        let (thread, subjects) = conversation(&store, inbox, 1);
        assert_eq!(subjects, ["a", "b", "c", "a"]);
        assert_eq!(conversation(&store, sent, 2), (thread, subjects.clone()));
        assert_eq!(conversation(&store, kept, 5), (thread, subjects));
        let (other, subjects) = conversation(&store, inbox, 4);
        assert_eq!(subjects, ["other"]);
        assert_ne!(other, thread);
    }

    #[test]
    fn a_list_by_conversation_has_a_row_for_each_with_its_newest_message() {
        use catmail_types::{FlagFilter, Flags, ListFilter, ListQuery};

        let (store, account, _) = setup();
        let at = folders(
            &store,
            account,
            &[("INBOX", None), ("Sent", Some(FolderRole::Sent))],
        );
        let (inbox, sent) = (at["INBOX"], at["Sent"]);
        let read = |uid, id: &str, references: &[&str]| {
            let mut read = mail(uid, id, references);
            read.state.flags = Flags::SEEN;
            read
        };
        // "a" and its two answers in INBOX, the newest of them read; one answer in Sent.
        let batch = [
            mail(1, "a", &[]),
            mail(2, "other", &[]),
            mail(3, "c", &["a"]),
            read(4, "d", &["a"]),
        ];
        inserted(&store, account, inbox, &batch);
        inserted(&store, account, sent, &[mail(5, "b", &["a"])]);

        let list = |query: ListQuery| {
            let rows = store
                .read(|db| db.messages().list_conversations(inbox, &query))
                .unwrap();
            let subject = |m: &MessageSummary| m.subject.clone().unwrap();
            let row = |row: &ConversationRow| {
                let others = row.others.iter().map(subject).collect();
                (subject(&row.message), others)
            };
            let rows: Vec<(String, Vec<String>)> = rows.iter().map(row).collect();
            rows
        };
        let row = |head: &str, others: &[&str]| {
            let others = others.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            (head.to_owned(), others)
        };
        // What Sent holds of the conversation is not in this list.
        assert_eq!(
            list(ListQuery::new(10)),
            [row("d", &["c", "a"]), row("other", &[])]
        );
        let messages = store.read(|db| db.messages().list(inbox, &ListQuery::new(10)));
        assert_eq!(messages.unwrap().len(), 4);

        // Pages follow the rows: nothing of a conversation comes back as a row of its own.
        let first = store
            .read(|db| db.messages().list_conversations(inbox, &ListQuery::new(1)))
            .unwrap();
        let after = |m: &MessageSummary| ListQuery {
            after: Some(m.cursor()),
            ..ListQuery::new(1)
        };
        assert_eq!(list(after(&first[0].message)), [row("other", &[])]);
        let second = store
            .read(|db| {
                db.messages()
                    .list_conversations(inbox, &after(&first[0].message))
            })
            .unwrap();
        assert_eq!(list(after(&second[0].message)), []);

        // A row that is shown stays the row of its conversation on the next page: "d", kept
        // in view though it is read. Without that, "c" would follow as a row of its own.
        let unread = |also: Vec<MessageId>, after| ListQuery {
            filter: ListFilter {
                also,
                ..ListFilter::new(FlagFilter::Unread)
            },
            after,
            ..ListQuery::new(10)
        };
        let first = &first[0].message;
        let (shown, cursor) = (vec![first.id], Some(first.cursor()));
        assert_eq!(list(unread(shown, cursor)), [row("other", &[])]);
        assert_eq!(
            list(unread(Vec::new(), cursor)),
            [row("c", &["d", "a"]), row("other", &[])]
        );

        // Filtered, the row is the newest that the filter lets through, whichever index
        // the filter reads; it still stands for all the list holds.
        for flags in [FlagFilter::Unread, FlagFilter::Unflagged] {
            let filtered = ListQuery {
                filter: ListFilter::new(flags),
                ..ListQuery::new(10)
            };
            let all = if flags == FlagFilter::Unread {
                [row("c", &["d", "a"]), row("other", &[])]
            } else {
                [row("d", &["c", "a"]), row("other", &[])]
            };
            assert_eq!(list(filtered), all, "{flags:?}");
        }

        // Merged with Sent, each folder has its own row for what it holds of "a".
        let merged = store
            .read(|db| {
                let folders = [db.folders().get(inbox)?, db.folders().get(sent)?];
                let parts = folders
                    .iter()
                    .flatten()
                    .map(catmail_types::UnifiedPart::Folder);
                db.messages()
                    .list_merged_conversations(parts, &ListQuery::new(10))
            })
            .unwrap();
        let mut rows: Vec<(String, usize)> = merged
            .iter()
            .map(|row| (row.message.subject.clone().unwrap(), row.others.len()))
            .collect();
        rows.sort();
        let row = |head: &str, others| (head.to_owned(), others);
        assert_eq!(rows, [row("b", 0), row("d", 2), row("other", 0)]);
    }

    #[test]
    fn the_order_of_arrival_does_not_matter() {
        let (store, account, inbox) = setup();
        let inbox = inbox.id;
        // The reply before what it answers.
        inserted(&store, account, inbox, &[mail(2, "b", &["a"])]);
        inserted(&store, account, inbox, &[mail(1, "a", &[])]);
        assert_eq!(conversation(&store, inbox, 1).1, ["a", "b"]);

        // Two conversations, until a message names both: the older one stands for all.
        inserted(
            &store,
            account,
            inbox,
            &[mail(3, "x", &[]), mail(4, "y", &[])],
        );
        let (x, _) = conversation(&store, inbox, 3);
        assert_ne!(conversation(&store, inbox, 4).0, x);
        assert_eq!(test_util::count(&store, "threads"), 3);
        inserted(&store, account, inbox, &[mail(5, "z", &["x", "y"])]);
        assert_eq!(
            conversation(&store, inbox, 4),
            (x, vec!["x".into(), "y".into(), "z".into()])
        );
        assert_eq!(test_util::count(&store, "threads"), 2);
        // What named the conversation that went still leads here.
        inserted(&store, account, inbox, &[mail(6, "w", &["y"])]);
        assert_eq!(conversation(&store, inbox, 6).1, ["x", "y", "z", "w"]);
    }

    #[test]
    fn a_merge_reports_the_folders_whose_rows_change_conversation() {
        let (store, account, _) = setup();
        let at = folders(
            &store,
            account,
            &[
                ("INBOX", None),
                ("Sent", Some(FolderRole::Sent)),
                ("Kept", None),
            ],
        );
        let (inbox, sent, kept) = (at["INBOX"], at["Sent"], at["Kept"]);
        inserted(&store, account, sent, &[mail(1, "b", &[])]);
        inserted(
            &store,
            account,
            kept,
            &[mail(2, "x", &[]), mail(3, "y", &["x"])],
        );
        let stored = |folder, message: NewMessage| {
            store
                .write(|db| {
                    let messages = db.messages();
                    messages.upsert(account, folder, &[message])?;
                    Ok(messages.touched_folders())
                })
                .unwrap()
        };
        let (b, _) = conversation(&store, sent, 1);
        // Joining one conversation leaves every row elsewhere as it was.
        assert_eq!(stored(inbox, mail(4, "c", &["b"])), []);
        // Naming two brings the newer one over: the rows in Kept change, those in Sent
        // (and the one that arrived a moment ago) don't.
        assert_eq!(stored(inbox, mail(5, "d", &["b", "x"])), [kept]);
        assert_eq!(conversation(&store, kept, 3).0, b);
        assert_eq!(conversation(&store, sent, 1).0, b);
        assert_eq!(stored(inbox, mail(6, "e", &["y", "c"])), []);
    }

    #[test]
    fn messages_without_ids_and_other_accounts_stay_apart() {
        let (store, account, mine) = setup();
        inserted(
            &store,
            account,
            mine.id,
            &[copy(1, None), copy(2, None), mail(3, "a", &[])],
        );
        assert_eq!(conversation(&store, mine.id, 1).1, ["subject 1"]);
        assert_eq!(conversation(&store, mine.id, 2).1, ["subject 2"]);

        let theirs = test_util::account(&store, "b@example.com");
        let their_inbox = inbox(&store, theirs).id;
        inserted(&store, theirs, their_inbox, &[mail(1, "r", &["a"])]);
        assert_eq!(conversation(&store, their_inbox, 1).1, ["r"]);
        assert_eq!(conversation(&store, mine.id, 3).1, ["a"]);
    }

    #[test]
    fn gmail_follows_the_servers_thread_not_the_headers() {
        let store = test_util::store();
        let (account, at) = test_util::gmail(&store);
        let (all, trash) = (at["[Gmail]/All Mail"], at["[Gmail]/Trash"]);
        let threaded = |uid, id: &str, references: &[&str], gm_thrid| NewMessage {
            gm_thrid: Some(gm_thrid),
            ..mail(uid, id, references)
        };
        let in_all = [
            NewMessage {
                gm_msgid: Some(1),
                ..threaded(1, "a", &[], 7)
            },
            // Gmail split this one off, whatever it refers to.
            NewMessage {
                gm_msgid: Some(2),
                ..threaded(2, "b", &["a"], u64::MAX)
            },
        ];
        let in_trash = [NewMessage {
            gm_msgid: Some(3),
            ..threaded(1, "c", &[], 7)
        }];
        inserted(&store, account, all, &in_all);
        inserted(&store, account, trash, &in_trash);

        assert_eq!(conversation(&store, all, 1).1, ["a", "c"]);
        assert_eq!(conversation(&store, all, 2).1, ["b"]);
        assert_eq!(test_util::count(&store, "thread_refs"), 0);
        // Moved by another client: the row keeps its conversation.
        let moved = [NewMessage {
            gm_msgid: Some(3),
            ..threaded(3, "c", &[], 7)
        }];
        inserted(&store, account, all, &moved);
        assert_eq!(conversation(&store, all, 3).1, ["a", "c"]);
    }

    #[test]
    fn a_conversation_goes_with_its_last_message() {
        let (store, account, _) = setup();
        let at = folders(
            &store,
            account,
            &[("INBOX", None), ("Sent", Some(FolderRole::Sent))],
        );
        let (inbox, sent) = (at["INBOX"], at["Sent"]);
        inserted(
            &store,
            account,
            inbox,
            &[mail(1, "a", &[]), mail(2, "other", &[])],
        );
        inserted(&store, account, sent, &[mail(1, "b", &["a"])]);
        assert_eq!(
            (
                test_util::count(&store, "threads"),
                test_util::count(&store, "thread_refs")
            ),
            (2, 3)
        );

        // "a" goes: the conversation stays for "b", and what answers "a" still finds it.
        store
            .write(|db| db.messages().delete_uids(inbox, &[1]))
            .unwrap();
        assert_eq!(test_util::count(&store, "threads"), 2);
        inserted(&store, account, inbox, &[mail(3, "c", &["a"])]);
        assert_eq!(conversation(&store, inbox, 3).1, ["b", "c"]);

        // Each way the rest can go: with the folder, then with the account.
        store
            .write(|db| db.messages().delete_uids(inbox, &[3]))
            .unwrap();
        store.write(|db| db.remove_folder(sent)).unwrap();
        assert_eq!(
            (
                test_util::count(&store, "threads"),
                test_util::count(&store, "thread_refs")
            ),
            (1, 1)
        );
        // The account goes while a conversation still has messages.
        inserted(&store, account, inbox, &[mail(4, "reply", &["other"])]);
        store.write(|db| db.accounts().delete(account)).unwrap();
        assert_eq!(test_util::count(&store, "messages"), 0);
        assert_eq!(
            (
                test_util::count(&store, "threads"),
                test_util::count(&store, "thread_refs")
            ),
            (0, 0)
        );
    }

    #[test]
    fn messages_stored_before_conversations_are_grouped_when_the_store_opens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catmail.db");
        let store = Store::open(&path).unwrap();
        let account = test_util::account(&store, "a@example.com");
        let inbox = inbox(&store, account).id;
        // As an earlier schema left them: headers, no conversation.
        let rows = [
            (1, Some("a"), None, None),
            (2, Some("b"), Some("a"), None),
            (3, Some("c"), None, Some("a b")),
            (4, None, None, None),
            (5, Some("d"), None, None),
        ];
        store
            .write(|db| {
                for (uid, id, in_reply_to, references) in rows {
                    db.conn.execute(
                        "INSERT INTO messages (account_id, folder_id, uid, date, subject,
                                               message_id_hdr, in_reply_to_hdr, references_hdr)
                         VALUES (?1, ?2, ?3, ?3, ?4, ?4, ?5, ?6)",
                        params![account.0, inbox.0, uid, id, in_reply_to, references],
                    )?;
                }
                Ok(())
            })
            .unwrap();
        // Stopped after the first batch.
        assert_eq!(store.write(|db| db.messages().group_some(2)).unwrap(), 2);
        drop(store);

        let store = TestStore::at(dir, &path);
        assert_eq!(conversation(&store, inbox, 3).1, ["a", "b", "c"]);
        assert_eq!(conversation(&store, inbox, 5).1, ["d"]);
        assert_eq!(test_util::count(&store, "threads"), 3);
        assert_eq!(store.write(|db| db.messages().group_some(2)).unwrap(), 0);
        // And a message arriving later joins them.
        inserted(&store, account, inbox, &[mail(6, "e", &["c"])]);
        assert_eq!(conversation(&store, inbox, 6).1, ["a", "b", "c", "e"]);
    }
}
