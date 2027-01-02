//! `catmail mark`, `mv`, `archive`, `rm`, `label`, and `ops`: message changes applied
//! locally first and pushed to the server immediately, like `catmail send`. Operations
//! that fail transiently remain queued for `catmail sync` or `catmail ops flush`.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::Result;
use catmail_core::{
    AccountId, DeleteMode, Flags, MailClient, MessageId, PendingOpId, ReplayCounts, ReplayReport,
};
use clap::{ArgGroup, Args, Subcommand};

use crate::cmd::{account_folders, find_folder};
use crate::exit::{Exit, Outcome};
use crate::json::{self, JsonPendingOp, JsonReplay};
use crate::output::{errln, outln, print_ops, printable};

#[derive(Args)]
#[command(group(ArgGroup::new("change").required(true).multiple(true)))]
pub(crate) struct Mark {
    /// Message IDs, as shown by `catmail ls`
    #[arg(required = true)]
    ids: Vec<i64>,
    #[arg(long, group = "change", conflicts_with = "unread")]
    read: bool,
    #[arg(long, group = "change")]
    unread: bool,
    /// Flag (star) the messages
    #[arg(long, group = "change", conflicts_with = "unflag")]
    flag: bool,
    #[arg(long, group = "change")]
    unflag: bool,
}

#[derive(Args)]
pub(crate) struct Move {
    /// Message IDs, as shown by `catmail ls`
    #[arg(required = true)]
    ids: Vec<i64>,
    /// Target folder name (e.g. Archive) in the messages' account
    #[arg(long)]
    to: String,
    /// Source folder to move out of (on Gmail, removes that label) [default: current
    /// folder]
    #[arg(long)]
    from: Option<String>,
}

#[derive(Args)]
#[command(group(ArgGroup::new("labels").required(true).multiple(true)))]
pub(crate) struct Label {
    /// Message IDs, as shown by `catmail ls`
    #[arg(required = true)]
    ids: Vec<i64>,
    /// Gmail label to add, by folder name (e.g. Work)
    #[arg(long, group = "labels")]
    add: Vec<String>,
    /// Gmail label to remove, by folder name (e.g. INBOX)
    #[arg(long, group = "labels")]
    remove: Vec<String>,
}

#[derive(Args)]
pub(crate) struct Archive {
    /// Message IDs, as shown by `catmail ls`
    #[arg(required = true)]
    ids: Vec<i64>,
}

#[derive(Args)]
pub(crate) struct Remove {
    /// Message IDs, as shown by `catmail ls`
    #[arg(required = true)]
    ids: Vec<i64>,
    /// Delete permanently instead of moving to Trash (messages already in Trash are
    /// always deleted permanently)
    #[arg(long)]
    permanent: bool,
}

#[derive(Subcommand)]
pub(crate) enum OpsCommand {
    /// List queued changes not yet pushed to the server, plus refused ones
    List,
    /// Push all queued changes to the server now
    Flush,
    /// Dismiss refused or conflicting changes
    Dismiss {
        #[arg(required = true)]
        ids: Vec<i64>,
    },
}

pub(crate) async fn mark(client: &MailClient, args: Mark, json: bool) -> Result<()> {
    let (mut add, mut remove) = (Flags::empty(), Flags::empty());
    for (on, off, flag) in [
        (args.read, args.unread, Flags::SEEN),
        (args.flag, args.unflag, Flags::FLAGGED),
    ] {
        if on {
            add.insert(flag);
        }
        if off {
            remove.insert(flag);
        }
    }
    let accounts = client
        .set_flags(message_ids(&args.ids), add, remove)
        .await?
        .accounts;
    replay(client, accounts, json).await
}

pub(crate) async fn move_messages(client: &MailClient, args: Move, json: bool) -> Result<()> {
    let messages = by_account(client, &args.ids).await?;
    // Resolve all folder names up front so a typo in one account aborts before mutating any.
    let mut moves = Vec::new();
    for (account, ids) in messages {
        let to = find_folder(client, account, &args.to).await?.id;
        let from = match &args.from {
            Some(name) => Some(find_folder(client, account, name).await?.id),
            None => None,
        };
        moves.push((account, ids, from, to));
    }
    for (_, ids, from, to) in &moves {
        client.move_messages(ids.clone(), *from, *to).await?;
    }
    replay(client, moves.into_iter().map(|(account, ..)| account), json).await
}

pub(crate) async fn label(client: &MailClient, args: Label, json: bool) -> Result<()> {
    let messages = by_account(client, &args.ids).await?;
    let mut changes = Vec::new();
    for (account, ids) in messages {
        let (mut add, mut remove) = (Vec::new(), Vec::new());
        for (names, ids) in [(&args.add, &mut add), (&args.remove, &mut remove)] {
            for name in names {
                ids.push(find_folder(client, account, name).await?.id);
            }
        }
        changes.push((account, ids, add, remove));
    }
    for (_, ids, add, remove) in &changes {
        client
            .label_messages(ids.clone(), add.clone(), remove.clone())
            .await?;
    }
    replay(
        client,
        changes.into_iter().map(|(account, ..)| account),
        json,
    )
    .await
}

pub(crate) async fn archive(client: &MailClient, args: Archive, json: bool) -> Result<()> {
    let accounts = client
        .archive_messages(message_ids(&args.ids))
        .await?
        .accounts;
    replay(client, accounts, json).await
}

pub(crate) async fn remove(client: &MailClient, args: Remove, json: bool) -> Result<()> {
    let mode = if args.permanent {
        DeleteMode::Permanent
    } else {
        DeleteMode::ToTrash
    };
    let accounts = client
        .delete_messages(message_ids(&args.ids), mode)
        .await?
        .accounts;
    replay(client, accounts, json).await
}

pub(crate) async fn ops(client: &MailClient, cmd: OpsCommand, json: bool) -> Result<()> {
    match cmd {
        OpsCommand::List => {
            let ops = client.list_pending(None).await?;
            if json {
                json::print_list::<JsonPendingOp, _>("ops", &ops)?;
            } else {
                let accounts: BTreeSet<AccountId> = ops.iter().map(|op| op.account_id).collect();
                print_ops(&ops, &account_folders(client, accounts).await?)?;
            }
            Ok(())
        }
        OpsCommand::Flush => {
            let accounts = client.list_accounts().await?;
            replay(client, accounts.into_iter().map(|a| a.id), json).await
        }
        OpsCommand::Dismiss { ids } => {
            for id in ids {
                client.dismiss_pending(PendingOpId(id)).await?;
                if !json {
                    outln!("Dismissed change {id}.")?;
                }
            }
            Ok(())
        }
    }
}

fn message_ids(ids: &[i64]) -> Vec<MessageId> {
    ids.iter().copied().map(MessageId).collect()
}

/// Groups message IDs by account (to resolve account-local folder names) while preserving
/// input order; fails if any ID is missing.
async fn by_account(
    client: &MailClient,
    ids: &[i64],
) -> Result<BTreeMap<AccountId, Vec<MessageId>>> {
    // Batch-fetch summaries; they return unsorted and omit missing IDs, so iterate `ids`
    // in order to detect missing messages and preserve order.
    let accounts: HashMap<i64, AccountId> = client
        .message_summaries(message_ids(ids))
        .await?
        .into_iter()
        .map(|m| (m.id.0, m.account_id))
        .collect();
    let mut out: BTreeMap<AccountId, Vec<MessageId>> = BTreeMap::new();
    for &id in ids {
        let account = accounts
            .get(&id)
            .ok_or_else(|| anyhow::anyhow!("message {id} not found"))?;
        out.entry(*account).or_default().push(MessageId(id));
    }
    Ok(out)
}

/// Replays queued changes for `accounts` concurrently. Returns [`Outcome::Queued`] on
/// transient failures or [`Outcome::Failed`] if any change was refused.
pub(crate) async fn replay(
    client: &MailClient,
    accounts: impl IntoIterator<Item = AccountId>,
    json: bool,
) -> Result<()> {
    let replays = Replays::of(client, accounts).await;
    if json {
        json::print_keyed("accounts", &replays.json())?;
    }
    replays.finish()
}

/// Aggregated replay results across accounts, usable when a command embeds replay output
/// inside a larger JSON object (unlike [`replay`], which prints standalone JSON).
pub(crate) struct Replays {
    results: Vec<(AccountId, ReplayReport)>,
    outcome: Outcome,
    errors: Vec<String>,
}

impl Replays {
    /// Replays pending operations for all `accounts` concurrently.
    pub(crate) async fn of(
        client: &MailClient,
        accounts: impl IntoIterator<Item = AccountId>,
    ) -> Self {
        let mut replays = tokio::task::JoinSet::new();
        for account in accounts {
            let client = client.clone();
            replays.spawn(async move { (account, client.replay_pending(account).await) });
        }
        let mut done = Self {
            results: Vec::new(),
            outcome: Outcome::Queued,
            errors: Vec::new(),
        };
        for (account, replayed) in replays.join_all().await {
            match replayed {
                Ok(report) => {
                    // Transient server/network errors keep `Outcome::Queued`; earlier
                    // refused ops are checked in `finish`.
                    if let Some(e) = &report.error {
                        if !e.transient {
                            done.outcome = Outcome::Failed;
                        }
                        done.errors.push(format!("account {account}: {e}"));
                    }
                    done.results.push((account, report));
                }
                Err(e) => {
                    done.outcome = Outcome::Failed;
                    done.errors.push(format!("account {account}: {e}"));
                }
            }
        }
        done.results.sort_by_key(|(account, _)| *account);
        done
    }

    /// Merges replay counts from an earlier operation on `account` (such as a rule's
    /// pre-sync of INBOX) into this report ([`ReplayReport::add`]). Replay `account` here
    /// first so any remaining ops are also accounted for.
    pub(crate) fn add(&mut self, account: AccountId, earlier: ReplayCounts) {
        match self.results.iter_mut().find(|(a, _)| *a == account) {
            Some((_, report)) => report.add(earlier),
            // No `ReplayReport` exists if the follow-up replay failed outright; record the
            // earlier counts standalone.
            None => {
                let mut report = ReplayReport::default();
                report.add(earlier);
                self.results.push((account, report));
                self.results.sort_by_key(|(account, _)| *account);
            }
        }
    }

    /// Formats per-account replay results for the `--json` `accounts` array.
    pub(crate) fn json(&self) -> Vec<JsonReplay> {
        self.results
            .iter()
            .map(|(account, r)| JsonReplay::new(account.0, r))
            .collect()
    }

    /// Returns `Ok(())` if every change succeeded on the server, or an [`Exit`] error
    /// summarizing failures and remaining queued work.
    pub(crate) fn finish(self) -> Result<()> {
        let Self {
            results,
            mut outcome,
            mut errors,
        } = self;
        let failed: u32 = results.iter().map(|(_, r)| r.failed).sum();
        let pending: u32 = results.iter().map(|(_, r)| r.pending).sum();
        if failed > 0 {
            outcome = Outcome::Failed;
            errors.push(refused_changes(failed));
        }
        let drafts_failed: u32 = results.iter().map(|(_, r)| r.drafts_failed).sum();
        if drafts_failed > 0 {
            outcome = Outcome::Failed;
            errors.push(refused_drafts(drafts_failed));
        }
        if !errors.is_empty() || pending > 0 {
            errors.push(format!(
                "changes not made on the server yet are kept, and made by {NEXT_FLUSH}"
            ));
        }
        if !errors.is_empty() {
            return Err(Exit::new(outcome, errors.join("\n")).into());
        }
        Ok(())
    }
}

/// CLI command hint for flushing pending operations later.
pub(crate) const NEXT_FLUSH: &str = "the next `catmail sync` or `catmail ops flush`";

pub(crate) fn refused_changes(count: u32) -> String {
    format!("the server refused {count} change(s), which were undone; `catmail ops` shows why")
}

pub(crate) fn refused_drafts(count: u32) -> String {
    format!(
        "the server refused to store {count} draft(s) in its Drafts folder; \
         `catmail draft show` says why"
    )
}

/// Pushes local draft changes (and any other pending ops) for `account` to the server,
/// emitting warnings on failure since the draft is already saved locally.
pub(crate) async fn save_to_server(client: &MailClient, account: AccountId) {
    let error = match client.replay_pending(account).await {
        Ok(report) => {
            if report.drafts_failed > 0 {
                errln!("warning: {}", refused_drafts(report.drafts_failed));
            }
            report.error.map(|e| e.to_string())
        }
        Err(e) => Some(e.to_string()),
    };
    if let Some(e) = error {
        errln!(
            "warning: the draft is saved here, but not in the server's Drafts folder yet \
             ({}); {NEXT_FLUSH} puts it there",
            printable(&e)
        );
    }
}

#[cfg(test)]
mod tests {
    use catmail_core::ListQuery;
    use catmail_testkit::{FakeImap, FakeMailbox, ServerState};
    use serde_json::json;

    use super::*;
    use crate::test_support::{add_synced, printed, printed_json, synced};

    /// Starts a fake IMAP server synced with INBOX (`"one"`, `"two"`) and `Archive`,
    /// returning the client, account ID, and INBOX message IDs.
    async fn synced_inbox() -> (FakeImap, tempfile::TempDir, MailClient, AccountId, Vec<i64>) {
        let mut state = ServerState::new("alice", "pw");
        state.inbox().append_simple("one");
        state.inbox().append_simple("two");
        state.mailboxes.push(FakeMailbox::new("Archive"));
        let fake = FakeImap::start(state).await;
        let dir = tempfile::tempdir().unwrap();
        let (client, account) = synced(&fake, dir.path()).await;
        let ids = inbox_ids(&client, account).await;
        (fake, dir, client, account, ids)
    }

    async fn inbox_ids(client: &MailClient, account: AccountId) -> Vec<i64> {
        let inbox = client.find_folder(account, "INBOX").await.unwrap().unwrap();
        client
            .list_messages(inbox.id, ListQuery::new(10))
            .await
            .unwrap()
            .iter()
            .map(|m| m.id.0)
            .collect()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn changes_reach_the_server_or_stay_queued() {
        let (fake, _dir, client, account, ids) = synced_inbox().await;
        let inbox = client.find_folder(account, "INBOX").await.unwrap().unwrap();

        let read = |ids: Vec<i64>| Mark {
            ids,
            read: true,
            unread: false,
            flag: false,
            unflag: false,
        };
        mark(&client, read(ids.clone()), false).await.unwrap();
        assert!(
            fake.state()
                .inbox()
                .messages
                .iter()
                .all(|m| m.flags == ["\\Seen"])
        );

        // An unknown target folder fails before making any changes.
        let to = |to: &str| Move {
            ids: ids.clone(),
            to: to.into(),
            from: None,
        };
        let err = move_messages(&client, to("Nowhere"), false)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Nowhere"), "{err}");
        assert_eq!(crate::exit::outcome(&err), Outcome::Failed);
        assert_eq!(
            client
                .list_messages(inbox.id, ListQuery::new(10))
                .await
                .unwrap()
                .len(),
            2
        );

        // When the server is unreachable, the change stays queued and returns Queued.
        fake.state().drop_open_connections();
        drop(fake);
        let err = move_messages(&client, to("Archive"), false)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("catmail ops flush"), "{err}");
        assert_eq!(crate::exit::outcome(&err), Outcome::Queued);
        assert!(
            client
                .list_messages(inbox.id, ListQuery::new(10))
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(client.list_pending(Some(account)).await.unwrap().len(), 2);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn messages_are_grouped_by_account_in_the_order_given() {
        let (_alice_server, _dir, client, alice, alice_ids) = synced_inbox().await;
        let mut state = ServerState::new("bob", "pw");
        state.inbox().append_simple("three");
        let bob_server = FakeImap::start(state).await;
        let bob = add_synced(&client, bob_server.port(), bob_server.port(), "bob").await;
        let bob_id = inbox_ids(&client, bob).await[0];

        let (a, b) = (alice_ids[0], alice_ids[1]);
        let grouped = by_account(&client, &[b, bob_id, a]).await.unwrap();
        assert_eq!(
            grouped,
            BTreeMap::from([
                (alice, vec![MessageId(b), MessageId(a)]),
                (bob, vec![MessageId(bob_id)]),
            ])
        );

        // Reports the first missing message ID regardless of position.
        let err = by_account(&client, &[a, i64::MAX, bob_id])
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), format!("message {} not found", i64::MAX));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_refusal_before_a_lost_connection_is_a_failure() {
        let (fake, _dir, client, _, ids) = synced_inbox().await;
        let to_archive = Move {
            ids: ids[..1].to_vec(),
            to: "Archive".into(),
            from: None,
        };
        move_messages(&client, to_archive, false).await.unwrap();

        // INBOX refuses its change, then the connection drops before Archive's: the
        // permanent refusal must yield `Outcome::Failed`, not `Outcome::Queued`.
        {
            let mut state = fake.state();
            state.faults.refuse_next_changes = 1;
            state.faults.drop_before_change = true;
            state.drop_open_connections();
        }
        let flag = Mark {
            ids,
            read: false,
            unread: false,
            flag: true,
            unflag: false,
        };
        let err = mark(&client, flag, false).await.unwrap_err();
        assert_eq!(crate::exit::outcome(&err), Outcome::Failed, "{err:#}");
        assert!(err.to_string().contains("refused 1 change"), "{err:#}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn waiting_changes_are_listed_and_flushed() {
        let (fake, _dir, client, account, ids) = synced_inbox().await;
        let list = async |json| ops(&client, OpsCommand::List, json).await;
        assert_eq!(
            printed(list(false)).await,
            "No changes waiting for the server.\n"
        );
        assert_eq!(printed_json(list(true)).await["ops"], json!([]));

        // The connection goes as the change arrives: it stays queued.
        fake.state().faults.drop_before_change = true;
        let flag = Mark {
            ids: ids.clone(),
            read: false,
            unread: false,
            flag: true,
            unflag: false,
        };
        let err = mark(&client, flag, false).await.unwrap_err();
        assert_eq!(crate::exit::outcome(&err), Outcome::Queued, "{err:#}");

        let text = printed(list(false)).await;
        let rows: Vec<Vec<&str>> = text
            .lines()
            .map(|line| line.split_whitespace().collect())
            .collect();
        assert_eq!(
            rows[0],
            [
                "ID", "STATUS", "CHANGE", "FOLDER", "SUBJECT", "LAST", "ERROR"
            ]
        );
        assert_eq!(rows.len(), 3, "{text}");
        // In the order they were queued: the messages as listed, newest first.
        for (row, subject) in rows[1..].iter().zip(["two", "one"]) {
            assert_eq!(row[1..5], ["pending", "+flagged", "INBOX", subject]);
        }
        let listed = printed_json(list(true)).await;
        let queued = listed["ops"].as_array().unwrap();
        assert_eq!(queued.len(), 2, "{listed}");
        for op in queued {
            assert_eq!(op["account"], account.0);
            assert_eq!(op["status"], "pending");
            assert_eq!(
                op["change"],
                json!({"kind": "flags", "add": ["flagged"], "remove": []})
            );
            assert!(ids.contains(&op["message"].as_i64().unwrap()), "{op}");
        }
        assert!(
            fake.state()
                .inbox()
                .messages
                .iter()
                .all(|m| m.flags.is_empty())
        );

        let flushed = printed_json(ops(&client, OpsCommand::Flush, true)).await;
        let replayed = &flushed["accounts"][0];
        assert_eq!(
            (
                &replayed["account"],
                &replayed["applied"],
                &replayed["pending"]
            ),
            (&json!(account.0), &json!(2), &json!(0)),
            "{flushed}"
        );
        assert!(
            fake.state()
                .inbox()
                .messages
                .iter()
                .all(|m| m.flags == ["\\Flagged"])
        );
        assert_eq!(printed_json(list(true)).await["ops"], json!([]));
        // With nothing left to do a flush says nothing.
        assert_eq!(printed(ops(&client, OpsCommand::Flush, false)).await, "");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_refused_change_is_listed_until_dismissed() {
        let (fake, _dir, client, _, ids) = synced_inbox().await;
        fake.state().faults.refuse_changes = Some("[CANNOT] Permission denied".into());
        let flag = Mark {
            ids: ids[..1].to_vec(),
            read: false,
            unread: false,
            flag: true,
            unflag: false,
        };
        let err = mark(&client, flag, false).await.unwrap_err();
        assert_eq!(crate::exit::outcome(&err), Outcome::Failed, "{err:#}");

        let list = async |json| ops(&client, OpsCommand::List, json).await;
        let listed = printed_json(list(true)).await;
        let refused = &listed["ops"][0];
        assert_eq!(refused["status"], "failed", "{listed}");
        assert_eq!(refused["message"], ids[0]);
        let id = refused["id"].as_i64().unwrap();
        let text = printed(list(false)).await;
        let row = text.lines().nth(1).unwrap();
        assert!(row.starts_with(&format!("{id} ")), "{text}");
        assert!(row.contains("failed") && row.contains("+flagged"), "{text}");
        assert!(row.contains("Permission denied"), "{text}");
        // A flush doesn't try it again.
        fake.state().faults.refuse_changes = None;
        assert_eq!(printed(ops(&client, OpsCommand::Flush, false)).await, "");
        assert_eq!(printed_json(list(true)).await, listed);
        assert!(
            fake.state()
                .inbox()
                .messages
                .iter()
                .all(|m| m.flags.is_empty())
        );

        let dismiss = |json| ops(&client, OpsCommand::Dismiss { ids: vec![id] }, json);
        assert_eq!(
            printed(dismiss(false)).await,
            format!("Dismissed change {id}.\n")
        );
        assert_eq!(printed_json(list(true)).await["ops"], json!([]));
        // It is gone: there is nothing to dismiss twice.
        assert!(dismiss(true).await.is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn labels_are_put_on_and_taken_off_by_name() {
        let mut state = ServerState::gmail("alice", "pw");
        let uid = state.all_mail().append_simple("hello");
        state.all_mail().set_labels(uid, &["\\Inbox"]);
        state.mailboxes.push(FakeMailbox::new("Work"));
        let fake = FakeImap::start(state).await;
        let dir = tempfile::tempdir().unwrap();
        let (client, account) = synced(&fake, dir.path()).await;
        let ids = inbox_ids(&client, account).await;
        let labels = |add: &[&str], remove: &[&str]| Label {
            ids: ids.clone(),
            add: add.iter().map(|name| name.to_string()).collect(),
            remove: remove.iter().map(|name| name.to_string()).collect(),
        };
        let on_server = || fake.state().all_mail().messages[0].labels.clone();

        // A name that is no folder of the account stops it before anything is changed.
        let err = label(&client, labels(&["Work", "Nowhere"], &["INBOX"]), false)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("no folder `Nowhere`"), "{err}");
        assert_eq!(on_server(), ["\\Inbox"]);
        assert!(client.list_pending(None).await.unwrap().is_empty());

        let changed = printed_json(label(&client, labels(&["Work"], &["INBOX"]), true)).await;
        assert_eq!(changed["accounts"][0]["applied"], 2, "{changed}");
        assert_eq!(on_server(), ["Work"]);
        assert!(inbox_ids(&client, account).await.is_empty());
        let work = client.find_folder(account, "Work").await.unwrap().unwrap();
        let in_work = client.list_messages(work.id, ListQuery::new(10)).await;
        assert_eq!(in_work.unwrap()[0].id.0, ids[0]);
        // Done without a word when it isn't JSON that is asked for.
        assert_eq!(
            printed(label(&client, labels(&[], &["Work"]), false)).await,
            ""
        );
        assert_eq!(on_server(), Vec::<String>::new());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn folders_that_are_not_labels_are_not_put_on() {
        let (fake, _dir, client, account, ids) = synced_inbox().await;
        let to_archive = Label {
            ids: ids.clone(),
            add: vec!["Archive".into()],
            remove: Vec::new(),
        };
        let err = label(&client, to_archive, false).await.unwrap_err();
        assert!(err.to_string().contains("not a label"), "{err}");
        assert_eq!(inbox_ids(&client, account).await, ids);
        assert!(client.list_pending(None).await.unwrap().is_empty());
        let state = fake.state();
        let archive = state.mailboxes.iter().find(|m| m.name == "Archive");
        assert!(archive.unwrap().messages.is_empty());
    }
}
