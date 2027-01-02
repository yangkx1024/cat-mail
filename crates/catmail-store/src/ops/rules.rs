//! Mail filtering rules and blocked senders: storage, management, and execution on arriving mail.
//!
//! [`Rules::run`] executes inside the sync transaction that inserts newly arrived mail and
//! applies actions through [`PendingOps`], updating local rows immediately and queueing server
//! operations.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use catmail_types::{
    AccountId, Address, BlockedSender, DeleteMode, Flags, Folder, FolderId, FolderRole,
    MAX_RULE_DRAFTS, MessageId, Rule, RuleActions, RuleCriteria, RuleId, RuleOutcome, RuleSpec,
    RuleState, is_gmail, special_folder,
};
use rusqlite::{Connection, OptionalExtension, Row, named_params, params};

use super::PendingOps;
use crate::columns::{json, parse_text, to_json};
use crate::folders::Folders;
use crate::identities::Identities;
use crate::messages::{Candidates, Messages, WordsFound};
use crate::touched::Touched;
use crate::{Error, Result};

const COLUMNS: &str = "id, account_id, state, name, enabled, criteria_json, actions, folder_id,
    folder_lost, proposed_by, replaces, revision, hits, last_hit_at";

/// Active rules first in position order, followed by drafts oldest first.
const ORDER: &str = "ORDER BY account_id, state = 'draft', position, id";

/// Summary of actions applied by [`Rules::run`] on arriving mail.
#[derive(Debug, Default)]
pub struct RulesRun {
    pub touched: Touched,
    /// Messages from blocked senders (moved to `Junk`, or left in place if the account has no
    /// `Junk` folder); excluded from new-mail notifications.
    pub blocked: Vec<MessageId>,
    /// Number of arriving messages matched by a rule or from a blocked sender.
    pub sorted: usize,
}

pub struct Rules<'c> {
    conn: &'c Connection,
}

impl<'c> Rules<'c> {
    pub(crate) fn new(conn: &'c Connection) -> Self {
        Self { conn }
    }

    /// Lists rules for `account` (or all accounts when `None`), active rules in position order
    /// followed by drafts.
    pub fn list(&self, account: Option<AccountId>) -> Result<Vec<Rule>> {
        let sql =
            format!("SELECT {COLUMNS} FROM rules WHERE ?1 IS NULL OR account_id = ?1 {ORDER}");
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map([account.map(|a| a.0)], from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn get(&self, id: RuleId) -> Result<Option<Rule>> {
        let sql = format!("SELECT {COLUMNS} FROM rules WHERE id = ?1");
        Ok(self.conn.query_row(&sql, [id.0], from_row).optional()?)
    }

    /// Creates an active rule for `account` after all existing active rules.
    pub fn create(&self, account: AccountId, spec: &RuleSpec) -> Result<Rule> {
        self.check(account, spec)?;
        let id = self
            .conn
            .prepare_cached(
                "INSERT INTO rules (account_id, state, position, name, criteria_json, actions,
                                    folder_id)
                 VALUES (?1, 'active', ?2, ?3, ?4, ?5, ?6)",
            )?
            .insert(params![
                account.0,
                self.next_position(account)?,
                spec.name,
                to_json(&spec.criteria),
                spec.actions.bits(),
                spec.actions.folder.map(|f| f.0),
            ])?;
        self.expect(RuleId(id))
    }

    /// Updates an active rule's spec while preserving its position, enabled state, and hit count.
    pub fn update(&self, id: RuleId, spec: &RuleSpec) -> Result<Rule> {
        let rule = self.active(id)?;
        self.check(rule.account_id, spec)?;
        self.write_spec(id, spec)?;
        self.expect(id)
    }

    pub fn set_enabled(&self, id: RuleId, enabled: bool) -> Result<Rule> {
        self.active(id)?;
        self.conn
            .prepare_cached("UPDATE rules SET enabled = ?2 WHERE id = ?1")?
            .execute(params![id.0, enabled])?;
        self.expect(id)
    }

    /// Deletes an active or draft rule (plus any drafts replacing it) and returns its account ID.
    pub fn delete(&self, id: RuleId) -> Result<AccountId> {
        self.conn
            .prepare_cached("DELETE FROM rules WHERE id = ?1 RETURNING account_id")?
            .query_row([id.0], |r| Ok(AccountId(r.get(0)?)))
            .optional()?
            .ok_or(Error::RuleNotFound(id))
    }

    /// Moves active rule `id` to 0-based `position` (clamped to the end) and returns
    /// `(account_id, actual_position)`.
    pub fn move_to(&self, id: RuleId, position: usize) -> Result<(AccountId, usize)> {
        let rule = self.get(id)?.ok_or(Error::RuleNotFound(id))?;
        if rule.state != RuleState::Active {
            return Err(Error::Invalid(format!(
                "rule {} is a draft; it has no place until applied",
                id.0
            )));
        }
        let mut order: Vec<RuleId> = self
            .list(Some(rule.account_id))?
            .into_iter()
            .filter(|r| r.state == RuleState::Active && r.id != id)
            .map(|r| r.id)
            .collect();
        let at = position.min(order.len());
        order.insert(at, id);
        let mut stmt = self
            .conn
            .prepare_cached("UPDATE rules SET position = ?2 WHERE id = ?1")?;
        for (position, id) in order.iter().enumerate() {
            stmt.execute(params![id.0, position as i64])?;
        }
        Ok((rule.account_id, at))
    }

    /// Creates a rule draft proposed by MCP token `proposed_by` (either new or replacing
    /// `replaces`). Fails once `proposed_by` holds [`MAX_RULE_DRAFTS`] drafts in `account`.
    pub fn draft(
        &self,
        account: AccountId,
        spec: &RuleSpec,
        proposed_by: &str,
        replaces: Option<RuleId>,
    ) -> Result<Rule> {
        self.check(account, spec)?;
        if let Some(replaced) = replaces
            && self.active(replaced)?.account_id != account
        {
            return Err(Error::RuleNotFound(replaced));
        }
        let drafts: usize = self
            .conn
            .prepare_cached(
                "SELECT count(*) FROM rules
                 WHERE account_id = ?1 AND state = 'draft' AND proposed_by = ?2",
            )?
            .query_row(params![account.0, proposed_by], |r| r.get::<_, i64>(0))?
            as usize;
        if drafts >= MAX_RULE_DRAFTS {
            return Err(Error::TooManyRuleDrafts);
        }
        let id = self
            .conn
            .prepare_cached(
                "INSERT INTO rules (account_id, state, name, criteria_json, actions, folder_id,
                                    proposed_by, replaces)
                 VALUES (?1, 'draft', ?2, ?3, ?4, ?5, ?6, ?7)",
            )?
            .insert(params![
                account.0,
                spec.name,
                to_json(&spec.criteria),
                spec.actions.bits(),
                spec.actions.folder.map(|f| f.0),
                proposed_by,
                replaces.map(|r| r.0),
            ])?;
        self.expect(RuleId(id))
    }

    /// Updates a draft owned by `proposed_by` and increments its revision. Returns
    /// `Error::RuleNotFound` for any other rule.
    pub fn update_draft(&self, id: RuleId, proposed_by: &str, spec: &RuleSpec) -> Result<Rule> {
        let rule = self.draft_of(id, Some(proposed_by))?;
        self.check(rule.account_id, spec)?;
        // Identical retry (for example, after a lost response): keep the current revision for review.
        if rule.spec == *spec {
            return Ok(rule);
        }
        self.write_spec(id, spec)?;
        self.conn
            .prepare_cached("UPDATE rules SET revision = revision + 1 WHERE id = ?1")?
            .execute([id.0])?;
        self.expect(id)
    }

    /// Deletes a draft owned by `proposed_by` and returns its account ID; users delete any
    /// rule via [`delete`](Self::delete).
    pub fn discard_draft(&self, id: RuleId, proposed_by: &str) -> Result<AccountId> {
        let rule = self.draft_of(id, Some(proposed_by))?;
        self.delete(rule.id)?;
        Ok(rule.account_id)
    }

    /// Activates a draft if its revision matches `revision` (the version shown to the user),
    /// replacing its target rule or appending to active rules. Applies `edited` if provided.
    pub fn activate(&self, id: RuleId, revision: u32, edited: Option<&RuleSpec>) -> Result<Rule> {
        let draft = self.draft_of(id, None)?;
        if draft.revision != revision {
            return Err(Error::Conflict(
                "the draft changed since it was shown; look at it again".into(),
            ));
        }
        let spec = edited.unwrap_or(&draft.spec);
        self.check(draft.account_id, spec)?;
        match draft.replaces {
            Some(replaced) => {
                self.write_spec(replaced, spec)?;
                self.delete(id)?;
                self.expect(replaced)
            }
            None => {
                self.write_spec(id, spec)?;
                self.conn
                    .prepare_cached(
                        "UPDATE rules SET state = 'active', position = ?2, enabled = 1,
                                          proposed_by = NULL, replaces = NULL
                         WHERE id = ?1",
                    )?
                    .execute(params![id.0, self.next_position(draft.account_id)?])?;
                self.expect(id)
            }
        }
    }

    /// Lists enabled active rules for `account` in execution order.
    pub fn runnable(&self, account: AccountId) -> Result<Vec<Rule>> {
        let mut rules = self.list(Some(account))?;
        rules.retain(|r| r.state == RuleState::Active && r.enabled);
        Ok(rules)
    }

    /// Executes `rules` on `arrived` mail in `inbox` (a label on Gmail) after moving blocked
    /// senders to `Junk`.
    ///
    /// Matches criteria locally against the FTS index (headers plus any fetched bodies; rules
    /// with `not_words` skip messages without bodies). Skips rules whose target folder was
    /// deleted (`Rule::doable`).
    pub fn run(
        &self,
        account: AccountId,
        inbox: FolderId,
        arrived: &[MessageId],
        rules: &[Rule],
        now: i64,
    ) -> Result<RulesRun> {
        let mut run = RulesRun::default();
        if arrived.is_empty() {
            return Ok(run);
        }
        run.blocked = self.blocked_among(arrived)?;
        if run.blocked.is_empty() && rules.is_empty() {
            return Ok(run);
        }
        run.sorted = run.blocked.len();
        let folders = Folders::new(self.conn).list(account)?;
        let junk = special_folder(&folders, FolderRole::Junk).map(|f| f.id);
        if let Some(junk) = junk
            && !run.blocked.is_empty()
        {
            run.touched =
                PendingOps::new(self.conn).move_messages(&run.blocked, Some(inbox), junk, now)?;
        }
        let rest: Vec<MessageId> = arrived
            .iter()
            .filter(|id| !run.blocked.contains(id))
            .copied()
            .collect();
        if rest.is_empty() || rules.is_empty() {
            return Ok(run);
        }
        // Do not query the server here; evaluate against the local FTS index only.
        let none = WordsFound::default();
        let gmail = is_gmail(&folders);
        let mut outcomes: BTreeMap<MessageId, RuleOutcome> = BTreeMap::new();
        let mut hits = Vec::new();
        for rule in rules {
            // Skip rules that cannot execute all of their actions (`Rule::doable`).
            if rule.doable(&folders).is_err() {
                continue;
            }
            let actions = &rule.spec.actions;
            let taken = Messages::new(self.conn).matching(
                Candidates::Ids(&rest),
                &rule.spec.criteria,
                &none,
            )?;
            if taken.is_empty() {
                continue;
            }
            hits.push((rule.id, taken.len()));
            for id in taken {
                outcomes.entry(id).or_default().add(actions, gmail);
            }
        }
        self.record_hits(&hits, now, &mut run.touched)?;
        run.sorted += outcomes.len();
        run.touched
            .merge(self.carry_out(&folders, inbox, outcomes, now)?);
        Ok(run)
    }

    /// Returns `arrived` messages whose bodies [`run`](Self::run) needs to evaluate `rules`
    /// (excluding blocked senders, and limited to messages matching the non-body criteria of
    /// rules that inspect body words). Skips `has_attachment` checks because storing the body
    /// can update attachment flags.
    pub fn reading_bodies(
        &self,
        account: AccountId,
        arrived: &[MessageId],
        rules: &[Rule],
    ) -> Result<Vec<MessageId>> {
        let blocked = self.blocked_among(arrived)?;
        let rest: Vec<MessageId> = (arrived.iter())
            .filter(|id| !blocked.contains(id))
            .copied()
            .collect();
        if rest.is_empty() {
            return Ok(Vec::new());
        }
        let folders = Folders::new(self.conn).list(account)?;
        let none = WordsFound::default();
        let mut wanted = BTreeSet::new();
        for rule in rules {
            let criteria = &rule.spec.criteria;
            if !criteria.reads_bodies() || rule.doable(&folders).is_err() {
                continue;
            }
            let rest_of_it = RuleCriteria {
                has_words: String::new(),
                not_words: String::new(),
                has_attachment: false,
                ..criteria.clone()
            };
            match rest_of_it.is_empty() {
                true => wanted.extend(&rest),
                false => wanted.extend(Messages::new(self.conn).matching(
                    Candidates::Ids(&rest),
                    &rest_of_it,
                    &none,
                )?),
            }
        }
        Ok(wanted.into_iter().collect())
    }

    /// Applies `rule` to `messages` in `inbox` (for existing mail rather than arrivals) and
    /// increments its hit count.
    ///
    /// Fails with `Error::Conflict` if the rule changed since `matched` was evaluated, or
    /// `Error::Invalid` ([`RuleProblem::ActionGone`](catmail_types::RuleProblem::ActionGone))
    /// if its actions can no longer run. Skips messages that left `inbox` since matching, and
    /// returns `(touched, matched_in_inbox_count)`.
    pub fn apply(
        &self,
        rule: RuleId,
        matched: &RuleSpec,
        inbox: FolderId,
        messages: &[MessageId],
        now: i64,
    ) -> Result<(Touched, usize)> {
        let rule = self.active(rule)?;
        if rule.spec != *matched {
            return Err(Error::Conflict(
                "the rule changed while it was being applied; apply it again".into(),
            ));
        }
        let folders = Folders::new(self.conn).list(rule.account_id)?;
        (rule.doable(&folders)).map_err(|problem| Error::Invalid(problem.to_string()))?;
        let mut outcome = RuleOutcome::default();
        outcome.add(&rule.spec.actions, is_gmail(&folders));
        let messages = Messages::new(self.conn).in_inbox(messages, inbox)?;
        let messages = messages.as_slice();
        if messages.is_empty() {
            return Ok((Touched::new(), 0));
        }
        let outcomes = messages.iter().map(|&id| (id, outcome.clone())).collect();
        let mut touched = self.carry_out(&folders, inbox, outcomes, now)?;
        self.record_hits(&[(rule.id, messages.len())], now, &mut touched)?;
        Ok((touched, messages.len()))
    }

    /// Lists blocked sender addresses across all accounts, sorted alphabetically.
    pub fn blocked(&self) -> Result<Vec<BlockedSender>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT address, blocked_at FROM blocked_senders ORDER BY address")?;
        let rows = stmt.query_map([], |r| {
            Ok(BlockedSender {
                address: r.get(0)?,
                blocked_at: r.get(1)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Blocks normalized `address` ([`BlockedSender::normalize`]), returning `false` if already
    /// blocked. Rejects the user's own account/identity addresses or domains so self-sent mail
    /// is never routed to `Junk`.
    pub fn block(&self, address: &str, now: i64) -> Result<bool> {
        let address = BlockedSender::normalize(address)
            .ok_or_else(|| Error::Invalid(format!("`{address}` is no address or @domain")))?;
        if let Some(own) = (Identities::new(self.conn).own_addresses()?.into_iter())
            .find(|own| BlockedSender::entries_for(own).any(|e| e == address))
        {
            return Err(Error::Invalid(format!(
                "`{address}` would block your own address {own}"
            )));
        }
        Ok(self
            .conn
            .prepare_cached(
                "INSERT INTO blocked_senders (address, blocked_at) VALUES (?1, ?2)
                 ON CONFLICT DO NOTHING",
            )?
            .execute(params![address, now])?
            > 0)
    }

    /// Returns `true` if `email` matches any account or identity address.
    pub fn is_own(&self, email: &str) -> Result<bool> {
        let email = email.to_lowercase();
        Ok(Identities::new(self.conn).own_addresses()?.contains(&email))
    }

    /// Unblocks `address`, returning `false` if it was not blocked.
    pub fn unblock(&self, address: &str) -> Result<bool> {
        let address = BlockedSender::normalize(address).unwrap_or_else(|| address.to_lowercase());
        Ok(self
            .conn
            .prepare_cached("DELETE FROM blocked_senders WHERE address = ?1")?
            .execute([address])?
            > 0)
    }

    /// Returns `messages` whose `From` address matches any blocked sender.
    fn blocked_among(&self, messages: &[MessageId]) -> Result<Vec<MessageId>> {
        let blocked: HashSet<String> = self.blocked()?.into_iter().map(|b| b.address).collect();
        if blocked.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, from_json FROM messages WHERE id IN (SELECT value FROM json_each(?1))
             ORDER BY id",
        )?;
        let rows = stmt.query_map([to_json(messages)], |r| {
            Ok((MessageId(r.get(0)?), json::<Vec<Address>>(r, "from_json")?))
        })?;
        let mut found = Vec::new();
        for row in rows {
            let (id, from) = row?;
            if from
                .iter()
                .any(|a| BlockedSender::entries_for(&a.email).any(|e| blocked.contains(&e)))
            {
                found.push(id);
            }
        }
        Ok(found)
    }

    /// Executes `outcomes` on `inbox` messages: applies flags and labels first, then moves.
    /// Batches identical actions across messages into single operations for compact replay.
    fn carry_out(
        &self,
        folders: &[Folder],
        inbox: FolderId,
        outcomes: BTreeMap<MessageId, RuleOutcome>,
        now: i64,
    ) -> Result<Touched> {
        let ops = PendingOps::new(self.conn);
        let mut touched = Touched::new();
        let mut flags: BTreeMap<(bool, bool), Vec<MessageId>> = BTreeMap::new();
        let mut labels: BTreeMap<FolderId, Vec<MessageId>> = BTreeMap::new();
        let mut archive = Vec::new();
        let mut moves: BTreeMap<FolderId, Vec<MessageId>> = BTreeMap::new();
        let mut trash = Vec::new();
        let junk = special_folder(folders, FolderRole::Junk).map(|f| f.id);
        for (id, outcome) in outcomes {
            if outcome.mark_read || outcome.flag {
                flags
                    .entry((outcome.mark_read, outcome.flag))
                    .or_default()
                    .push(id);
            }
            for label in outcome.labels {
                labels.entry(label).or_default().push(id);
            }
            match (outcome.junk.then_some(junk).flatten(), outcome.trash) {
                (Some(junk), _) => moves.entry(junk).or_default().push(id),
                (None, true) => trash.push(id),
                (None, false) => {
                    if let Some(to) = outcome.move_to {
                        moves.entry(to).or_default().push(id);
                    } else if outcome.archive {
                        archive.push(id);
                    }
                }
            }
        }
        for ((read, flag), ids) in flags {
            let mut add = Flags::empty();
            if read {
                add.insert(Flags::SEEN);
            }
            if flag {
                add.insert(Flags::FLAGGED);
            }
            touched.merge(ops.set_flags(&ids, add, Flags::empty(), now)?);
        }
        for (label, ids) in labels {
            touched.merge(ops.label_messages(&ids, &[label], &[], now)?);
        }
        if !archive.is_empty() {
            touched.merge(ops.archive_messages(&archive, now)?);
        }
        for (to, ids) in moves {
            touched.merge(ops.move_messages(&ids, Some(inbox), to, now)?);
        }
        if !trash.is_empty() {
            touched.merge(ops.delete_messages(&trash, DeleteMode::OnlyToTrash, now)?);
        }
        Ok(touched)
    }

    /// Increments hit counts for `hits` and records affected accounts in `touched.rules`.
    fn record_hits(&self, hits: &[(RuleId, usize)], now: i64, touched: &mut Touched) -> Result<()> {
        let mut stmt = self.conn.prepare_cached(
            "UPDATE rules SET hits = hits + ?2, last_hit_at = ?3 WHERE id = ?1
             RETURNING account_id",
        )?;
        for &(id, n) in hits {
            let account = stmt.query_row(params![id.0, n as i64, now], |r| r.get(0))?;
            touched.rules.insert(AccountId(account));
        }
        Ok(())
    }

    /// Returns account IDs with rules (including drafts) targeting `folder`.
    pub(crate) fn naming(&self, folder: FolderId) -> Result<Vec<AccountId>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT DISTINCT account_id FROM rules WHERE folder_id = ?1")?;
        let accounts = stmt
            .query_map([folder.0], |r| r.get(0).map(AccountId))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(accounts)
    }

    /// Rejects rule specs that the account cannot execute ([`RuleSpec::check`]).
    fn check(&self, account: AccountId, spec: &RuleSpec) -> Result<()> {
        let folders = Folders::new(self.conn).list(account)?;
        spec.check(&folders)
            .map_err(|problem| Error::Invalid(problem.to_string()))
    }

    fn write_spec(&self, id: RuleId, spec: &RuleSpec) -> Result<()> {
        self.conn
            .prepare_cached(
                "UPDATE rules SET name = :name, criteria_json = :criteria, actions = :actions,
                                  folder_id = :folder, folder_lost = 0
                 WHERE id = :id",
            )?
            .execute(named_params! {
                ":id": id.0,
                ":name": spec.name,
                ":criteria": to_json(&spec.criteria),
                ":actions": spec.actions.bits(),
                ":folder": spec.actions.folder.map(|f| f.0),
            })?;
        Ok(())
    }

    fn next_position(&self, account: AccountId) -> Result<i64> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT ifnull(max(position) + 1, 0) FROM rules
                 WHERE account_id = ?1 AND state = 'active'",
            )?
            .query_row([account.0], |r| r.get(0))?)
    }

    fn expect(&self, id: RuleId) -> Result<Rule> {
        self.get(id)?.ok_or(Error::RuleNotFound(id))
    }

    /// Loads active rule `id`, returning `Error::RuleNotFound` for drafts.
    fn active(&self, id: RuleId) -> Result<Rule> {
        self.get(id)?
            .filter(|r| r.state == RuleState::Active)
            .ok_or(Error::RuleNotFound(id))
    }

    /// Loads draft `id`, optionally verifying `proposed_by`.
    fn draft_of(&self, id: RuleId, proposed_by: Option<&str>) -> Result<Rule> {
        self.get(id)?
            .filter(|r| r.state == RuleState::Draft)
            .filter(|r| proposed_by.is_none_or(|token| r.proposed_by.as_deref() == Some(token)))
            .ok_or(Error::RuleNotFound(id))
    }
}

fn from_row(r: &Row<'_>) -> rusqlite::Result<Rule> {
    let folder = r.get::<_, Option<i64>>("folder_id")?.map(FolderId);
    Ok(Rule {
        id: RuleId(r.get("id")?),
        account_id: AccountId(r.get("account_id")?),
        state: parse_text(r, "state")?,
        spec: RuleSpec {
            name: r.get("name")?,
            criteria: json::<RuleCriteria>(r, "criteria_json")?,
            actions: RuleActions::from_bits(r.get("actions")?, folder),
        },
        enabled: r.get("enabled")?,
        folder_lost: r.get("folder_lost")?,
        proposed_by: r.get("proposed_by")?,
        replaces: r.get::<_, Option<i64>>("replaces")?.map(RuleId),
        revision: r.get("revision")?,
        hits: r.get::<_, i64>("hits")? as u64,
        last_hit_at: r.get("last_hit_at")?,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use catmail_types::{FlagState, FolderKind, GmailLabel};

    use super::*;
    use crate::folders::RemoteFolder;
    use crate::messages::{NewBody, NewMessage};
    use crate::test_util::{self, TestStore};

    struct Fixture {
        store: TestStore,
        account: AccountId,
        f: HashMap<&'static str, FolderId>,
    }

    /// Fixture with `INBOX`, `Archive`, `Junk`, `Trash`, and `Shopping` folders.
    fn setup() -> Fixture {
        let store = test_util::store();
        let account = test_util::account(&store, "me@example.com");
        let names = [
            ("INBOX", Some(FolderRole::Inbox)),
            ("Archive", Some(FolderRole::Archive)),
            ("Junk", Some(FolderRole::Junk)),
            ("Trash", Some(FolderRole::Trash)),
            ("Shopping", None),
        ];
        let remote: Vec<_> = names
            .iter()
            .map(|&(name, role)| RemoteFolder {
                remote_name: name.into(),
                name: name.into(),
                delimiter: Some('/'),
                role,
                kind: FolderKind::Location,
                selectable: true,
                inferiors: true,
            })
            .collect();
        let f = store
            .write(|db| {
                db.reconcile_folders(account, &remote)?;
                let folders = db.folders().list(account)?;
                let mut f = HashMap::new();
                for (name, _) in names {
                    let id = folders.iter().find(|x| x.name == name).unwrap().id;
                    db.reset_uidvalidity(id, 1)?;
                    f.insert(name, id);
                }
                Ok(f)
            })
            .unwrap();
        Fixture { store, account, f }
    }

    fn mail(uid: u32, from: &str, subject: &str) -> NewMessage {
        NewMessage {
            state: FlagState {
                uid,
                ..Default::default()
            },
            subject: Some(subject.into()),
            from: vec![Address {
                name: None,
                email: from.into(),
            }],
            date: Some(uid as i64),
            size: Some(1000 * uid),
            ..Default::default()
        }
    }

    fn criteria(f: impl FnOnce(&mut RuleCriteria)) -> RuleCriteria {
        let mut c = RuleCriteria::default();
        f(&mut c);
        c
    }

    fn spec(criteria: RuleCriteria, actions: impl FnOnce(&mut RuleActions)) -> RuleSpec {
        let mut a = RuleActions::default();
        actions(&mut a);
        RuleSpec {
            name: String::new(),
            criteria,
            actions: a,
        }
    }

    impl Fixture {
        /// Inserts `messages` into `INBOX` and runs active rules on them.
        fn arrive(&self, messages: &[NewMessage]) -> RulesRun {
            self.arrive_with(messages, &[])
        }

        /// Inserts `messages` with pre-fetched bodies (by UID) and runs active rules on them.
        fn arrive_with(&self, messages: &[NewMessage], bodies: &[(u32, &str)]) -> RulesRun {
            let (account, inbox) = (self.account, self.f["INBOX"]);
            self.store
                .write(|db| {
                    let added = db.messages().upsert(account, inbox, messages)?.added;
                    let uids: Vec<u32> = bodies.iter().map(|(uid, _)| *uid).collect();
                    for (uid, id) in db.messages().at_uids(inbox, &uids)? {
                        let text = bodies.iter().find(|(u, _)| *u == uid).unwrap().1;
                        let body = NewBody {
                            text: Some(text.into()),
                            version: 1,
                            ..Default::default()
                        };
                        db.messages().store_body(id, &body)?;
                    }
                    let rules = db.rules().runnable(account)?;
                    db.rules().run(account, inbox, &added, &rules, 5)
                })
                .unwrap()
        }

        fn create(&self, spec: &RuleSpec) -> Rule {
            self.store
                .write(|db| db.rules().create(self.account, spec))
                .unwrap()
        }

        /// Returns `(folder_id, flags)` per message subject.
        fn whereabouts(&self) -> BTreeMap<String, (FolderId, u32)> {
            self.store
                .read(|db| {
                    let mut stmt = db
                        .conn
                        .prepare("SELECT subject, folder_id, flags FROM messages")?;
                    let rows =
                        stmt.query_map([], |r| Ok((r.get(0)?, (FolderId(r.get(1)?), r.get(2)?))))?;
                    Ok(rows.collect::<rusqlite::Result<_>>()?)
                })
                .unwrap()
        }
    }

    #[test]
    fn rules_sort_arriving_mail_in_order() {
        let fx = setup();
        let shop = fx.create(&spec(
            criteria(|c| c.from = "deals@shop.example, news@shop.example".into()),
            |a| (a.folder, a.mark_read) = (Some(fx.f["Shopping"]), true),
        ));
        // Second rule also matches the newsletter: flags combine, while the first rule sets the folder.
        fx.create(&spec(criteria(|c| c.subject = "weekly".into()), |a| {
            (a.flag, a.trash) = (true, true)
        }));
        let run = fx.arrive(&[
            mail(1, "news@shop.example", "Weekly deals"),
            mail(2, "boss@work.example", "Weekly report"),
            mail(3, "friend@example.com", "Hello"),
        ]);
        assert!(run.blocked.is_empty());
        let at = fx.whereabouts();
        let (seen, flagged) = (Flags::SEEN.bits(), Flags::FLAGGED.bits());
        assert_eq!(at["Weekly deals"], (fx.f["Shopping"], seen | flagged));
        assert_eq!(at["Weekly report"], (fx.f["Trash"], flagged));
        assert_eq!(at["Hello"], (fx.f["INBOX"], 0));
        let shop = fx
            .store
            .read(|db| db.rules().get(shop.id))
            .unwrap()
            .unwrap();
        assert_eq!((shop.hits, shop.last_hit_at), (1, Some(5)));
        // Queued like user edits: both flag actions on a message combine into one op.
        let ops = fx.store.read(|db| db.ops().list(None)).unwrap();
        assert_eq!(ops.len(), 4, "{ops:?}");
    }

    #[test]
    fn a_rule_moves_among_its_accounts_active_rules() {
        let fx = setup();
        let other = test_util::account(&fx.store, "other@example.com");
        let shop = |name: &str| RuleSpec {
            name: name.into(),
            ..spec(criteria(|c| c.from = "shop.example".into()), |a| {
                a.flag = true
            })
        };
        let [a, b, c] = ["a", "b", "c"].map(|name| fx.create(&shop(name)).id);
        let elsewhere = fx
            .store
            .write(|db| db.rules().create(other, &shop("elsewhere")))
            .unwrap();
        let draft = fx
            .store
            .write(|db| db.rules().draft(fx.account, &shop("draft"), "claude", None))
            .unwrap();
        let order = || -> Vec<RuleId> {
            let rules = fx
                .store
                .read(|db| db.rules().list(Some(fx.account)))
                .unwrap();
            let active = rules.into_iter().filter(|r| r.state == RuleState::Active);
            active.map(|r| r.id).collect()
        };
        let moved = |id, position| fx.store.write(|db| db.rules().move_to(id, position));
        assert_eq!(moved(c, 0).unwrap(), (fx.account, 0));
        assert_eq!(order(), [c, a, b]);
        // Positions past the end clamp to the last position.
        assert_eq!(moved(c, 9).unwrap(), (fx.account, 2));
        assert_eq!(order(), [a, b, c]);
        assert_eq!(moved(a, 1).unwrap(), (fx.account, 1));
        assert_eq!(order(), [b, a, c]);
        assert_eq!(moved(elsewhere.id, 3).unwrap(), (other, 0));
        assert!(matches!(moved(draft.id, 0), Err(Error::Invalid(_))));
        assert!(matches!(moved(RuleId(99), 0), Err(Error::RuleNotFound(_))));
    }

    #[test]
    fn criteria_are_matched_like_a_search() {
        let fx = setup();
        let mut cjk = mail(1, "a@example.com", "第三季度报告");
        cjk.has_attachments = true;
        let rules = [
            criteria(|c| c.subject = "季度".into()),
            criteria(|c| c.has_words = "报告".into()),
            criteria(|c| c.has_words = "三季".into()),
            criteria(|c| (c.has_attachment, c.larger_than) = (true, Some(500))),
            criteria(|c| c.smaller_than = Some(500)),
            criteria(|c| c.not_words = "nothing".into()),
            criteria(|c| c.not_words = "报告".into()),
        ];
        let ids: Vec<RuleId> = rules
            .into_iter()
            .map(|c| fx.create(&spec(c, |a| a.flag = true)).id)
            .collect();
        // Without a stored body, `not_words` cannot guarantee the word is absent.
        fx.arrive(&[cjk]);
        let hits: Vec<u64> = ids
            .iter()
            .map(|&id| {
                fx.store
                    .read(|db| db.rules().get(id))
                    .unwrap()
                    .unwrap()
                    .hits
            })
            .collect();
        assert_eq!(hits, [1, 1, 1, 1, 0, 0, 0]);
    }

    #[test]
    fn words_count_in_the_bodies_stored() {
        let fx = setup();
        fx.create(&spec(criteria(|c| c.has_words = "invoice".into()), |a| {
            a.archive = true
        }));
        fx.create(&spec(
            criteria(|c| c.not_words = "unsubscribe".into()),
            |a| a.mark_read = true,
        ));
        let run = fx.arrive_with(
            &[
                mail(1, "a@example.com", "Hi"),
                mail(2, "b@example.com", "Hey"),
                mail(3, "c@example.com", "Yo"),
            ],
            &[(1, "Your invoice is attached"), (2, "See you")],
        );
        assert!(run.blocked.is_empty());
        let at = fx.whereabouts();
        let seen = Flags::SEEN.bits();
        assert_eq!(at["Hi"], (fx.f["Archive"], seen));
        assert_eq!(at["Hey"], (fx.f["INBOX"], seen));
        // Without a body, `not_words` may be present and `has_words` is missing.
        assert_eq!(at["Yo"], (fx.f["INBOX"], 0));
    }

    #[test]
    fn bodies_are_read_for_what_the_rest_of_a_rule_takes() {
        let fx = setup();
        fx.create(&spec(
            criteria(|c| (c.from, c.not_words) = ("shop.example".into(), "sale".into())),
            |a| a.mark_read = true,
        ));
        // Body words alone: every non-blocked arrival needs its body unless too large.
        fx.create(&spec(
            criteria(|c| (c.has_words, c.smaller_than) = ("invoice".into(), Some(2500))),
            |a| a.flag = true,
        ));
        // No body words: no body fetch is needed.
        fx.create(&spec(criteria(|c| c.subject = "news".into()), |a| {
            a.archive = true
        }));
        let (account, inbox) = (fx.account, fx.f["INBOX"]);
        let reading = fx
            .store
            .write(|db| {
                db.rules().block("@bad.example", 1)?;
                let added = db.messages().upsert(
                    account,
                    inbox,
                    &[
                        mail(1, "deals@shop.example", "Deals"),
                        mail(2, "bob@example.com", "News"),
                        mail(3, "deals@shop.example", "Big deals"),
                        mail(4, "deals@bad.example", "Win"),
                    ],
                )?;
                let rules = db.rules().runnable(account)?;
                db.rules().reading_bodies(account, &added.added, &rules)
            })
            .unwrap();
        assert_eq!(reading, [MessageId(1), MessageId(2), MessageId(3)]);
    }

    #[test]
    fn blocked_senders_go_to_junk_before_any_rule() {
        let fx = setup();
        fx.create(&spec(criteria(|c| c.from = "example".into()), |a| {
            a.folder = Some(fx.f["Shopping"])
        }));
        fx.store
            .write(|db| {
                assert!(db.rules().block("Spam@Example.com", 1)?);
                assert!(!db.rules().block("spam@example.com", 2)?);
                db.rules().block("@bulk.example", 3)
            })
            .unwrap();
        let run = fx.arrive(&[
            mail(1, "SPAM@example.com", "a"),
            mail(2, "x@bulk.example", "b"),
            mail(3, "ok@example.com", "c"),
        ]);
        assert_eq!(run.blocked.len(), 2);
        let at = fx.whereabouts();
        assert_eq!(at["a"].0, fx.f["Junk"]);
        assert_eq!(at["b"].0, fx.f["Junk"]);
        assert_eq!(at["c"].0, fx.f["Shopping"]);
        let blocked = fx.store.read(|db| db.rules().blocked()).unwrap();
        let blocked: Vec<&str> = blocked.iter().map(|b| b.address.as_str()).collect();
        assert_eq!(blocked, ["@bulk.example", "spam@example.com"]);
        assert!(
            fx.store
                .write(|db| db.rules().unblock("SPAM@example.com"))
                .unwrap()
        );
    }

    #[test]
    fn a_rule_does_nothing_once_its_folder_is_deleted() {
        let fx = setup();
        let to_shopping = spec(criteria(|c| c.subject = "hello".into()), |a| {
            (a.folder, a.mark_read) = (Some(fx.f["Shopping"]), true)
        });
        let rule = fx.create(&to_shopping);
        let only_shopping = fx.create(&spec(criteria(|c| c.subject = "hello".into()), |a| {
            a.folder = Some(fx.f["Shopping"])
        }));
        let account = fx.account;
        let draft = fx
            .store
            .write(|db| db.rules().draft(account, &to_shopping, "agent", None))
            .unwrap();
        fx.store
            .write(|db| {
                db.conn
                    .execute("DELETE FROM folders WHERE id = ?1", [fx.f["Shopping"].0])?;
                Ok(())
            })
            .unwrap();
        // Draft the user reviewed targeted `Shopping`, which no longer exists.
        let seen = fx
            .store
            .write(|db| db.rules().activate(draft.id, draft.revision, None));
        assert!(matches!(seen, Err(Error::Conflict(_))), "{seen:?}");
        let lost = fx
            .store
            .read(|db| db.rules().get(rule.id))
            .unwrap()
            .unwrap();
        assert!(lost.folder_lost);
        assert_eq!(lost.spec.actions.folder, None);
        // Do not even mark read, or unread mail would silently stay read in `INBOX`.
        fx.arrive(&[mail(1, "a@example.com", "Hello")]);
        assert_eq!(fx.whereabouts()["Hello"], (fx.f["INBOX"], 0));
        // Also reject manual `apply` instead of matching zero messages or running partial actions.
        let (lost, inbox) = (
            fx.store.read(|db| db.rules().get(only_shopping.id)),
            fx.f["INBOX"],
        );
        let lost = lost.unwrap().unwrap();
        let applied = fx
            .store
            .write(|db| db.rules().apply(lost.id, &lost.spec, inbox, &[], 9));
        assert!(matches!(applied, Err(Error::Invalid(_))), "{applied:?}");
    }

    #[test]
    fn a_draft_replaces_only_a_rule_of_its_own_account() {
        let fx = setup();
        let mine = fx.create(&spec(criteria(|c| c.subject = "a".into()), |a| {
            a.flag = true
        }));
        let other = test_util::account(&fx.store, "other@example.com");
        // Enforce cross-account isolation in the schema too so deleting one account cannot
        // delete another account's drafts.
        let crossed = fx.store.write(|db| {
            db.conn.execute(
                "INSERT INTO rules (account_id, state, criteria_json, actions, replaces)
                 VALUES (?1, 'draft', '{}', 4, ?2)",
                [other.0, mine.id.0],
            )?;
            Ok(())
        });
        assert!(crossed.is_err());
    }

    #[test]
    fn drafts_wait_for_the_user() {
        let fx = setup();
        let mine = fx.create(&spec(criteria(|c| c.subject = "a".into()), |a| {
            a.flag = true
        }));
        let account = fx.account;
        let draft = fx
            .store
            .write(|db| {
                db.rules().draft(
                    account,
                    &spec(criteria(|c| c.subject = "hello".into()), |a| a.trash = true),
                    "agent",
                    None,
                )
            })
            .unwrap();
        assert_eq!((draft.state, draft.revision), (RuleState::Draft, 0));
        // Drafts never execute automatically.
        fx.arrive(&[mail(1, "a@example.com", "Hello")]);
        assert_eq!(fx.whereabouts()["Hello"].0, fx.f["INBOX"]);

        // Only the owning token can edit a draft; activation requires the reviewed revision.
        let other = fx
            .store
            .write(|db| db.rules().update_draft(draft.id, "other", &draft.spec));
        assert!(matches!(other, Err(Error::RuleNotFound(_))));
        // Retrying the same spec keeps the revision intact for user review.
        let again = fx
            .store
            .write(|db| db.rules().update_draft(draft.id, "agent", &draft.spec))
            .unwrap();
        assert_eq!(again.revision, 0);
        let mut renamed = draft.spec.clone();
        renamed.name = "Hellos away".into();
        let changed = fx
            .store
            .write(|db| db.rules().update_draft(draft.id, "agent", &renamed))
            .unwrap();
        assert_eq!(changed.revision, 1);
        let stale = fx.store.write(|db| db.rules().activate(draft.id, 0, None));
        assert!(matches!(stale, Err(Error::Conflict(_))));
        let active = fx
            .store
            .write(|db| db.rules().activate(draft.id, 1, None))
            .unwrap();
        assert_eq!(
            (active.state, active.proposed_by),
            (RuleState::Active, None)
        );
        let order: Vec<RuleId> = fx
            .store
            .read(|db| db.rules().list(Some(account)))
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(order, [mine.id, draft.id]);

        // A replacement draft inherits the target rule's slot and cascades away if deleted.
        let replacing = |db: &crate::Db<'_>| {
            db.rules().draft(
                account,
                &spec(criteria(|c| c.subject = "b".into()), |a| a.flag = true),
                "agent",
                Some(mine.id),
            )
        };
        let edit = fx.store.write(replacing).unwrap();
        let replaced = fx
            .store
            .write(|db| db.rules().activate(edit.id, 0, None))
            .unwrap();
        assert_eq!(
            (replaced.id, replaced.spec.criteria.subject.as_str()),
            (mine.id, "b")
        );
        let edit = fx.store.write(replacing).unwrap();
        fx.store.write(|db| db.rules().delete(mine.id)).unwrap();
        assert_eq!(fx.store.read(|db| db.rules().get(edit.id)).unwrap(), None);
    }

    #[test]
    fn drafts_are_bounded() {
        let fx = setup();
        let account = fx.account;
        let draft = spec(criteria(|c| c.subject = "x".into()), |a| a.flag = true);
        for _ in 0..MAX_RULE_DRAFTS {
            fx.store
                .write(|db| db.rules().draft(account, &draft, "agent", None))
                .unwrap();
        }
        let more = fx
            .store
            .write(|db| db.rules().draft(account, &draft, "agent", None));
        assert!(matches!(more, Err(Error::TooManyRuleDrafts)));
        // Each token has its own draft quota and cannot touch another token's drafts.
        fx.store
            .write(|db| db.rules().draft(account, &draft, "other agent", None))
            .unwrap();
    }

    #[test]
    fn rules_the_account_cant_have_are_refused() {
        let fx = setup();
        let account = fx.account;
        let bad = spec(criteria(|c| c.subject = "x".into()), |a| {
            a.folder = Some(fx.f["INBOX"])
        });
        let refused = fx.store.write(|db| db.rules().create(account, &bad));
        assert!(matches!(refused, Err(Error::Invalid(_))));
        let other = test_util::account(&fx.store, "other@example.com");
        let theirs = spec(criteria(|c| c.subject = "x".into()), |a| {
            a.folder = Some(fx.f["Shopping"])
        });
        let refused = fx.store.write(|db| db.rules().create(other, &theirs));
        assert!(matches!(refused, Err(Error::Invalid(_))));
    }

    #[test]
    fn a_rule_is_never_changed_to_file_into_another_accounts_folder() {
        let fx = setup();
        let other = test_util::account(&fx.store, "other@example.com");
        let flags = spec(criteria(|c| c.subject = "x".into()), |a| a.flag = true);
        // `Shopping` is the first account's.
        let theirs = spec(criteria(|c| c.subject = "x".into()), |a| {
            a.folder = Some(fx.f["Shopping"])
        });
        let (rule, draft) = fx
            .store
            .write(|db| {
                let rule = db.rules().create(other, &flags)?;
                Ok((rule, db.rules().draft(other, &flags, "agent", None)?))
            })
            .unwrap();
        let refused = [
            fx.store.write(|db| db.rules().update(rule.id, &theirs)),
            fx.store
                .write(|db| db.rules().draft(other, &theirs, "agent", None)),
            fx.store
                .write(|db| db.rules().draft(other, &theirs, "agent", Some(rule.id))),
            fx.store
                .write(|db| db.rules().update_draft(draft.id, "agent", &theirs)),
            fx.store
                .write(|db| db.rules().activate(draft.id, draft.revision, Some(&theirs))),
        ];
        for refused in refused {
            assert!(matches!(refused, Err(Error::Invalid(_))), "{refused:?}");
        }
        let kept = fx.store.read(|db| db.rules().list(Some(other))).unwrap();
        assert_eq!(kept, [rule, draft]);
    }

    #[test]
    fn gmail_rules_change_labels() {
        let store = test_util::store();
        let (account, f) = test_util::gmail(&store);
        let rule = spec(criteria(|c| c.from = "news".into()), |a| {
            (a.folder, a.archive) = (Some(f["Work"]), true)
        });
        store.write(|db| db.rules().create(account, &rule)).unwrap();
        let mut m = mail(1, "news@shop.example", "Deals");
        m.gm_msgid = Some(101);
        m.state.labels = Some(vec![GmailLabel::System(FolderRole::Inbox)]);
        let (all, inbox) = (f["[Gmail]/All Mail"], f["INBOX"]);
        store
            .write(|db| {
                let added = db.messages().upsert(account, all, &[m])?.added;
                db.rules()
                    .run(account, inbox, &added, &db.rules().runnable(account)?, 5)
            })
            .unwrap();
        let labels: Vec<FolderId> = store
            .read(|db| {
                let mut stmt = db.conn.prepare("SELECT folder_id FROM message_labels")?;
                let rows = stmt.query_map([], |r| Ok(FolderId(r.get(0)?)))?;
                Ok(rows.collect::<rusqlite::Result<_>>()?)
            })
            .unwrap();
        assert_eq!(labels, [f["Work"]]);
    }

    #[test]
    fn applying_a_rule_to_mail_already_in_inbox() {
        let fx = setup();
        let (account, inbox) = (fx.account, fx.f["INBOX"]);
        fx.store
            .write(|db| {
                db.messages().upsert(
                    account,
                    inbox,
                    &[
                        mail(1, "news@shop.example", "a"),
                        mail(2, "x@example.com", "b"),
                        mail(3, "deals@shop.example", "c"),
                    ],
                )
            })
            .unwrap();
        let rule = fx.create(&spec(criteria(|c| c.from = "shop".into()), |a| {
            a.archive = true
        }));
        let matching = fx
            .store
            .read(|db| {
                db.messages().matching(
                    Candidates::Inbox(inbox),
                    &rule.spec.criteria,
                    &WordsFound::default(),
                )
            })
            .unwrap();
        assert_eq!(matching.len(), 2);
        // Rule changed while querying the server: the matched messages are stale.
        let mut before = rule.spec.clone();
        before.criteria.from = "example".into();
        let stale = fx
            .store
            .write(|db| db.rules().apply(rule.id, &before, inbox, &matching, 9));
        assert!(matches!(stale, Err(Error::Conflict(_))), "{stale:?}");
        // Messages moved away by the user meanwhile stay at their new folder.
        let junk = fx.f["Junk"];
        let c = matching[0];
        fx.store
            .write(|db| db.ops().move_messages(&[c], None, junk, 8))
            .unwrap();
        fx.store
            .write(|db| db.rules().apply(rule.id, &rule.spec, inbox, &matching, 9))
            .unwrap();
        let at = fx.whereabouts();
        assert_eq!((at["a"].0, at["c"].0), (fx.f["Archive"], junk));
    }
}
