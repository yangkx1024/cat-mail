//! The facade's rules and blocked senders, and their work on the engine (see
//! `docs/architecture/rules.md`). Sync runs the rules on arriving mail (`sync::rules`).

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use catmail_store::{Candidates, WordsFound};
use catmail_types::{
    AccountId, BlockedSender, ChangeReport, Event, FolderId, FolderRole, MessageId, ReplayCounts,
    Rule, RuleApplied, RuleCriteria, RuleId, RulePreview, RuleSpec, SearchTerm, special_folder,
};

use super::MailClient;
use crate::engine::Engine;
use crate::search;
use crate::sync::{self, ops};
use crate::task::now;
use crate::{Error, Result};

impl MailClient {
    /// Rule `id`, active or draft.
    pub async fn rule(&self, id: RuleId) -> Result<Rule> {
        let engine = self.engine()?;
        self.shared.rt.run(get(engine, id)).await
    }

    /// The account's rules (every account's with `None`): the active ones in the order
    /// they run, then the drafts AI agents proposed, waiting for the user.
    pub async fn rules(&self, account: Option<AccountId>) -> Result<Vec<Rule>> {
        let engine = self.engine()?;
        self.shared.rt.run(list(engine, account)).await
    }

    /// A new rule of the account's, run after its others on mail arriving in its INBOX
    /// from now on. Refused if the account can't have it ([`RuleSpec::check`]).
    pub async fn create_rule(&self, account: AccountId, spec: RuleSpec) -> Result<Rule> {
        let engine = self.engine()?;
        self.shared.rt.run(create(engine, account, spec)).await
    }

    /// Rewrites an active rule, keeping its place, whether it is enabled and its hits.
    pub async fn update_rule(&self, id: RuleId, spec: RuleSpec) -> Result<Rule> {
        let engine = self.engine()?;
        self.shared.rt.run(update(engine, id, spec)).await
    }

    /// Turns an active rule off (kept, not run) or on again.
    pub async fn set_rule_enabled(&self, id: RuleId, enabled: bool) -> Result<Rule> {
        let engine = self.engine()?;
        self.shared.rt.run(set_enabled(engine, id, enabled)).await
    }

    /// Deletes a rule, active or draft, with the drafts that would replace it.
    pub async fn delete_rule(&self, id: RuleId) -> Result<()> {
        let engine = self.engine()?;
        self.shared.rt.run(delete(engine, id)).await
    }

    /// Puts the active rule `id` at `position` among its account's, from 0; last if that
    /// is past the end. The place it is at. A draft has none until applied.
    pub async fn move_rule(&self, id: RuleId, position: usize) -> Result<usize> {
        let engine = self.engine()?;
        self.shared.rt.run(move_to(engine, id, position)).await
    }

    /// The messages in the account's INBOX that `criteria` takes: the newest `limit`,
    /// and how many. Conditions that take everything are refused. With `ask_servers` the
    /// server is asked about words in bodies not downloaded, every message it finds
    /// counting. Without an answer, words to have count only where stored, and a message
    /// whose body isn't downloaded is never taken for lacking words not to have. Dropping
    /// the future stops asking the servers after the command at hand, leaving the
    /// connection to the next search, as with [`search_server`](Self::search_server).
    pub async fn preview_rule(
        &self,
        account: AccountId,
        criteria: RuleCriteria,
        limit: u32,
        ask_servers: bool,
    ) -> Result<RulePreview> {
        let engine = self.engine()?;
        let abandoned = search::Abandoned::default();
        let _abandon = abandoned.on_drop();
        self.shared
            .rt
            .run(preview(
                engine,
                account,
                criteria,
                limit,
                ask_servers,
                abandoned,
            ))
            .await
    }

    /// Does what an active rule does to the mail already in its account's INBOX that it
    /// takes: INBOX as the server has it, synced first (queued changes made there first
    /// too), not as this device last saw it. The server follows as with
    /// [`set_flags`](Self::set_flags). Fails if the sync does, and with
    /// [`Error::InvalidInput`](crate::Error::InvalidInput) if the rule can't do all it says in
    /// the account now ([`RuleProblem::ActionGone`](catmail_types::RuleProblem::ActionGone)).
    pub async fn apply_rule(&self, id: RuleId) -> Result<RuleApplied> {
        let engine = self.engine()?;
        self.shared.rt.run(apply(engine, id)).await
    }

    /// A draft of a rule, proposed by the MCP token `proposed_by`: a new rule, or a
    /// change to the active rule `replaces`. It never runs until the user activates it
    /// ([`activate_rule`](Self::activate_rule)). Refused once `proposed_by` keeps
    /// [`MAX_RULE_DRAFTS`](catmail_types::MAX_RULE_DRAFTS) in the account.
    pub async fn draft_rule(
        &self,
        account: AccountId,
        spec: RuleSpec,
        proposed_by: String,
        replaces: Option<RuleId>,
    ) -> Result<Rule> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(draft(engine, account, spec, proposed_by, replaces))
            .await
    }

    /// Rewrites a draft `proposed_by` drafted, as a new revision. Any other rule is not
    /// found.
    pub async fn update_rule_draft(
        &self,
        id: RuleId,
        proposed_by: String,
        spec: RuleSpec,
    ) -> Result<Rule> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(update_draft(engine, id, proposed_by, spec))
            .await
    }

    /// Deletes a draft `proposed_by` drafted. Any other rule is not found; the user
    /// deletes any with [`delete_rule`](Self::delete_rule).
    pub async fn discard_rule_draft(&self, id: RuleId, proposed_by: String) -> Result<()> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(discard_draft(engine, id, proposed_by))
            .await
    }

    /// Makes a draft active, as the user saw it: only if it is still at `revision`, else
    /// [`Error::Conflict`](crate::Error::Conflict). `edited` is the rule as the user changed
    /// it first, if they did. With `apply_to_inbox` it is applied to the mail in INBOX it
    /// takes too ([`apply_rule`](Self::apply_rule)), INBOX synced before the draft is
    /// activated: a sync that fails leaves it a draft.
    ///
    /// An error is only for a draft left as it was (or gone): once it is active, applying
    /// it is a step after, and how that went is the second value, failed or not.
    pub async fn activate_rule(
        &self,
        id: RuleId,
        revision: u32,
        edited: Option<RuleSpec>,
        apply_to_inbox: bool,
    ) -> Result<(Rule, Option<Result<RuleApplied>>)> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(activate(engine, id, revision, edited, apply_to_inbox))
            .await
    }

    /// The senders whose mail goes to Junk, in every account.
    pub async fn blocked_senders(&self) -> Result<Vec<BlockedSender>> {
        let engine = self.engine()?;
        self.shared.rt.run(blocked(engine)).await
    }

    /// Blocks an address, or `@domain` for all of a domain's. False if it was already.
    /// Not one of the user's own (an account's, or an identity's), or their domain:
    /// [`Error::InvalidInput`](crate::Error::InvalidInput).
    pub async fn block_address(&self, address: String) -> Result<bool> {
        let engine = self.engine()?;
        self.shared.rt.run(block_address(engine, address)).await
    }

    /// Unblocks an address or `@domain`. False if it wasn't blocked.
    pub async fn unblock_address(&self, address: String) -> Result<bool> {
        let engine = self.engine()?;
        self.shared.rt.run(unblock(engine, address)).await
    }

    /// Blocks the senders of the message and moves it to its account's Junk folder,
    /// unless it is there already or there is none.
    pub async fn block_sender(&self, message: MessageId) -> Result<ChangeReport> {
        let engine = self.engine()?;
        self.shared.rt.run(block_sender(engine, message)).await
    }
}

async fn get(engine: Arc<Engine>, id: RuleId) -> Result<Rule> {
    engine
        .read(move |db| db.rules().get(id))
        .await?
        .ok_or(Error::RuleNotFound(id))
}

async fn list(engine: Arc<Engine>, account: Option<AccountId>) -> Result<Vec<Rule>> {
    engine.read(move |db| db.rules().list(account)).await
}

async fn create(engine: Arc<Engine>, account: AccountId, spec: RuleSpec) -> Result<Rule> {
    known(&engine, account).await?;
    let rule = engine
        .write(move |db| db.rules().create(account, &spec))
        .await?;
    Ok(changed(&engine, rule))
}

async fn update(engine: Arc<Engine>, id: RuleId, spec: RuleSpec) -> Result<Rule> {
    let rule = engine.write(move |db| db.rules().update(id, &spec)).await?;
    Ok(changed(&engine, rule))
}

async fn set_enabled(engine: Arc<Engine>, id: RuleId, enabled: bool) -> Result<Rule> {
    let rule = engine
        .write(move |db| db.rules().set_enabled(id, enabled))
        .await?;
    Ok(changed(&engine, rule))
}

async fn delete(engine: Arc<Engine>, id: RuleId) -> Result<()> {
    let account = engine.write(move |db| db.rules().delete(id)).await?;
    rules_changed(&engine, account);
    Ok(())
}

async fn move_to(engine: Arc<Engine>, id: RuleId, position: usize) -> Result<usize> {
    let (account, at) = engine
        .write(move |db| db.rules().move_to(id, position))
        .await?;
    rules_changed(&engine, account);
    Ok(at)
}

async fn draft(
    engine: Arc<Engine>,
    account: AccountId,
    spec: RuleSpec,
    proposed_by: String,
    replaces: Option<RuleId>,
) -> Result<Rule> {
    known(&engine, account).await?;
    let rule = engine
        .write(move |db| db.rules().draft(account, &spec, &proposed_by, replaces))
        .await?;
    Ok(changed(&engine, rule))
}

async fn update_draft(
    engine: Arc<Engine>,
    id: RuleId,
    proposed_by: String,
    spec: RuleSpec,
) -> Result<Rule> {
    let rule = engine
        .write(move |db| db.rules().update_draft(id, &proposed_by, &spec))
        .await?;
    Ok(changed(&engine, rule))
}

async fn discard_draft(engine: Arc<Engine>, id: RuleId, proposed_by: String) -> Result<()> {
    let account = engine
        .write(move |db| db.rules().discard_draft(id, &proposed_by))
        .await?;
    rules_changed(&engine, account);
    Ok(())
}

/// Activates a draft the user saw at `revision`, as they `edited` it if they did, then
/// applies it to the mail in INBOX if asked: failing that doesn't undo the first.
async fn activate(
    engine: Arc<Engine>,
    id: RuleId,
    revision: u32,
    edited: Option<RuleSpec>,
    apply_to_inbox: bool,
) -> Result<(Rule, Option<Result<RuleApplied>>)> {
    let replayed_first = match apply_to_inbox {
        true => {
            let account = get(engine.clone(), id).await?.account_id;
            sync_inbox(&engine, account).await?
        }
        false => ReplayCounts::default(),
    };
    let rule = engine
        .write(move |db| db.rules().activate(id, revision, edited.as_ref()))
        .await?;
    let rule = changed(&engine, rule);
    let applied = match apply_to_inbox {
        true => Some(apply_synced(engine, rule.id, replayed_first).await),
        false => None,
    };
    Ok((rule, applied))
}

/// The messages in the account's INBOX that `criteria` takes, newest first: the first
/// `limit`, and how many there are, as [`MailClient::preview_rule`] says; the servers
/// asked until `abandoned`.
async fn preview(
    engine: Arc<Engine>,
    account: AccountId,
    criteria: RuleCriteria,
    limit: u32,
    ask_servers: bool,
    abandoned: search::Abandoned,
) -> Result<RulePreview> {
    // As a rule would be refused for them: matching takes nothing then, which isn't
    // the answer.
    criteria
        .check()
        .map_err(|problem| Error::InvalidInput(problem.to_string()))?;
    known(&engine, account).await?;
    let ids = in_inbox(&engine, account, criteria, ask_servers, &abandoned)
        .await?
        .map_or_else(Vec::new, |(_, ids)| ids);
    let total = ids.len() as u32;
    let page: Vec<MessageId> = ids.into_iter().take(limit as usize).collect();
    let order = page.clone();
    let mut messages = engine
        .read(move |db| db.messages().summaries(&page))
        .await?;
    // Newest first, as matched.
    messages.sort_by_key(|m| order.iter().position(|&id| id == m.id));
    Ok(RulePreview { messages, total })
}

/// Does what the active rule does to the mail in its account's INBOX that it takes, as
/// [`MailClient::apply_rule`] says.
async fn apply(engine: Arc<Engine>, id: RuleId) -> Result<RuleApplied> {
    let rule = get(engine.clone(), id).await?;
    let account = rule.account_id;
    // Before asking the server anything (Rules::apply checks it again, as it acts).
    let folders = engine.read(move |db| db.folders().list(account)).await?;
    (rule.doable(&folders)).map_err(|p| Error::InvalidInput(p.to_string()))?;
    let replayed_first = sync_inbox(&engine, account).await?;
    apply_synced(engine, id, replayed_first).await
}

/// Syncs the account's INBOX, after making queued changes on the server (and then what
/// rules did to the mail arriving), failing if it couldn't be, with what making those
/// changes did, all the account's: so that a rule applied next acts on what is in INBOX
/// there. In this device's view, a message may
/// have left since (archived on a phone): on Gmail, All Mail keeps its UID, and the rule
/// would move it from there; elsewhere, the search for words not to have would count it
/// searched, its UID still stored, and not found, as if it lacked them.
async fn sync_inbox(engine: &Arc<Engine>, account: AccountId) -> Result<ReplayCounts> {
    let inbox = engine
        .read(move |db| db.folders().by_role(account, FolderRole::Inbox))
        .await?;
    let Some((inbox, _)) = inbox else {
        return Ok(ReplayCounts::default());
    };
    // The server refusing something about it (All Mail on Gmail) leaves the view as old
    // as it was, without failing the sync of other folders: it fails this.
    let synced = sync::sync_one_replayed(engine.clone(), inbox, Duration::ZERO).await?;
    let Some((report, replayed)) = synced else {
        return Ok(ReplayCounts::default());
    };
    match report.error {
        Some(error) => Err(Error::FolderNotSynced {
            folder: report.name,
            error,
        }),
        None => Ok(replayed),
    }
}

/// [`apply`], INBOX synced (making queued changes on the server then did
/// `replayed_first`): asking the server about words in bodies not downloaded.
async fn apply_synced(
    engine: Arc<Engine>,
    id: RuleId,
    replayed_first: ReplayCounts,
) -> Result<RuleApplied> {
    let rule = get(engine.clone(), id).await?;
    let account = rule.account_id;
    let criteria = rule.spec.criteria.clone();
    let never = search::Abandoned::default();
    let Some((inbox, ids)) = in_inbox(&engine, account, criteria, true, &never).await? else {
        return Ok(RuleApplied {
            replayed_first,
            ..RuleApplied::default()
        });
    };
    let matched = rule.spec;
    let (change, messages) = ops::change_with(&engine, move |db| {
        db.rules().apply(id, &matched, inbox, &ids, now())
    })
    .await?;
    let messages = u32::try_from(messages).unwrap_or(u32::MAX);
    Ok(RuleApplied {
        messages,
        change,
        replayed_first,
    })
}

/// The account's INBOX and its messages that `criteria` takes, newest first; `None`
/// without an INBOX. With `ask_servers`, they are asked until `abandoned`: what was asked
/// after it goes as if the server hadn't answered.
async fn in_inbox(
    engine: &Arc<Engine>,
    account: AccountId,
    criteria: RuleCriteria,
    ask_servers: bool,
    abandoned: &search::Abandoned,
) -> Result<Option<(FolderId, Vec<MessageId>)>> {
    let inbox = engine
        .read(move |db| db.folders().by_role(account, FolderRole::Inbox))
        .await?
        .map(|(id, _)| id);
    let Some(inbox) = inbox else {
        return Ok(None);
    };
    // Mail whose body isn't downloaded is taken for lacking the words not to have only
    // if every search for them covered it: it may have one otherwise.
    let mut found = WordsFound::default();
    if ask_servers {
        let has = SearchTerm::parse(&criteria.has_words);
        if !has.is_empty()
            && let Some(searched) =
                search::for_rule(engine, account, inbox, &has, false, abandoned).await?
        {
            found.has = searched.found;
        }
        let mut covered: Option<HashSet<MessageId>> = None;
        // A search for each word, one after another: abandoned, the next isn't asked.
        for term in SearchTerm::parse(&criteria.not_words) {
            let term = std::slice::from_ref(&term);
            let searched = search::for_rule(engine, account, inbox, term, true, abandoned);
            let Some(searched) = searched.await? else {
                covered = Some(HashSet::new());
                break;
            };
            found.not.extend(searched.found);
            let this: HashSet<MessageId> = searched.covered.into_iter().collect();
            covered = Some(match covered {
                Some(before) => before.intersection(&this).copied().collect(),
                None => this,
            });
        }
        found.asked = covered.into_iter().flatten().collect();
    }
    let ids = engine
        .read(move |db| {
            db.messages()
                .matching(Candidates::Inbox(inbox), &criteria, &found)
        })
        .await?;
    Ok(Some((inbox, ids)))
}

async fn blocked(engine: Arc<Engine>) -> Result<Vec<BlockedSender>> {
    engine.read(move |db| db.rules().blocked()).await
}

/// Blocks `address`. False if it was blocked already.
async fn block_address(engine: Arc<Engine>, address: String) -> Result<bool> {
    let added = engine
        .write(move |db| db.rules().block(&address, now()))
        .await?;
    if added {
        engine.emit(Event::BlockedChanged);
    }
    Ok(added)
}

/// Unblocks `address`. False if it wasn't blocked.
async fn unblock(engine: Arc<Engine>, address: String) -> Result<bool> {
    let removed = engine.write(move |db| db.rules().unblock(&address)).await?;
    if removed {
        engine.emit(Event::BlockedChanged);
    }
    Ok(removed)
}

/// Blocks the senders of the message, and moves it to its account's Junk folder unless
/// it is there already or there is none. A From address that can't be blocked (no
/// domain, as `root@localhost`), or that is the user's own, is left out; with none that
/// can, nothing is done.
async fn block_sender(engine: Arc<Engine>, message: MessageId) -> Result<ChangeReport> {
    let (report, added) = ops::change_with(&engine, move |db| {
        let m = db
            .messages()
            .headers(message)?
            .ok_or(catmail_store::Error::MessageNotFound(message))?;
        let mut senders = Vec::new();
        for from in &m.summary.from {
            let email = from.email.as_str();
            if BlockedSender::normalize(email).is_some() && !db.rules().is_own(email)? {
                senders.push(email);
            }
        }
        if senders.is_empty() {
            return Err(catmail_store::Error::Invalid(
                "the message has no sender that can be blocked (it is from you, or from no \
                 address with a domain)"
                    .into(),
            ));
        }
        let at = now();
        let mut added = false;
        for sender in senders {
            added |= db.rules().block(sender, at)?;
        }
        let folders = db.folders().list(m.summary.account_id)?;
        let moved = match special_folder(&folders, FolderRole::Junk) {
            Some(junk) if junk.id != m.summary.folder_id => {
                db.ops().move_messages(&[message], None, junk.id, at)?
            }
            _ => catmail_store::Touched::new(),
        };
        Ok((moved, added))
    })
    .await?;
    if added {
        engine.emit(Event::BlockedChanged);
    }
    Ok(report)
}

/// Fails unless the account exists.
async fn known(engine: &Arc<Engine>, account: AccountId) -> Result<()> {
    match engine.read(move |db| db.accounts().get(account)).await? {
        Some(_) => Ok(()),
        None => Err(Error::AccountNotFound(account.to_string())),
    }
}

/// Tells that the account's rules changed.
fn rules_changed(engine: &Engine, account: AccountId) {
    engine.emit(Event::RulesChanged { account });
}

/// Tells about the change to `rule`, and passes it on.
fn changed(engine: &Engine, rule: Rule) -> Rule {
    rules_changed(engine, rule.account_id);
    rule
}
