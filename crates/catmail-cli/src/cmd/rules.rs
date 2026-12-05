//! `catmail rules`, `block`, `unblock` and `blocked`: the rules sorting each account's
//! arriving mail, the drafts of them AI agents proposed, and the senders whose mail goes
//! to Junk in every account (see `docs/architecture/rules.md`).

use std::collections::HashMap;

use anyhow::{Result, bail};
use catmail_core::{
    AccountId, Folder, FolderId, MailClient, Rule, RuleActions, RuleApplied, RuleCriteria, RuleId,
    RuleSpec, RuleState,
};
use clap::{Args, Subcommand};

use crate::cmd::{account_folders, find_folder, one_account, ops};
use crate::json::{self, JsonApplied, JsonBlocked, JsonRule, JsonRuleApplied, JsonSummary};
use crate::output::{errln, outln, print_message_table, print_table, printable, prompt};

#[derive(Subcommand)]
pub(crate) enum RulesCommand {
    /// List the rules, in the order they run, and the drafts waiting for review
    List {
        /// Account id or email address [default: every account]
        #[arg(short, long)]
        account: Option<String>,
    },
    /// Add a rule, run after the others on mail arriving in INBOX from now on
    Add {
        #[command(flatten)]
        rule: RuleArgs,
        /// Also do it to the mail in INBOX now that it takes (INBOX synced first)
        #[arg(long)]
        apply_to_inbox: bool,
        /// Account id or email address [default: the only account]
        #[arg(short, long)]
        account: Option<String>,
    },
    /// Rewrite a rule as the options say, as `add` takes them; it keeps its place
    Edit {
        id: i64,
        #[command(flatten)]
        rule: RuleArgs,
    },
    /// Delete a rule, or a draft
    Rm { id: i64 },
    /// Put a rule at another place in its account's order
    Mv {
        id: i64,
        /// Its place, from 1
        #[arg(long)]
        to: usize,
    },
    /// Run a rule again on arriving mail
    Enable { id: i64 },
    /// Keep a rule without running it
    Disable { id: i64 },
    /// Do what a rule does to the mail in INBOX now that it takes (INBOX synced first)
    Run { id: i64 },
    /// The messages in INBOX that these conditions take
    Preview {
        #[command(flatten)]
        criteria: CriteriaArgs,
        /// Only what is stored: don't ask the server about bodies not downloaded (a message
        /// whose body isn't then never counts as lacking --not's words)
        #[arg(long)]
        local: bool,
        /// How many to list
        #[arg(long, default_value_t = 20)]
        limit: u32,
        /// Account id or email address [default: the only account]
        #[arg(short, long)]
        account: Option<String>,
    },
    /// The rules AI agents drafted, waiting for review
    Drafts {
        /// Account id or email address [default: every account]
        #[arg(short, long)]
        account: Option<String>,
    },
    /// Review a draft and make it a rule: shows it and what it takes, then asks
    Apply {
        id: i64,
        /// Also do it to the mail in INBOX now that it takes (INBOX synced first)
        #[arg(long)]
        apply_to_inbox: bool,
        /// Don't ask
        #[arg(short, long)]
        yes: bool,
    },
    /// Delete a draft
    Discard { id: i64 },
}

#[derive(Args)]
pub(crate) struct RuleArgs {
    /// What the rule is called [default: what it does]
    #[arg(long)]
    name: Option<String>,
    #[command(flatten)]
    criteria: CriteriaArgs,
    /// Archive it
    #[arg(long)]
    archive: bool,
    /// Mark it read
    #[arg(long)]
    read: bool,
    /// Flag (star) it
    #[arg(long)]
    flag: bool,
    /// Move it to this folder (on Gmail, add this label)
    #[arg(long)]
    folder: Option<String>,
    /// Move it to Junk
    #[arg(long)]
    junk: bool,
    /// Move it to Trash
    #[arg(long)]
    trash: bool,
}

#[derive(Args)]
pub(crate) struct CriteriaArgs {
    /// From one of these addresses, names or domains, comma-separated
    #[arg(long)]
    from: Option<String>,
    /// To or Cc one of these, comma-separated
    #[arg(long)]
    to: Option<String>,
    /// Subject has these words
    #[arg(long)]
    subject: Option<String>,
    /// Has these words anywhere, the body too (the server is asked about bodies not
    /// downloaded)
    #[arg(long = "has")]
    has_words: Option<String>,
    /// Has none of these words
    #[arg(long = "not")]
    not_words: Option<String>,
    /// Has an attachment
    #[arg(long)]
    has_attachment: bool,
    /// Larger than this, e.g. 5M
    #[arg(long, value_parser = size)]
    larger: Option<u64>,
    /// Smaller than this, e.g. 100K
    #[arg(long, value_parser = size)]
    smaller: Option<u64>,
}

pub(crate) async fn rules(client: &MailClient, cmd: RulesCommand, json: bool) -> Result<()> {
    match cmd {
        RulesCommand::List { account } => list(client, account, None, json).await,
        RulesCommand::Drafts { account } => {
            list(client, account, Some(RuleState::Draft), json).await
        }
        RulesCommand::Add {
            rule,
            apply_to_inbox,
            account,
        } => {
            let account = one_account(client, account.as_deref()).await?.id;
            let spec = rule.spec(client, account).await?;
            let rule = client.create_rule(account, spec).await?;
            let applied = match apply_to_inbox {
                true => match client.apply_rule(rule.id).await {
                    Ok(applied) => Some(applied),
                    // Added all the same.
                    Err(e) => {
                        print_rule(client, &rule, "Added", json).await?;
                        return Err(e.into());
                    }
                },
                false => None,
            };
            print_applied(client, &rule, "Added", applied, json).await
        }
        RulesCommand::Edit { id, rule } => {
            let old = get(client, id).await?;
            let spec = rule.spec(client, old.account_id).await?;
            let rule = client.update_rule(old.id, spec).await?;
            print_rule(client, &rule, "Changed", json).await
        }
        RulesCommand::Rm { id } => {
            let rule = get(client, id).await?;
            client.delete_rule(rule.id).await?;
            print_rule(client, &rule, "Deleted", json).await
        }
        RulesCommand::Mv { id, to } => {
            let rule = get(client, id).await?;
            let mut order: Vec<RuleId> = client
                .rules(Some(rule.account_id))
                .await?
                .into_iter()
                .filter(|r| r.state == RuleState::Active)
                .map(|r| r.id)
                .collect();
            if rule.state != RuleState::Active {
                bail!("rule {id} is a draft; it has no place until applied");
            }
            if to == 0 || to > order.len() {
                bail!("--to must be from 1 to {}", order.len());
            }
            order.retain(|&r| r != rule.id);
            order.insert(to - 1, rule.id);
            client.reorder_rules(rule.account_id, order).await?;
            print_rule(client, &rule, &format!("Moved to {to}:"), json).await
        }
        RulesCommand::Enable { id } => set_enabled(client, id, true, json).await,
        RulesCommand::Disable { id } => set_enabled(client, id, false, json).await,
        RulesCommand::Run { id } => run(client, RuleId(id), json).await,
        RulesCommand::Preview {
            criteria,
            local,
            limit,
            account,
        } => {
            let account = one_account(client, account.as_deref()).await?.id;
            preview(client, account, criteria.criteria(), limit, !local, json).await
        }
        RulesCommand::Apply {
            id,
            apply_to_inbox,
            yes,
        } => apply(client, id, apply_to_inbox, yes, json).await,
        RulesCommand::Discard { id } => {
            let rule = get(client, id).await?;
            if rule.state != RuleState::Draft {
                bail!("rule {id} isn't a draft; delete it with `catmail rules rm`");
            }
            client.delete_rule(rule.id).await?;
            print_rule(client, &rule, "Discarded", json).await
        }
    }
}

/// `catmail block ADDRESS`: its mail goes to Junk in every account from now on.
pub(crate) async fn block(client: &MailClient, address: String, json: bool) -> Result<()> {
    let added = client.block_address(address.clone()).await?;
    if json {
        return print_blocked(client).await;
    }
    match added {
        true => outln!("Blocked {}.", printable(&address))?,
        false => outln!("{} was blocked already.", printable(&address))?,
    }
    Ok(())
}

/// `catmail unblock ADDRESS`.
pub(crate) async fn unblock(client: &MailClient, address: String, json: bool) -> Result<()> {
    let removed = client.unblock_address(address.clone()).await?;
    if json {
        return print_blocked(client).await;
    }
    match removed {
        true => outln!("Unblocked {}.", printable(&address))?,
        false => outln!("{} wasn't blocked.", printable(&address))?,
    }
    Ok(())
}

/// `catmail blocked`.
pub(crate) async fn blocked(client: &MailClient, json: bool) -> Result<()> {
    if json {
        return print_blocked(client).await;
    }
    let blocked = client.blocked_senders().await?;
    if blocked.is_empty() {
        outln!("No one is blocked.")?;
        return Ok(());
    }
    for b in blocked {
        outln!("{}", printable(&b.address))?;
    }
    Ok(())
}

async fn print_blocked(client: &MailClient) -> Result<()> {
    let blocked = client.blocked_senders().await?;
    json::print_list::<JsonBlocked, _>("blocked", &blocked)
}

impl RuleArgs {
    async fn spec(self, client: &MailClient, account: AccountId) -> Result<RuleSpec> {
        let folder = match &self.folder {
            Some(name) => Some(find_folder(client, account, name).await?.id),
            None => None,
        };
        let actions = RuleActions {
            archive: self.archive,
            mark_read: self.read,
            flag: self.flag,
            folder,
            junk: self.junk,
            trash: self.trash,
        };
        let criteria = self.criteria.criteria();
        let name = match self.name {
            Some(name) => name,
            None => {
                let folders = account_folders(client, [account]).await?;
                format!("{}: {}", conditions(&criteria), doing(&actions, &folders))
            }
        };
        Ok(RuleSpec {
            name,
            criteria,
            actions,
        })
    }
}

impl CriteriaArgs {
    fn criteria(self) -> RuleCriteria {
        RuleCriteria {
            from: self.from.unwrap_or_default(),
            to: self.to.unwrap_or_default(),
            subject: self.subject.unwrap_or_default(),
            has_words: self.has_words.unwrap_or_default(),
            not_words: self.not_words.unwrap_or_default(),
            has_attachment: self.has_attachment,
            larger_than: self.larger,
            smaller_than: self.smaller,
        }
    }
}

/// A size in bytes, or with a K, M or G after it (powers of 1024).
fn size(arg: &str) -> Result<u64, String> {
    let arg = arg.trim();
    let upper = arg.to_ascii_uppercase();
    let digits = upper.trim_end_matches('B');
    let (number, unit) = match digits.char_indices().last() {
        Some((i, 'K')) => (&digits[..i], 1 << 10),
        Some((i, 'M')) => (&digits[..i], 1 << 20),
        Some((i, 'G')) => (&digits[..i], 1 << 30),
        _ => (digits, 1),
    };
    let n: u64 = number
        .trim()
        .parse()
        .map_err(|_| format!("not a size: {arg} (e.g. 500K, 5M)"))?;
    n.checked_mul(unit)
        .ok_or_else(|| format!("too large: {arg}"))
}

/// Rule `id`, active or draft.
async fn get(client: &MailClient, id: i64) -> Result<Rule> {
    Ok(client.rule(RuleId(id)).await?)
}

async fn list(
    client: &MailClient,
    account: Option<String>,
    only: Option<RuleState>,
    json: bool,
) -> Result<()> {
    let account = match account {
        Some(a) => Some(one_account(client, Some(&a)).await?.id),
        None => None,
    };
    let rules: Vec<Rule> = client
        .rules(account)
        .await?
        .into_iter()
        .filter(|r| only.is_none_or(|s| r.state == s))
        .collect();
    if json {
        return json::print_list::<JsonRule, _>("rules", &rules);
    }
    if rules.is_empty() {
        outln!(
            "{}",
            match only {
                Some(_) => "No drafts waiting for review.",
                None => "No rules; add one with `catmail rules add`.",
            }
        )?;
        return Ok(());
    }
    let folders = account_folders(client, rules.iter().map(|r| r.account_id)).await?;
    let rows = rules
        .iter()
        .map(|r| {
            let state = match r.state {
                RuleState::Draft => format!("draft r{}", r.revision),
                RuleState::Active if !r.enabled => "off".into(),
                RuleState::Active if r.folder_lost => "folder gone".into(),
                RuleState::Active => "on".into(),
            };
            vec![
                r.id.to_string(),
                r.account_id.to_string(),
                state,
                printable(&r.spec.name).into_owned(),
                printable(&conditions(&r.spec.criteria)).into_owned(),
                printable(&doing(&r.spec.actions, &folders)).into_owned(),
                r.hits.to_string(),
            ]
        })
        .collect();
    print_table(
        &["ID", "ACCOUNT", "STATE", "NAME", "WHEN", "DO", "HITS"],
        rows,
    )
}

async fn set_enabled(client: &MailClient, id: i64, enabled: bool, json: bool) -> Result<()> {
    let rule = client.set_rule_enabled(RuleId(id), enabled).await?;
    let done = if enabled { "Enabled" } else { "Disabled" };
    print_rule(client, &rule, done, json).await
}

/// Does what the rule does to the mail in INBOX it takes, and makes it on the server.
async fn run(client: &MailClient, id: RuleId, json: bool) -> Result<()> {
    let account = client.rule(id).await?.account_id;
    let applied = client.apply_rule(id).await?;
    let (done, replays) = replayed(client, account, &applied).await;
    match json {
        true => json::print(&done)?,
        false => outln!("{}", matched(done.messages))?,
    }
    replays.finish()
}

/// Prints the rule, and what applying it to INBOX did if it was, then makes that on the
/// server: with `--json`, one document.
async fn print_applied(
    client: &MailClient,
    rule: &Rule,
    done: &str,
    applied: Option<RuleApplied>,
    json: bool,
) -> Result<()> {
    let Some(applied) = applied else {
        return print_rule(client, rule, done, json).await;
    };
    let (applied, replays) = replayed(client, rule.account_id, &applied).await;
    if json {
        json::print(&JsonRuleApplied {
            rule: JsonRule::from(rule),
            applied,
        })?;
    } else {
        print_rule(client, rule, done, false).await?;
        outln!("{}", matched(applied.messages))?;
    }
    replays.finish()
}

/// Makes the changes applying a rule of `account` queued on the server, with what the sync
/// before it made there: the account is replayed even if the rule queued nothing, for
/// what that sync left queued (a folder it couldn't open). With what applying it did, as
/// `--json` prints it.
async fn replayed(
    client: &MailClient,
    account: AccountId,
    applied: &RuleApplied,
) -> (JsonApplied, ops::Replays) {
    let mut accounts = applied.change.accounts.clone();
    if !accounts.contains(&account) {
        accounts.push(account);
    }
    let mut replays = ops::Replays::of(client, accounts).await;
    replays.add(account, applied.replayed_first);
    let done = JsonApplied {
        messages: applied.messages,
        accounts: replays.json(),
    };
    (done, replays)
}

/// How many messages in INBOX a rule matched, changed or not (read already, say): not its
/// ops (read and archived is two).
fn matched(messages: u32) -> String {
    format!("Matched {messages} message(s) in INBOX.")
}

async fn preview(
    client: &MailClient,
    account: AccountId,
    criteria: RuleCriteria,
    limit: u32,
    ask_servers: bool,
    json: bool,
) -> Result<()> {
    let preview = client
        .preview_rule(account, criteria, limit, ask_servers)
        .await?;
    if json {
        #[derive(serde::Serialize)]
        struct Preview {
            total: u32,
            messages: Vec<JsonSummary>,
        }
        return json::print(&Preview {
            total: preview.total,
            messages: preview.messages.iter().map(JsonSummary::from).collect(),
        });
    }
    let folders = account_folders(client, [account]).await?;
    print_message_table(&preview.messages, &folders, None)?;
    outln!("{} message(s) in INBOX.", preview.total)?;
    Ok(())
}

/// Shows the draft and what it takes in INBOX, and makes it a rule once the user says
/// so: as it was shown, not as an agent changed it meanwhile.
async fn apply(
    client: &MailClient,
    id: i64,
    apply_to_inbox: bool,
    yes: bool,
    json: bool,
) -> Result<()> {
    let draft = get(client, id).await?;
    if draft.state != RuleState::Draft {
        bail!("rule {id} isn't a draft");
    }
    let folders = account_folders(client, [draft.account_id]).await?;
    let replaced = match draft.replaces {
        Some(old) => Some(get(client, old.0).await?),
        None => None,
    };
    let taken = client
        .preview_rule(draft.account_id, draft.spec.criteria.clone(), 0, true)
        .await?
        .total;
    let by = draft.proposed_by.as_deref().unwrap_or("an agent");
    errln!(
        "Draft {id} by {}, revision {}:",
        printable(by),
        draft.revision
    );
    if let Some(old) = &replaced {
        errln!(
            "  replaces rule {}: {}: {}",
            old.id,
            printable(&conditions(&old.spec.criteria)),
            printable(&doing(&old.spec.actions, &folders))
        );
    }
    errln!("  name: {}", printable(&draft.spec.name));
    errln!("  when: {}", printable(&conditions(&draft.spec.criteria)));
    errln!(
        "  do:   {}",
        printable(&doing(&draft.spec.actions, &folders))
    );
    errln!("  takes {taken} message(s) in INBOX now");
    if !yes && !confirmed("Apply it? [y/N] ").await? {
        bail!("not applied");
    }
    let (rule, applied) = client
        .activate_rule(draft.id, draft.revision, None, apply_to_inbox)
        .await?;
    let applied = match applied.transpose() {
        Ok(applied) => applied,
        // Active all the same, as `add` says.
        Err(e) => {
            print_rule(client, &rule, "Applied", json).await?;
            return Err(e.into());
        }
    };
    print_applied(client, &rule, "Applied", applied, json).await
}

/// Whether the user answers yes on stdin.
async fn confirmed(question: &str) -> Result<bool> {
    prompt(question);
    let line = tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).map(|_| line)
    })
    .await??;
    Ok(matches!(line.trim(), "y" | "Y" | "yes"))
}

async fn print_rule(client: &MailClient, rule: &Rule, done: &str, json: bool) -> Result<()> {
    if json {
        return json::print_keyed("rule", &JsonRule::from(rule));
    }
    let folders = account_folders(client, [rule.account_id]).await?;
    outln!(
        "{done} rule {} ({}): {}",
        rule.id,
        printable(&rule.spec.name),
        printable(&doing(&rule.spec.actions, &folders))
    )?;
    Ok(())
}

/// What the rule takes, in a line.
fn conditions(c: &RuleCriteria) -> String {
    let mut parts = Vec::new();
    for (label, text) in [
        ("from", &c.from),
        ("to", &c.to),
        ("subject", &c.subject),
        ("has", &c.has_words),
        ("not", &c.not_words),
    ] {
        if !text.trim().is_empty() {
            parts.push(format!("{label} {}", text.trim()));
        }
    }
    if c.has_attachment {
        parts.push("has an attachment".into());
    }
    if let Some(n) = c.larger_than {
        parts.push(format!("larger than {}", bytes(n)));
    }
    if let Some(n) = c.smaller_than {
        parts.push(format!("smaller than {}", bytes(n)));
    }
    parts.join(", ")
}

/// What the rule does, in a line.
fn doing(a: &RuleActions, folders: &HashMap<FolderId, Folder>) -> String {
    let mut parts = Vec::new();
    if let Some(id) = a.folder {
        let name = folders.get(&id).map_or("?", |f| f.name.as_str());
        parts.push(format!("to {name}"));
    }
    for (on, what) in [
        (a.archive, "archive"),
        (a.junk, "junk"),
        (a.trash, "trash"),
        (a.mark_read, "mark read"),
        (a.flag, "flag"),
    ] {
        if on {
            parts.push(what.into());
        }
    }
    parts.join(", ")
}

fn bytes(n: u64) -> String {
    match n {
        n if n >= 1 << 20 && n % (1 << 20) == 0 => format!("{}M", n >> 20),
        n if n >= 1 << 10 && n % (1 << 10) == 0 => format!("{}K", n >> 10),
        n => format!("{n} bytes"),
    }
}

#[cfg(test)]
mod tests {
    use catmail_core::{DraftBody, DraftContent, Flags, ListQuery};
    use catmail_testkit::{FakeImap, FakeMailbox, ServerState};

    use super::*;
    use crate::test_support::synced;

    fn add(from: &str, folder: Option<&str>) -> RulesCommand {
        RulesCommand::Add {
            rule: RuleArgs {
                name: None,
                criteria: CriteriaArgs {
                    from: Some(from.into()),
                    to: None,
                    subject: None,
                    has_words: None,
                    not_words: None,
                    has_attachment: false,
                    larger: None,
                    smaller: None,
                },
                archive: false,
                read: true,
                flag: false,
                folder: folder.map(Into::into),
                junk: false,
                trash: false,
            },
            apply_to_inbox: false,
            account: None,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn rules_are_added_ordered_and_drafts_applied() {
        let mut state = ServerState::new("alice", "pw");
        state.mailboxes.push(FakeMailbox::new("Shopping"));
        let deal = "From: deals@shop.example\r\nSubject: Deal\r\n\r\nBuy\r\n";
        state.inbox().append(deal.as_bytes(), &[]);
        let fake = FakeImap::start(state).await;
        let dir = tempfile::tempdir().unwrap();
        let (client, account) = synced(&fake, dir.path()).await;
        let run = async |cmd| rules(&client, cmd, true).await;
        run(add("shop.example", Some("Shopping"))).await.unwrap();
        run(add("news.example", None)).await.unwrap();
        let err = run(add("x.example", Some("Nowhere"))).await.unwrap_err();
        assert!(err.to_string().contains("Nowhere"), "{err}");

        let ids = async || -> Vec<RuleId> {
            let all = client.rules(Some(account)).await.unwrap();
            all.into_iter().map(|r| r.id).collect()
        };
        let [first, second] = ids().await[..] else {
            panic!()
        };
        run(RulesCommand::Mv {
            id: second.0,
            to: 1,
        })
        .await
        .unwrap();
        assert_eq!(ids().await, [second, first]);
        let named = &client.rules(None).await.unwrap()[1].spec.name;
        assert_eq!(named, "from shop.example: to Shopping, mark read");

        // The shop rule's: it moves what it takes to Shopping.
        let spec = client.rules(None).await.unwrap()[1].spec.clone();
        let draft = client
            .draft_rule(account, spec, "agent".into(), None)
            .await
            .unwrap();
        // With what it did to INBOX, in one JSON document, and made on the server.
        run(RulesCommand::Apply {
            id: draft.id.0,
            apply_to_inbox: true,
            yes: true,
        })
        .await
        .unwrap();
        assert_eq!(ids().await, [second, first, draft.id]);
        let shopping = fake.state().mailbox_mut("Shopping").messages.len();
        assert_eq!(shopping, 1);
    }

    /// What the sync before applying a rule made on the server counts as replayed in the
    /// command's wake, whichever folder it was in, though the rule itself took nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn what_inbox_synced_first_made_on_the_server_counts_for_running_a_rule() {
        let mut state = ServerState::new("alice", "pw");
        state.mailboxes.push(FakeMailbox::new("Shopping"));
        state
            .mailboxes
            .push(FakeMailbox::new("Drafts").with_attribute("\\Drafts"));
        let mut archive = FakeMailbox::new("Archive").with_attribute("\\Archive");
        archive.append_simple("kept");
        state.mailboxes.push(archive);
        let fake = FakeImap::start(state).await;
        let dir = tempfile::tempdir().unwrap();
        let (client, account) = synced(&fake, dir.path()).await;
        let run = async |cmd| rules(&client, cmd, true).await;
        run(add("shop.example", Some("Shopping"))).await.unwrap();
        run(add("news.example", None)).await.unwrap();
        let news = client.rules(Some(account)).await.unwrap()[1].id.0;
        let news = || RulesCommand::Run { id: news };

        // The shop rule's move of mail arriving as INBOX is synced first.
        {
            let mut st = fake.state();
            st.faults.refuse_next_changes = 1;
            let deal = "From: deals@shop.example\r\nSubject: Deal\r\n\r\nBuy\r\n";
            st.inbox().append(deal.as_bytes(), &[]);
        }
        let err = run(news()).await.unwrap_err();
        assert!(err.to_string().contains("refused 1 change"), "{err}");

        // A change queued before, in another folder than INBOX.
        let archive = client
            .find_folder(account, "Archive")
            .await
            .unwrap()
            .unwrap();
        let kept = client
            .list_messages(archive.id, ListQuery::new(10))
            .await
            .unwrap()[0]
            .id;
        fake.state().faults.refuse_next_changes = 1;
        client
            .set_flags(vec![kept], Flags::SEEN, Flags::empty())
            .await
            .unwrap();
        let err = run(news()).await.unwrap_err();
        assert!(err.to_string().contains("refused 1 change"), "{err}");

        // A draft refused then is saved again after, which it is: nothing failed.
        let content = DraftContent {
            subject: "draft".into(),
            body: DraftBody::plain("text"),
            ..Default::default()
        };
        fake.state().faults.reject_appends = 1;
        client
            .create_draft(account, None, content, Vec::new())
            .await
            .unwrap();
        run(news()).await.unwrap();
        assert_eq!(fake.state().mailbox_mut("Drafts").messages.len(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn addresses_are_blocked_and_unblocked() {
        let fake = FakeImap::start(ServerState::new("alice", "pw")).await;
        let dir = tempfile::tempdir().unwrap();
        let (client, _) = synced(&fake, dir.path()).await;
        block(&client, "Spam@Example.com".into(), true)
            .await
            .unwrap();
        block(&client, "@bad.example".into(), true).await.unwrap();
        assert!(block(&client, "not an address".into(), true).await.is_err());
        let blocked = client.blocked_senders().await.unwrap();
        let addresses: Vec<_> = blocked.iter().map(|b| b.address.as_str()).collect();
        assert_eq!(addresses, ["@bad.example", "spam@example.com"]);
        unblock(&client, "spam@example.com".into(), true)
            .await
            .unwrap();
        assert_eq!(client.blocked_senders().await.unwrap().len(), 1);
    }

    #[test]
    fn sizes_are_read_with_units() {
        assert_eq!(size("500"), Ok(500));
        assert_eq!(size("5M"), Ok(5 << 20));
        assert_eq!(size("100kb"), Ok(100 << 10));
        assert!(size("lots").is_err());
    }
}
