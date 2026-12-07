//! Rules and blocked-sender management on [`MailClient`] (see
//! `docs/architecture/rules.md`). Incoming mail runs rules during sync (`sync::rules`).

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
    /// Returns rule `id` (active or draft).
    pub async fn rule(&self, id: RuleId) -> Result<Rule> {
        let engine = self.engine()?;
        self.shared.rt.run(get(engine, id)).await
    }

    /// Lists rules for `account` (or all accounts when `None`): active rules in execution
    /// order, followed by agent-proposed drafts awaiting user review.
    pub async fn rules(&self, account: Option<AccountId>) -> Result<Vec<Rule>> {
        let engine = self.engine()?;
        self.shared.rt.run(list(engine, account)).await
    }

    /// Creates an active rule at the end of `account`'s rule list for new mail arriving in
    /// `INBOX`. Fails if `spec` is invalid for the account ([`RuleSpec::check`]).
    pub async fn create_rule(&self, account: AccountId, spec: RuleSpec) -> Result<Rule> {
        let engine = self.engine()?;
        self.shared.rt.run(create(engine, account, spec)).await
    }

    /// Updates an active rule's specification while preserving its position, enabled state,
    /// and hit count.
    pub async fn update_rule(&self, id: RuleId, spec: RuleSpec) -> Result<Rule> {
        let engine = self.engine()?;
        self.shared.rt.run(update(engine, id, spec)).await
    }

    /// Enables or disables an active rule without removing it.
    pub async fn set_rule_enabled(&self, id: RuleId, enabled: bool) -> Result<Rule> {
        let engine = self.engine()?;
        self.shared.rt.run(set_enabled(engine, id, enabled)).await
    }

    /// Deletes an active or draft rule, along with any drafts proposing to replace it.
    pub async fn delete_rule(&self, id: RuleId) -> Result<()> {
        let engine = self.engine()?;
        self.shared.rt.run(delete(engine, id)).await
    }

    /// Moves active rule `id` to 0-based `position` (clamped to the end) and returns its
    /// new index. Draft rules have no execution position until activated.
    pub async fn move_rule(&self, id: RuleId, position: usize) -> Result<usize> {
        let engine = self.engine()?;
        self.shared.rt.run(move_to(engine, id, position)).await
    }

    /// Previews messages in `account`'s `INBOX` that match `criteria`, returning up to
    /// `limit` newest messages and the total match count.
    ///
    /// Rejects criteria that would match every message. When `ask_servers` is true, asks
    /// the server about words in undownloaded bodies; if the server does not answer,
    /// positive body-word terms match only locally stored bodies, and messages without
    /// downloaded bodies never match negative word terms. Dropping the returned future
    /// stops server queries after the current command and yields the search connection, as
    /// in [`search_server`](Self::search_server).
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

    /// Applies an active rule to matching messages already in `account`'s `INBOX`.
    ///
    /// Syncs `INBOX` (replaying queued local changes first) so the rule acts on current
    /// server state, then queues resulting changes for server replay as with
    /// [`set_flags`](Self::set_flags). Fails if the prerequisite sync fails or if the rule
    /// references a missing folder
    /// ([`RuleProblem::ActionGone`](catmail_types::RuleProblem::ActionGone), reported as
    /// [`Error::InvalidInput`](crate::Error::InvalidInput)).
    pub async fn apply_rule(&self, id: RuleId) -> Result<RuleApplied> {
        let engine = self.engine()?;
        self.shared.rt.run(apply(engine, id)).await
    }

    /// Creates a draft rule proposed by MCP token `proposed_by` (either new or replacing
    /// active rule `replaces`).
    ///
    /// Draft rules never execute until activated via [`activate_rule`](Self::activate_rule).
    /// Fails once `proposed_by` reaches [`MAX_RULE_DRAFTS`](catmail_types::MAX_RULE_DRAFTS)
    /// pending drafts on the account.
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

    /// Rewrites a rule draft created by `proposed_by`, bumping its revision. Returns
    /// [`Error::RuleNotFound`](crate::Error::RuleNotFound) if the draft does not exist or
    /// belongs to another proposer.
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

    /// Deletes a rule draft created by `proposed_by`. To delete any rule regardless of
    /// owner, use [`delete_rule`](Self::delete_rule).
    pub async fn discard_rule_draft(&self, id: RuleId, proposed_by: String) -> Result<()> {
        let engine = self.engine()?;
        self.shared
            .rt
            .run(discard_draft(engine, id, proposed_by))
            .await
    }

    /// Activates a draft rule at `revision`, optionally applying `edited` changes from the
    /// user first. Fails with [`Error::Conflict`](crate::Error::Conflict) if the draft
    /// changed since `revision`.
    ///
    /// When `apply_to_inbox` is true, syncs `INBOX` before activating so a failed sync
    /// leaves the draft untouched. Once activated, applying the rule runs as a second step
    /// whose result (success or failure) is returned as the tuple's second element.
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

    /// Lists all blocked sender addresses and domains across every account.
    pub async fn blocked_senders(&self) -> Result<Vec<BlockedSender>> {
        let engine = self.engine()?;
        self.shared.rt.run(blocked(engine)).await
    }

    /// Blocks an email address or `@domain` across accounts, returning `false` if already
    /// blocked. Fails with [`Error::InvalidInput`](crate::Error::InvalidInput) if the
    /// address or domain belongs to the user's own accounts or identities.
    pub async fn block_address(&self, address: String) -> Result<bool> {
        let engine = self.engine()?;
        self.shared.rt.run(block_address(engine, address)).await
    }

    /// Unblocks an email address or `@domain`, returning `false` if it was not blocked.
    pub async fn unblock_address(&self, address: String) -> Result<bool> {
        let engine = self.engine()?;
        self.shared.rt.run(unblock(engine, address)).await
    }

    /// Blocks the senders of `message` and moves it to its account's Junk folder unless it
    /// is already there or no Junk folder exists.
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

/// Activates a draft rule at `revision` (applying optional `edited` changes) and optionally
/// applies it to `INBOX`. A failed `apply_to_inbox` step does not roll back activation.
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

/// Returns up to `limit` newest messages in `account`'s `INBOX` matching `criteria` and
/// the total match count; see [`MailClient::preview_rule`].
async fn preview(
    engine: Arc<Engine>,
    account: AccountId,
    criteria: RuleCriteria,
    limit: u32,
    ask_servers: bool,
    abandoned: search::Abandoned,
) -> Result<RulePreview> {
    // Reject overly broad criteria that would match every message.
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
    // Restore the newest-first match order returned by `in_inbox`.
    messages.sort_by_key(|m| order.iter().position(|&id| id == m.id));
    Ok(RulePreview { messages, total })
}

/// Applies active rule `id` to matching messages in `INBOX`; see [`MailClient::apply_rule`].
async fn apply(engine: Arc<Engine>, id: RuleId) -> Result<RuleApplied> {
    let rule = get(engine.clone(), id).await?;
    let account = rule.account_id;
    // Validate folder references before syncing (`Rules::apply` re-checks inside write).
    let folders = engine.read(move |db| db.folders().list(account)).await?;
    (rule.doable(&folders)).map_err(|p| Error::InvalidInput(p.to_string()))?;
    let replayed_first = sync_inbox(&engine, account).await?;
    apply_synced(engine, id, replayed_first).await
}

/// Syncs `account`'s `INBOX` after replaying queued operations so rules act on current
/// server state rather than stale local state (for example, a message archived on another
/// device would still retain its Gmail All Mail UID or match local UID sets otherwise).
async fn sync_inbox(engine: &Arc<Engine>, account: AccountId) -> Result<ReplayCounts> {
    let inbox = engine
        .read(move |db| db.folders().by_role(account, FolderRole::Inbox))
        .await?;
    let Some((inbox, _)) = inbox else {
        return Ok(ReplayCounts::default());
    };
    // Unlike full-account sync, a server refusal on `INBOX` (or Gmail All Mail) must fail
    // this call rather than leaving stale `INBOX` state.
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

/// Applies rule `id` after `INBOX` sync (`replayed_first`), querying the server for
/// words in undownloaded bodies.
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

/// Returns `account`'s `INBOX` ID and matching message IDs newest first, or `None` if the
/// account has no `INBOX`. When `ask_servers` is true, stops server queries once
/// `abandoned` is set.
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
    // Undownloaded messages match `not_words` only when every server search covered them.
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
        // Search each excluded term sequentially; stop immediately if abandoned.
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

/// Blocks `address`, returning `false` if it was already blocked.
async fn block_address(engine: Arc<Engine>, address: String) -> Result<bool> {
    let added = engine
        .write(move |db| db.rules().block(&address, now()))
        .await?;
    if added {
        engine.emit(Event::BlockedChanged);
    }
    Ok(added)
}

/// Unblocks `address`, returning `false` if it was not blocked.
async fn unblock(engine: Arc<Engine>, address: String) -> Result<bool> {
    let removed = engine.write(move |db| db.rules().unblock(&address)).await?;
    if removed {
        engine.emit(Event::BlockedChanged);
    }
    Ok(removed)
}

/// Blocks valid non-own sender addresses of `message` and moves it to Junk if present and
/// not already there; fails if no blockable sender exists.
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

/// Fails with [`Error::AccountNotFound`] if `account` does not exist.
async fn known(engine: &Arc<Engine>, account: AccountId) -> Result<()> {
    match engine.read(move |db| db.accounts().get(account)).await? {
        Some(_) => Ok(()),
        None => Err(Error::AccountNotFound(account.to_string())),
    }
}

/// Emits [`Event::RulesChanged`] for `account`.
fn rules_changed(engine: &Engine, account: AccountId) {
    engine.emit(Event::RulesChanged { account });
}

/// Emits [`Event::RulesChanged`] for `rule.account_id` and returns `rule`.
fn changed(engine: &Engine, rule: Rule) -> Rule {
    rules_changed(engine, rule.account_id);
    rule
}
