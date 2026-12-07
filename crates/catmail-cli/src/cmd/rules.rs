//! `catmail rules`, `block`, `unblock`, and `blocked`: manage rules that sort arriving
//! mail, agent-proposed rule drafts, and blocked senders routed to Junk across all
//! accounts (see `docs/architecture/rules.md`).

use std::collections::HashMap;

use anyhow::{Result, bail};
use catmail_core::{
    AccountId, Folder, FolderId, MailClient, Rule, RuleActions, RuleApplied, RuleCriteria, RuleId,
    RuleSpec, RuleState, parse_size, size_text,
};
use clap::{Args, Subcommand};

use crate::cmd::{account_folders, confirmed, find_folder, one_account, ops};
use crate::json::{self, JsonApplied, JsonBlocked, JsonRule, JsonRuleApplied, JsonSummary};
use crate::output::{errln, outln, print_message_table, print_table, printable};

#[derive(Subcommand)]
pub(crate) enum RulesCommand {
    /// List active rules (in execution order) and rule drafts awaiting review
    List {
        /// Account ID or email address [default: all accounts]
        #[arg(short, long)]
        account: Option<String>,
    },
    /// Add a rule (appended to the end) for arriving mail in INBOX
    Add {
        #[command(flatten)]
        rule: RuleArgs,
        /// Also apply it immediately to matching mail in INBOX (syncs INBOX first)
        #[arg(long)]
        apply_to_inbox: bool,
        /// Account ID or email address [default: the only account]
        #[arg(short, long)]
        account: Option<String>,
    },
    /// Replace a rule's criteria and actions using the same options as `add`, keeping its
    /// position
    Edit {
        id: i64,
        #[command(flatten)]
        rule: RuleArgs,
    },
    /// Delete a rule or rule draft
    Rm { id: i64 },
    /// Move a rule to a different position in its account's execution order
    Mv {
        id: i64,
        /// 1-based position (values past the end move the rule last)
        #[arg(long, value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..))]
        to: usize,
    },
    /// Re-enable a disabled rule on arriving mail
    Enable { id: i64 },
    /// Disable a rule without deleting it
    Disable { id: i64 },
    /// Apply a rule immediately to matching mail in INBOX (syncs INBOX first)
    Run { id: i64 },
    /// Preview the messages in INBOX that match these conditions
    Preview {
        #[command(flatten)]
        criteria: CriteriaArgs,
        /// Search only locally stored bodies without querying the server (messages without
        /// downloaded bodies will never match `--not`)
        #[arg(long)]
        local: bool,
        /// Maximum number of messages to list
        #[arg(long, default_value_t = 20)]
        limit: u32,
        /// Account ID or email address [default: the only account]
        #[arg(short, long)]
        account: Option<String>,
    },
    /// List agent-proposed rule drafts awaiting review
    Drafts {
        /// Account ID or email address [default: all accounts]
        #[arg(short, long)]
        account: Option<String>,
    },
    /// Review a rule draft, showing its definition and INBOX matches, and promote it
    Apply {
        id: i64,
        /// Also apply it immediately to matching mail in INBOX (syncs INBOX first)
        #[arg(long)]
        apply_to_inbox: bool,
        /// Skip the confirmation prompt
        #[arg(short, long)]
        yes: bool,
    },
    /// Discard a rule draft
    Discard { id: i64 },
}

#[derive(Args)]
pub(crate) struct RuleArgs {
    /// Rule name [default: derived from criteria and actions]
    #[arg(long)]
    name: Option<String>,
    #[command(flatten)]
    criteria: CriteriaArgs,
    /// Archive matching messages
    #[arg(long)]
    archive: bool,
    /// Mark matching messages read
    #[arg(long)]
    read: bool,
    /// Flag (star) matching messages
    #[arg(long)]
    flag: bool,
    /// Move matching messages to this folder (on Gmail, add this label)
    #[arg(long)]
    folder: Option<String>,
    /// Move matching messages to Junk
    #[arg(long)]
    junk: bool,
    /// Move matching messages to Trash
    #[arg(long)]
    trash: bool,
}

#[derive(Args)]
pub(crate) struct CriteriaArgs {
    /// Match senders (addresses, display names, or domains), comma-separated
    #[arg(long)]
    from: Option<String>,
    /// Match To or Cc recipients, comma-separated
    #[arg(long)]
    to: Option<String>,
    /// Match words in the Subject header
    #[arg(long)]
    subject: Option<String>,
    /// Match words anywhere in the message, including bodies (queries server for
    /// undownloaded bodies)
    #[arg(long = "has")]
    has_words: Option<String>,
    /// Exclude messages containing any of these words
    #[arg(long = "not")]
    not_words: Option<String>,
    /// Require at least one attachment
    #[arg(long)]
    has_attachment: bool,
    /// Minimum size (in MB unless suffixed, e.g. 5, 500K, 2G)
    #[arg(long, value_parser = size)]
    larger: Option<u64>,
    /// Maximum size (in MB unless suffixed, e.g. 5, 500K, 2G)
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
                    // Rule was created even though applying it to INBOX failed.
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
            let at = client.move_rule(rule.id, to - 1).await?;
            print_rule(client, &rule, &format!("Moved to {}:", at + 1), json).await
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

/// Implements `catmail block ADDRESS`: routes mail from this address or domain to Junk
/// across all accounts.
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

/// Parses a size argument, defaulting to megabytes unless a unit suffix is given
/// ([`parse_size`]).
fn size(arg: &str) -> Result<u64, String> {
    parse_size(arg).ok_or_else(|| format!("not a size: {arg} (e.g. 5, 500K, 2G)"))
}

/// Fetches a rule (active or draft) by ID.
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

/// Applies rule `id` to matching mail in INBOX and pushes queued changes to the server.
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

/// Prints the rule and (if applied) its INBOX match results, then pushes changes to the
/// server (`--json` combines both into one document).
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

/// Replays changes queued by applying a rule on `account` (merging in `replayed_first`
/// from the pre-rule INBOX sync). Always replays `account` so any ops left pending by
/// that sync (e.g. an unreachable folder) are included.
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

/// Formats the count of INBOX messages matched by a rule (independent of the number of
/// resulting pending ops, e.g. mark-read + archive counts as one matched message).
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

/// Displays a draft rule and its current INBOX matches, then activates it at the shown
/// revision on confirmation so concurrent agent edits are not silently applied.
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
        // Draft is active even if applying it to INBOX failed afterwards.
        Err(e) => {
            print_rule(client, &rule, "Applied", json).await?;
            return Err(e.into());
        }
    };
    print_applied(client, &rule, "Applied", applied, json).await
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

/// Formats a rule's match criteria as a single summary line.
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
        parts.push(format!("larger than {}", size_text(n)));
    }
    if let Some(n) = c.smaller_than {
        parts.push(format!("smaller than {}", size_text(n)));
    }
    parts.join(", ")
}

/// Formats a rule's actions as a single summary line.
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

        // Draft copies the shop rule, moving matching messages to Shopping.
        let spec = client.rules(None).await.unwrap()[1].spec.clone();
        let draft = client
            .draft_rule(account, spec, "agent".into(), None)
            .await
            .unwrap();
        // Activate and apply to INBOX; verify server state updated.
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

    /// Changes pushed during the pre-rule INBOX sync still count in the replay report
    /// regardless of folder, even if the rule itself matched nothing.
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

        // New message arriving during INBOX sync triggers the shop rule's move op.
        {
            let mut st = fake.state();
            st.faults.refuse_next_changes = 1;
            let deal = "From: deals@shop.example\r\nSubject: Deal\r\n\r\nBuy\r\n";
            st.inbox().append(deal.as_bytes(), &[]);
        }
        let err = run(news()).await.unwrap_err();
        assert!(err.to_string().contains("refused 1 change"), "{err}");

        // Pending op queued in Archive (outside INBOX) is also replayed.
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

        // A previously refused draft is re-uploaded on retry and succeeds.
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
        assert_eq!(size("500"), Ok(500 << 20));
        assert_eq!(size("5M"), Ok(5 << 20));
        assert_eq!(size("100kb"), Ok(100 << 10));
        assert!(size("lots").is_err());
    }
}
