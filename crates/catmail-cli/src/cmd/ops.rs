//! `catmail mark`, `mv`, `archive`, `rm`, `label` and `ops`: changes to messages, made locally and then on
//! the server at once, like `catmail send`. What can't be made on the server waits in
//! the queue for the next `catmail sync` or `catmail ops flush`.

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
    /// Message ids, as shown by `catmail ls`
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
    /// Message ids, as shown by `catmail ls`
    #[arg(required = true)]
    ids: Vec<i64>,
    /// Folder name (e.g. Archive), in the messages' account
    #[arg(long)]
    to: String,
    /// The folder they are moved out of: on Gmail, a label they lose [default: where
    /// they are]
    #[arg(long)]
    from: Option<String>,
}

#[derive(Args)]
#[command(group(ArgGroup::new("labels").required(true).multiple(true)))]
pub(crate) struct Label {
    /// Message ids, as shown by `catmail ls`
    #[arg(required = true)]
    ids: Vec<i64>,
    /// Gmail label to add, by folder name (e.g. Work)
    #[arg(long, group = "labels")]
    add: Vec<String>,
    /// Gmail label to take off, by folder name (e.g. INBOX)
    #[arg(long, group = "labels")]
    remove: Vec<String>,
}

#[derive(Args)]
pub(crate) struct Archive {
    /// Message ids, as shown by `catmail ls`
    #[arg(required = true)]
    ids: Vec<i64>,
}

#[derive(Args)]
pub(crate) struct Remove {
    /// Message ids, as shown by `catmail ls`
    #[arg(required = true)]
    ids: Vec<i64>,
    /// Delete for good instead of moving to Trash (messages in Trash always are)
    #[arg(long)]
    permanent: bool,
}

#[derive(Subcommand)]
pub(crate) enum OpsCommand {
    /// List changes not made on the server yet, and those it refused
    List,
    /// Make the queued changes on the server now
    Flush,
    /// Forget refused or conflicting changes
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
    // Resolve every name first, so an unknown one in one account changes nothing.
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

/// The messages grouped by account, which each name their target folder in, in the
/// order given; fails if one doesn't exist.
async fn by_account(
    client: &MailClient,
    ids: &[i64],
) -> Result<BTreeMap<AccountId, Vec<MessageId>>> {
    // One read for them all; the summaries come in no particular order and leave out
    // what doesn't exist, so the ids given decide both.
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

/// Makes the accounts' queued changes on the server, all at once. Fails unless every
/// change was made, saying why; with [`Outcome::Queued`] if nothing was refused.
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

/// What making the accounts' queued changes on the server came to, for a command that
/// prints it with something else ([`replay`] prints it alone).
pub(crate) struct Replays {
    results: Vec<(AccountId, ReplayReport)>,
    outcome: Outcome,
    errors: Vec<String>,
}

impl Replays {
    /// Makes the accounts' queued changes on the server, all at once.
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
                    // The server wasn't reached, or not to the end: the changes left wait
                    // for the next try. What it refused before is counted below.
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

    /// Adds what an earlier replay of `account` did, one a sync the command needed made
    /// (a rule's, of INBOX), to what replaying it here did: in the command's wake all the
    /// same ([`ReplayReport::add`]). Replay the account here too, for what that one left.
    pub(crate) fn add(&mut self, account: AccountId, earlier: ReplayCounts) {
        match self.results.iter_mut().find(|(a, _)| *a == account) {
            Some((_, report)) => report.add(earlier),
            // Its replay here failed outright (an error already): what the earlier did.
            None => {
                let mut report = ReplayReport::default();
                report.add(earlier);
                self.results.push((account, report));
                self.results.sort_by_key(|(account, _)| *account);
            }
        }
    }

    /// Each account's, as `--json` prints it under `accounts`.
    pub(crate) fn json(&self) -> Vec<JsonReplay> {
        self.results
            .iter()
            .map(|(account, r)| JsonReplay::new(account.0, r))
            .collect()
    }

    /// Fails unless every change was made, saying why.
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

/// What makes on the server whatever couldn't be made there yet.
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

/// Saves the account's changed drafts to its Drafts folder, deleting what they replace
/// there (and making its other queued changes), warning if that can't be done: the
/// drafts are saved locally all the same.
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

    use super::*;
    use crate::test_support::{add_synced, synced};

    /// A client synced with INBOX ("one", "two") and Archive, and the INBOX messages' ids.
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

        // An unknown folder changes nothing.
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

        // Without the server, the change is kept for later, and the command says so.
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

        // The one missing is the one named, wherever it is among the others.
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

        // INBOX refuses its change, then the connection is lost before Archive's: the
        // refusal is final, so running the command again won't do.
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
}
