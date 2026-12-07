//! Frontend models for mail-sorting rules and blocked senders (`docs/architecture/rules.md`):
//!
//! - [`RuleForm`] and [`Offers`]: rule editor form state and account-supported actions
//! - [`title`], [`criteria_line`], [`rule_line`], [`draft_line`]: single-line rule summaries
//! - [`Review`] and [`Proposals`]: reviewing and notifying about agent-proposed rule drafts
//! - [`block_sender`], [`blocking`], [`blocked_line`]: sender-blocking prompts and banners

use std::collections::HashSet;

use catmail_core::{
    Address, BlockedSender, Destination, FolderId, MessageSummary, Rule, RuleActions, RuleCriteria,
    RuleId, RuleProblem, RuleSpec, RuleState, size_text,
};

use crate::confirm::Confirm;
use crate::format;
use crate::i18n::Text;
use crate::mailbox::AccountEntry;

/// Boolean action on a rule; the target folder is chosen separately via
/// [`RuleForm::move_to`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Archive,
    MarkRead,
    Flag,
    Junk,
    Trash,
}

impl Action {
    pub const ALL: [Action; 5] = [
        Action::Archive,
        Action::MarkRead,
        Action::Flag,
        Action::Junk,
        Action::Trash,
    ];

    pub fn label(self) -> Text {
        Text::key(match self {
            Action::Archive => "rule.action.archive",
            Action::MarkRead => "rule.action.mark_read",
            Action::Flag => "rule.action.flag",
            Action::Junk => "rule.action.junk",
            Action::Trash => "rule.action.trash",
        })
    }

    /// Returns whether this action moves messages out of normal folders so drafts can flag it.
    pub fn takes_away(self) -> bool {
        matches!(self, Action::Junk | Action::Trash)
    }

    fn of(self, actions: &RuleActions) -> bool {
        match self {
            Action::Archive => actions.archive,
            Action::MarkRead => actions.mark_read,
            Action::Flag => actions.flag,
            Action::Junk => actions.junk,
            Action::Trash => actions.trash,
        }
    }

    /// Returns the target destination for moving actions, or `None` for flag-only actions.
    fn destination(self) -> Option<Destination> {
        match self {
            Action::Archive => Some(Destination::Archive),
            Action::Junk => Some(Destination::Junk),
            Action::Trash => Some(Destination::Trash),
            Action::MarkRead | Action::Flag => None,
        }
    }

    fn slot(self, actions: &mut RuleActions) -> &mut bool {
        match self {
            Action::Archive => &mut actions.archive,
            Action::MarkRead => &mut actions.mark_read,
            Action::Flag => &mut actions.flag,
            Action::Junk => &mut actions.junk,
            Action::Trash => &mut actions.trash,
        }
    }
}

/// A text input field in the rule editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Name,
    From,
    To,
    Subject,
    HasWords,
    NotWords,
    LargerThan,
    SmallerThan,
}

impl Field {
    pub fn label(self) -> Text {
        Text::key(match self {
            Field::Name => "rule.field.name",
            Field::From => "field.from",
            Field::To => "field.to",
            Field::Subject => "field.subject",
            Field::HasWords => "rule.field.has_words",
            Field::NotWords => "rule.field.not_words",
            Field::LargerThan => "rule.field.larger_than",
            Field::SmallerThan => "rule.field.smaller_than",
        })
    }
}

/// Checkbox option in the rule editor form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    HasAttachment,
    Does(Action),
}

/// Editable rule form storing raw input strings (such as unparsed size thresholds).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuleForm {
    name: String,
    from: String,
    to: String,
    subject: String,
    has_words: String,
    not_words: String,
    larger_than: String,
    smaller_than: String,
    has_attachment: bool,
    actions: RuleActions,
}

impl RuleForm {
    pub fn of(spec: &RuleSpec) -> Self {
        let c = &spec.criteria;
        Self {
            name: spec.name.clone(),
            from: c.from.clone(),
            to: c.to.clone(),
            subject: c.subject.clone(),
            has_words: c.has_words.clone(),
            not_words: c.not_words.clone(),
            larger_than: c.larger_than.map(size_text).unwrap_or_default(),
            smaller_than: c.smaller_than.map(size_text).unwrap_or_default(),
            has_attachment: c.has_attachment,
            actions: spec.actions.clone(),
        }
    }

    /// Builds a new rule form pre-filled with `message`'s primary sender.
    pub fn like(message: &MessageSummary) -> Self {
        Self {
            from: message
                .from
                .first()
                .map(|a| a.email.clone())
                .unwrap_or_default(),
            ..Self::default()
        }
    }

    /// Builds a new rule form from a search query string.
    pub fn from_search(text: &str) -> Self {
        Self::of(&RuleSpec {
            criteria: RuleCriteria::from_search(text),
            ..RuleSpec::default()
        })
    }

    pub fn text(&self, field: Field) -> &str {
        match field {
            Field::Name => &self.name,
            Field::From => &self.from,
            Field::To => &self.to,
            Field::Subject => &self.subject,
            Field::HasWords => &self.has_words,
            Field::NotWords => &self.not_words,
            Field::LargerThan => &self.larger_than,
            Field::SmallerThan => &self.smaller_than,
        }
    }

    pub fn type_in(&mut self, field: Field, text: String) {
        *match field {
            Field::Name => &mut self.name,
            Field::From => &mut self.from,
            Field::To => &mut self.to,
            Field::Subject => &mut self.subject,
            Field::HasWords => &mut self.has_words,
            Field::NotWords => &mut self.not_words,
            Field::LargerThan => &mut self.larger_than,
            Field::SmallerThan => &mut self.smaller_than,
        } = text;
    }

    pub fn checked(&self, check: Check) -> bool {
        match check {
            Check::HasAttachment => self.has_attachment,
            Check::Does(action) => self.does(action),
        }
    }

    /// Toggles `check` in the form.
    ///
    /// A message only moves to one place, so enabling a destination action clears any
    /// conflicting destination (on Gmail, applying a user label still pairs with Archive).
    pub fn check(&mut self, check: Check, on: bool, offers: &Offers) {
        match check {
            Check::HasAttachment => self.has_attachment = on,
            Check::Does(action) => self.set(action, on, offers),
        }
    }

    /// Returns whether `check` is interactive in the form.
    /// Actions the account lacks a folder for stay disabled unless the rule already uses
    /// them, so the user can uncheck and save a broken rule.
    pub fn offered(&self, check: Check, offers: &Offers) -> bool {
        match check {
            Check::HasAttachment => true,
            Check::Does(action) => offers.has(action) || self.does(action),
        }
    }

    fn does(&self, action: Action) -> bool {
        action.of(&self.actions)
    }

    pub fn moves_to(&self) -> Option<FolderId> {
        self.actions.folder
    }

    fn set(&mut self, action: Action, on: bool, offers: &Offers) {
        match action.destination() {
            Some(to) if on => self.actions.send_to(to, offers.labels),
            _ => *action.slot(&mut self.actions) = on,
        }
    }

    /// Sets the target folder (or Gmail label) for moving messages, clearing other
    /// conflicting destinations just like [`check`](Self::check).
    pub fn move_to(&mut self, folder: Option<FolderId>, offers: &Offers) {
        match folder {
            Some(folder) => self
                .actions
                .send_to(Destination::Folder(folder), offers.labels),
            None => self.actions.folder = None,
        }
    }

    /// Adapts the form when switching to another account by clearing the folder target and
    /// dropping actions that account does not support.
    pub fn for_account(&mut self, entry: &AccountEntry) {
        self.actions.folder = None;
        self.actions = entry.folders.rule_actions(&self.actions);
    }

    /// Parses the form's typed criteria, returning an error message if a size is invalid.
    fn typed_criteria(&self) -> Result<RuleCriteria, Text> {
        Ok(RuleCriteria {
            from: self.from.trim().to_owned(),
            to: self.to.trim().to_owned(),
            subject: self.subject.trim().to_owned(),
            has_words: self.has_words.trim().to_owned(),
            not_words: self.not_words.trim().to_owned(),
            has_attachment: self.has_attachment,
            larger_than: parse_size(&self.larger_than)?,
            smaller_than: parse_size(&self.smaller_than)?,
        })
    }

    /// Returns valid criteria for live preview counting, or `None` while incomplete.
    pub fn criteria(&self) -> Option<RuleCriteria> {
        let criteria = self.typed_criteria().ok()?;
        criteria.check().is_ok().then_some(criteria)
    }

    /// Validates and builds a [`RuleSpec`] for `entry`, or returns a localized error.
    pub fn spec(&self, entry: &AccountEntry) -> Result<RuleSpec, Text> {
        let spec = RuleSpec {
            name: self.name.trim().to_owned(),
            criteria: self.typed_criteria()?,
            actions: self.actions.clone(),
        };
        match entry.folders.check_rule(&spec) {
            Ok(()) => Ok(spec),
            Err(problem) => Err(problem_text(problem)),
        }
    }
}

/// Rule actions and destination folders supported by a given account.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Offers {
    usable: RuleActions,
    /// Folders a rule can move messages to, or user labels it can apply on Gmail.
    folders: Vec<(FolderId, Text)>,
    /// True when the account uses Gmail labels rather than standard IMAP folders.
    labels: bool,
}

impl Offers {
    pub fn of(entry: &AccountEntry) -> Self {
        let every = RuleActions {
            archive: true,
            mark_read: true,
            flag: true,
            junk: true,
            trash: true,
            folder: None,
        };
        Self {
            usable: entry.folders.rule_actions(&every),
            folders: entry.folders.rule_targets(),
            labels: entry.folders.are_labels(),
        }
    }

    pub fn has(&self, action: Action) -> bool {
        action.of(&self.usable)
    }

    /// Returns folder dropdown choices (`None` first, then each folder or label), marking
    /// the entry matching `chosen`.
    pub fn choices(&self, chosen: Option<FolderId>) -> Vec<(Option<FolderId>, Text, bool)> {
        let none = (None, Text::key("rule.action.no_folder"));
        let folders = self.folders.iter().cloned();
        let all = std::iter::once(none).chain(folders.map(|(id, name)| (Some(id), name)));
        all.map(|(folder, name)| (folder, name, folder == chosen))
            .collect()
    }

    /// Returns the field label for choosing a destination ("Move to" or "Apply label").
    pub fn folder_label(&self) -> Text {
        Text::key(match self.labels {
            true => "rule.action.label",
            false => "rule.action.move_to",
        })
    }

    /// Returns the display name for `folder`, "None" if unset, or a missing-folder label
    /// if the folder no longer exists.
    pub fn folder_name(&self, folder: Option<FolderId>) -> Text {
        match folder {
            None => Text::key("rule.action.no_folder"),
            Some(id) => self.named(id),
        }
    }

    fn named(&self, id: FolderId) -> Text {
        let found = self.folders.iter().find(|(folder, _)| *folder == id);
        found.map_or(Text::key("rule.folder_gone"), |(_, name)| name.clone())
    }

    /// Formats a move or label action for a single-line summary.
    fn folder_line(&self, id: FolderId) -> Text {
        let key = match self.labels {
            true => "rule.line.label",
            false => "rule.line.move_to",
        };
        Text::key(key).arg("folder", self.named(id))
    }
}

fn problem_text(problem: RuleProblem) -> Text {
    Text::key(match problem {
        RuleProblem::NoCriteria => "rule.problem.no_criteria",
        RuleProblem::NoWords => "rule.problem.no_words",
        RuleProblem::NoActions => "rule.problem.no_actions",
        RuleProblem::TwoDestinations => "rule.problem.two_destinations",
        RuleProblem::NoArchive => "rule.problem.no_archive",
        RuleProblem::NoJunk => "rule.problem.no_junk",
        RuleProblem::NoTrash => "rule.problem.no_trash",
        RuleProblem::BadFolder => "rule.problem.bad_folder",
        RuleProblem::ActionGone => "rule.problem.action_gone",
    })
}

/// Parses an optional size string into bytes via [`catmail_core::parse_size`].
fn parse_size(typed: &str) -> Result<Option<u64>, Text> {
    if typed.trim().is_empty() {
        return Ok(None);
    }
    let bad = || Text::key("rule.problem.bad_size").arg("size", typed.trim());
    catmail_core::parse_size(typed).map(Some).ok_or_else(bad)
}

/// Formats rule criteria as a single line, e.g. `From news@shop.example, Subject sale`.
pub fn criteria_line(criteria: &RuleCriteria) -> Text {
    let typed = [
        ("rule.line.from", &criteria.from),
        ("rule.line.to", &criteria.to),
        ("rule.line.subject", &criteria.subject),
        ("rule.line.has_words", &criteria.has_words),
        ("rule.line.not_words", &criteria.not_words),
    ];
    let typed = typed
        .into_iter()
        .filter(|(_, text)| !text.trim().is_empty())
        .map(|(key, text)| Text::key(key).arg("text", text.trim()));
    let attachment = criteria
        .has_attachment
        .then(|| Text::key("rule.line.has_attachment"));
    let size = |key, bytes: Option<u64>| Some(Text::key(key).arg("size", size_text(bytes?)));
    let sizes = [
        size("rule.line.larger_than", criteria.larger_than),
        size("rule.line.smaller_than", criteria.smaller_than),
    ];
    Text::list(typed.chain(attachment).chain(sizes.into_iter().flatten()))
}

/// Formats rule actions as a single line, e.g. `Skip the Inbox, Mark as read`.
fn actions_line(actions: &RuleActions, entry: Option<&AccountEntry>) -> Text {
    // Only build `Offers` when the rule references a target folder.
    let folder = actions.folder.map(|id| {
        let offers = entry.map(Offers::of).unwrap_or_default();
        offers.folder_line(id)
    });
    let on = Action::ALL
        .into_iter()
        .filter(|action| action.of(actions))
        .map(Action::label);
    Text::list(on.chain(folder))
}

/// Returns the rule's display title: its name, or its formatted criteria if unnamed.
pub fn title(rule: &Rule) -> Text {
    match rule.spec.name.trim() {
        "" => criteria_line(&rule.spec.criteria),
        name => name.into(),
    }
}

/// Formats the subtitle under a rule's title (actions and optional `last_hit` time), or
/// reports that the rule cannot run in its account.
pub fn rule_line(rule: &Rule, entry: Option<&AccountEntry>, last_hit: Option<Text>) -> Text {
    if cant_run(rule, entry) {
        return Text::key("settings.rules.cant_run");
    }
    let actions = actions_line(&rule.spec.actions, entry);
    match last_hit {
        Some(at) => Text::key("settings.rules.rule_line_hit")
            .arg("actions", actions)
            .arg("at", at),
        None => actions,
    }
}

/// Returns whether `rule` cannot run in `entry` ([`rule_line`] displays a warning).
pub fn cant_run(rule: &Rule, entry: Option<&AccountEntry>) -> bool {
    !entry.is_some_and(|e| e.folders.can_run(rule))
}

/// Formats the subtitle under a rule draft: its actions, proposer, and account.
/// Uses the actions rather than the agent-chosen name so the user reviews what it does.
pub fn draft_line(rule: &Rule, entry: Option<&AccountEntry>) -> Text {
    Text::key("settings.rules.draft_line")
        .arg("actions", actions_line(&rule.spec.actions, entry))
        .arg("by", proposer(rule))
        .arg("account", entry.map_or("", |e| e.account.email.as_str()))
}

fn proposer(rule: &Rule) -> &str {
    rule.proposed_by.as_deref().unwrap_or_default()
}

/// Iterates over active rules in execution order.
pub fn active(rules: &[Rule]) -> impl Iterator<Item = &Rule> {
    rules.iter().filter(|r| r.state == RuleState::Active)
}

/// Iterates over draft rules awaiting user review.
pub fn drafts(rules: &[Rule]) -> impl Iterator<Item = &Rule> {
    rules.iter().filter(|r| r.state == RuleState::Draft)
}

/// Computes the new 0-based index among its account's active rules when moving `rule` one
/// step up (`up = true`) or down (`up = false`) for `move_rule`, or `None` if already at
/// that boundary.
pub fn moved(rules: &[Rule], rule: RuleId, up: bool) -> Option<usize> {
    let account = rules.iter().find(|r| r.id == rule)?.account_id;
    let mut own = active(rules).filter(|r| r.account_id == account);
    let (at, _) = own.by_ref().enumerate().find(|(_, r)| r.id == rule)?;
    match up {
        true => at.checked_sub(1),
        false => own.next().map(|_| at + 1),
    }
}

/// Review state for a proposed draft rule: its proposer and the rule it would replace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    by: String,
    proposed: RuleSpec,
    replaces: Option<Rule>,
}

impl Review {
    /// Builds a review summary for draft `rule` against existing `rules`.
    pub fn of(rule: &Rule, rules: &[Rule]) -> Self {
        Self {
            by: proposer(rule).to_owned(),
            proposed: rule.spec.clone(),
            replaces: rule
                .replaces
                .and_then(|id| rules.iter().find(|r| r.id == id).cloned()),
        }
    }

    /// Returns the review dialog heading showing who proposed the rule and what it modifies.
    pub fn heading(&self) -> Text {
        match &self.replaces {
            Some(old) => Text::key("rule.review.changes")
                .arg("by", &self.by)
                .arg("rule", title(old)),
            None => Text::key("rule.review.proposed").arg("by", &self.by),
        }
    }

    /// Returns the previous value of `field` if this draft replaces a rule and alters it.
    pub fn was(&self, field: Field) -> Option<Text> {
        let old = RuleForm::of(&self.replaces.as_ref()?.spec);
        let old = old.text(field);
        (old != RuleForm::of(&self.proposed).text(field)).then(|| match old {
            "" => Text::key("rule.review.was_empty"),
            old => Text::key("rule.review.was").arg("text", old),
        })
    }

    /// Returns whether this draft toggles `check` relative to the rule it replaces.
    pub fn changes(&self, check: Check) -> bool {
        let checked = |spec| RuleForm::of(spec).checked(check);
        let old = self.replaces.as_ref().map(|r| &r.spec);
        old.is_some_and(|old| checked(old) != checked(&self.proposed))
    }

    pub fn changes_folder(&self) -> bool {
        let old = self.replaces.as_ref().map(|r| &r.spec.actions);
        old.is_some_and(|old| old.folder != self.proposed.actions.folder)
    }

    /// Returns `Some(spec)` if the user edited the proposal before activating it, or
    /// `None` if it matches the original proposal.
    pub fn edited(&self, spec: RuleSpec) -> Option<RuleSpec> {
        (spec != self.proposed).then_some(spec)
    }
}

/// Formats the preview match count for an account's INBOX.
pub fn matches(total: u32) -> Text {
    match total {
        0 => Text::key("rule.preview.none"),
        1 => Text::key("rule.preview.one"),
        n => Text::key("rule.preview.many").arg("count", n),
    }
}

/// Formats a preview match row with sender and subject.
pub fn preview_line(message: &MessageSummary) -> Text {
    Text::key("rule.preview.line")
        .arg("sender", format::sender(&message.from))
        .arg("subject", format::subject(message.subject.as_deref()))
}

/// Formats how many messages in INBOX matched after applying a rule.
pub fn applied(messages: u32) -> Text {
    match messages {
        0 => Text::key("rule.applied.none"),
        1 => Text::key("rule.applied.one"),
        n => Text::key("rule.applied.many").arg("count", n),
    }
}

pub fn delete_rule(rule: &Rule) -> Confirm {
    Confirm {
        title: Text::key("settings.rules.delete_title").arg("rule", title(rule)),
        description: Text::key("settings.rules.delete_desc"),
        action: Text::key("common.delete"),
    }
}

/// Builds a confirmation prompt to block `message`'s senders and move the message to Junk.
/// Returns `None` if the message has no sender address.
pub fn block_sender(message: &MessageSummary) -> Option<Confirm> {
    if message.from.is_empty() {
        return None;
    }
    let senders = Text::list(message.from.iter().map(|a| &a.email));
    Some(Confirm {
        title: Text::key("rule.block.title").arg("sender", senders),
        description: Text::key("rule.block.desc"),
        action: Text::key("rule.block.action"),
    })
}

/// Returns the block-list patterns that match any address in `from`.
/// Used both to show the blocked banner in the reader and to unblock those entries.
pub fn blocking(blocked: &[BlockedSender], from: &[Address]) -> Vec<String> {
    blocked
        .iter()
        .filter(|entry| from.iter().any(|a| entry.blocks(&a.email)))
        .map(|entry| entry.address.clone())
        .collect()
}

/// Formats the reader banner explaining which block-list `entries` match the message.
/// Distinguishes a single sender, a single `@domain` entry, and multiple entries.
pub fn blocked_line(entries: &[String]) -> Text {
    match entries {
        [one] => match one.strip_prefix('@') {
            Some(domain) => Text::key("reader.domain_blocked").arg("domain", domain),
            None => Text::key("reader.sender_blocked"),
        },
        several => {
            let listed = Text::list(several.iter().map(String::as_str));
            Text::key("reader.several_blocked").arg("entries", listed)
        }
    }
}

/// Checks whether draft `id` changed or vanished since `revision` was opened in the
/// review dialog. Returns `None` if unchanged, `Some(Some(rule))` if updated, or
/// `Some(None)` if removed.
pub fn draft_moved_on(rules: &[Rule], id: RuleId, revision: u32) -> Option<Option<&Rule>> {
    match drafts(rules).find(|r| r.id == id) {
        Some(now) if now.revision > revision => Some(Some(now)),
        Some(_) => None,
        None => Some(None),
    }
}

/// Tracks which rule drafts the window has already announced so each new proposal
/// triggers a toast at most once. Drafts present at startup stay quietly in Settings.
#[derive(Debug, Default)]
pub struct Proposals {
    known: Option<HashSet<RuleId>>,
}

impl Proposals {
    /// Returns toast notifications for drafts introduced since the last check.
    /// Uses the proposer name rather than the rule name (see [`draft_line`]).
    pub fn news(&mut self, rules: &[Rule]) -> Vec<(RuleId, Text)> {
        let now: HashSet<RuleId> = drafts(rules).map(|r| r.id).collect();
        let news = match &self.known {
            Some(known) => drafts(rules)
                .filter(|r| !known.contains(&r.id))
                .map(|r| {
                    let said = Text::key("rule.review.toast").arg("by", proposer(r));
                    (r.id, said)
                })
                .collect(),
            None => Vec::new(),
        };
        self.known = Some(now);
        news
    }
}

/// Counts draft rules awaiting user review.
pub fn waiting(rules: &[Rule]) -> usize {
    drafts(rules).count()
}

#[cfg(test)]
mod tests {
    use catmail_core::AccountId;

    use super::*;
    use crate::fixtures::{self, folder, gmail, gmail_folder, standard};

    const MB: u64 = 1 << 20;

    fn rule(id: i64, account: i64, spec: RuleSpec) -> Rule {
        Rule {
            id: RuleId(id),
            account_id: AccountId(account),
            state: RuleState::Active,
            spec,
            enabled: true,
            folder_lost: false,
            proposed_by: None,
            replaces: None,
            revision: 0,
            hits: 0,
            last_hit_at: None,
        }
    }

    fn draft(id: i64, by: &str, spec: RuleSpec, replaces: Option<i64>) -> Rule {
        Rule {
            state: RuleState::Draft,
            proposed_by: Some(by.into()),
            replaces: replaces.map(RuleId),
            ..rule(id, 1, spec)
        }
    }

    /// Builds an [`Offers`] stub with only the `labels` flag set.
    fn offering(labels: bool) -> Offers {
        Offers {
            labels,
            ..Offers::default()
        }
    }

    fn from_shop() -> RuleForm {
        let mut form = RuleForm::default();
        form.type_in(Field::From, " news@shop.example ".into());
        form
    }

    fn on(form: &RuleForm) -> Vec<Action> {
        Action::ALL.into_iter().filter(|a| form.does(*a)).collect()
    }

    #[test]
    fn mail_goes_to_one_place_as_it_is_chosen() {
        let mut form = from_shop();
        form.set(Action::MarkRead, true, &offering(false));
        form.set(Action::Archive, true, &offering(false));
        form.move_to(Some(FolderId(15)), &offering(false));
        // On a standard account, setting a folder replaces Archive.
        assert_eq!(on(&form), [Action::MarkRead]);
        assert_eq!(form.moves_to(), Some(FolderId(15)));
        form.set(Action::Trash, true, &offering(false));
        assert_eq!(on(&form), [Action::MarkRead, Action::Trash]);
        assert_eq!(form.moves_to(), None);
        form.set(Action::Junk, true, &offering(false));
        assert_eq!(on(&form), [Action::MarkRead, Action::Junk]);
        form.set(Action::Archive, true, &offering(false));
        assert_eq!(on(&form), [Action::Archive, Action::MarkRead]);

        // On Gmail, applying a label pairs with Archive, but Junk clears the label.
        form.move_to(Some(FolderId(5)), &offering(true));
        assert_eq!(on(&form), [Action::Archive, Action::MarkRead]);
        form.set(Action::Archive, true, &offering(true));
        assert_eq!(form.moves_to(), Some(FolderId(5)));
        form.set(Action::Junk, true, &offering(true));
        assert_eq!(form.moves_to(), None);
        form.set(Action::Junk, false, &offering(true));
        assert_eq!(on(&form), [Action::MarkRead]);
    }

    #[test]
    fn a_form_is_the_rule_it_was_made_of() {
        let spec = RuleSpec {
            name: "Receipts".into(),
            criteria: RuleCriteria {
                from: "shop, store".into(),
                subject: "receipt".into(),
                has_attachment: true,
                larger_than: Some(1500),
                smaller_than: Some(5 * MB),
                ..RuleCriteria::default()
            },
            actions: RuleActions {
                folder: Some(FolderId(13)),
                mark_read: true,
                ..RuleActions::default()
            },
        };
        let form = RuleForm::of(&spec);
        assert_eq!(form.text(Field::LargerThan), "1500 B");
        assert_eq!(form.text(Field::SmallerThan), "5 MB");
        assert_eq!(form.spec(&standard(1)), Ok(spec));
    }

    #[test]
    fn a_size_is_typed_or_left_out() {
        assert_eq!(parse_size(" "), Ok(None));
        assert_eq!(parse_size(" 5 "), Ok(Some(5 * MB)));
        assert!(parse_size("big").is_err());
    }

    #[test]
    fn a_rule_that_cant_be_saved_says_why() {
        let account = standard(1);
        let problem = |form: &RuleForm| form.spec(&account).unwrap_err().sketch();
        let mut form = RuleForm::default();
        assert_eq!(problem(&form), "[rule.problem.no_criteria]");
        // Incomplete criteria also return `None` for preview counting.
        assert_eq!(form.criteria(), None);
        form.type_in(Field::Subject, "$$$".into());
        assert_eq!(problem(&form), "[rule.problem.no_words]");
        assert_eq!(form.criteria(), None);
        form.type_in(Field::Subject, "sale".into());
        assert_eq!(problem(&form), "[rule.problem.no_actions]");
        assert!(form.criteria().is_some());
        form.set(Action::Flag, true, &offering(false));
        form.type_in(Field::LargerThan, "huge".into());
        assert_eq!(problem(&form), "[rule.problem.bad_size]");
        assert_eq!(form.criteria(), None);
        form.type_in(Field::LargerThan, String::new());
        // The fixture account has no Junk folder.
        form.set(Action::Junk, true, &offering(false));
        assert_eq!(problem(&form), "[rule.problem.no_junk]");
    }

    #[test]
    fn an_account_offers_what_it_has_folders_for() {
        let offers = Offers::of(&standard(1));
        assert!(offers.has(Action::Archive) && offers.has(Action::Trash));
        assert!(!offers.has(Action::Junk));
        // Excludes INBOX and Trash; Sent and Archive remain selectable targets.
        let ids: Vec<_> = offers.folders.iter().map(|(id, _)| id.0).collect();
        assert_eq!(ids, [12, 13]);
        assert_eq!(offers.folder_label().sketch(), "[rule.action.move_to]");
        assert_eq!(
            offers.folder_name(Some(FolderId(99))).sketch(),
            "[rule.folder_gone]"
        );

        let folders = vec![
            gmail_folder(1, 2, "All Mail"),
            gmail_folder(2, 2, "INBOX"),
            gmail_folder(3, 2, "Receipts"),
        ];
        let offers = Offers::of(&gmail(2, folders));
        assert_eq!(offers.folder_label().sketch(), "[rule.action.label]");
        let ids: Vec<_> = offers.folders.iter().map(|(id, _)| id.0).collect();
        assert_eq!(ids, [3]);
        // Until All Mail syncs, the engine treats a Gmail account as standard IMAP, so
        // selecting a folder clears Archive to match engine validation.
        let unsynced = Offers::of(&gmail(2, vec![gmail_folder(2, 2, "INBOX")]));
        assert_eq!(unsynced.folder_label().sketch(), "[rule.action.move_to]");
        let mut form = from_shop();
        form.set(Action::Archive, true, &unsynced);
        form.move_to(Some(FolderId(3)), &unsynced);
        assert_eq!((on(&form), form.moves_to()), (vec![], Some(FolderId(3))));

        // Unsupported actions stay disabled unless already active, allowing unchecking.
        let (junk, no_junk) = (Check::Does(Action::Junk), Offers::of(&standard(1)));
        let mut form = from_shop();
        assert!(!form.offered(junk, &no_junk));
        assert!(form.offered(Check::Does(Action::Trash), &no_junk));
        form.set(Action::Junk, true, &no_junk);
        assert!(form.offered(junk, &no_junk));
        form.check(junk, false, &no_junk);
        assert!(!form.offered(junk, &no_junk));

        // Switching accounts drops the previous folder and unsupported actions.
        let mut form = from_shop();
        form.set(Action::Archive, true, &offering(false));
        form.move_to(Some(FolderId(13)), &offering(true));
        let no_archive = fixtures::account(3, vec![folder(31, 3, "INBOX")]);
        form.for_account(&no_archive);
        assert_eq!((on(&form), form.moves_to()), (vec![], None));
    }

    #[test]
    fn rules_read_in_a_line() {
        let account = standard(1);
        let criteria = RuleCriteria {
            from: "news@shop.example".into(),
            has_attachment: true,
            larger_than: Some(2 * MB),
            ..RuleCriteria::default()
        };
        assert_eq!(
            criteria_line(&criteria).sketch(),
            "[rule.line.from], [rule.line.has_attachment], [rule.line.larger_than]"
        );
        let actions = RuleActions {
            mark_read: true,
            folder: Some(FolderId(13)),
            ..RuleActions::default()
        };
        assert_eq!(
            actions_line(&actions, Some(&account)).sketch(),
            "[rule.action.mark_read], [rule.line.move_to]"
        );
        let spec = RuleSpec {
            name: " ".into(),
            criteria,
            actions,
        };
        let mut listed = rule(1, 1, spec);
        // Unnamed rules fall back to their formatted criteria.
        assert_eq!(
            title(&listed).sketch(),
            criteria_line(&listed.spec.criteria).sketch()
        );
        assert_eq!(
            rule_line(&listed, Some(&account), Some("today".into())).sketch(),
            "[settings.rules.rule_line_hit]"
        );
        listed.spec.name = "Shop".into();
        assert_eq!(title(&listed), "Shop");
        // Rules with missing folders or unloaded accounts report that they cannot run.
        listed.folder_lost = true;
        assert!(cant_run(&listed, Some(&account)));
        assert_eq!(
            rule_line(&listed, Some(&account), None).sketch(),
            "[settings.rules.cant_run]"
        );
    }

    #[test]
    fn a_rule_moves_among_its_accounts_rules() {
        let spec = RuleSpec::default;
        let rules = [
            rule(1, 1, spec()),
            rule(2, 2, spec()),
            rule(3, 1, spec()),
            draft(4, "claude", spec(), None),
            rule(5, 1, spec()),
        ];
        assert_eq!(moved(&rules, RuleId(3), true), Some(0));
        assert_eq!(moved(&rules, RuleId(3), false), Some(2));
        assert_eq!(moved(&rules, RuleId(1), true), None);
        assert_eq!(moved(&rules, RuleId(5), false), None);
        assert_eq!(moved(&rules, RuleId(2), false), None);
        assert_eq!(moved(&rules, RuleId(9), true), None);
        let listed = (active(&rules).count(), drafts(&rules).count());
        assert_eq!((listed, waiting(&rules)), ((4, 1), 1));
    }

    #[test]
    fn a_review_shows_what_a_draft_changes() {
        let old = RuleSpec {
            name: "Newsletters".into(),
            criteria: RuleCriteria {
                from: "news@shop.example".into(),
                ..RuleCriteria::default()
            },
            actions: RuleActions {
                archive: true,
                ..RuleActions::default()
            },
        };
        let mut new = old.clone();
        new.criteria.from = "bank.example".into();
        new.criteria.subject = "statement".into();
        new.criteria.larger_than = Some(5 << 20);
        (new.actions.archive, new.actions.trash) = (false, true);
        let rules = [rule(1, 1, old), draft(2, "claude", new.clone(), Some(1))];
        let review = Review::of(&rules[1], &rules);
        assert_eq!(review.heading().sketch(), "[rule.review.changes]");
        assert_eq!(
            review.was(Field::From).map(|t| t.sketch()).as_deref(),
            Some("[rule.review.was]")
        );
        assert_eq!(
            review.was(Field::Subject).map(|t| t.sketch()).as_deref(),
            Some("[rule.review.was_empty]")
        );
        assert_eq!(review.was(Field::To), None);
        // Size threshold changes also report the previous threshold.
        assert!(review.was(Field::LargerThan).is_some());
        assert_eq!(review.was(Field::SmallerThan), None);
        let changes = |action| review.changes(Check::Does(action));
        assert!(changes(Action::Archive) && changes(Action::Trash));
        assert!(!changes(Action::MarkRead));
        assert!(!review.changes(Check::HasAttachment) && !review.changes_folder());
        // Distinguishes activating as-proposed from user-edited rules.
        assert_eq!(review.edited(new.clone()), None);
        let mut edited = new;
        edited.actions.mark_read = true;
        assert_eq!(review.edited(edited.clone()), Some(edited));

        // Detects when the underlying draft updates or disappears during review.
        let mut later = rules.to_vec();
        later[1].revision += 1;
        let shown = rules[1].revision;
        let moved = |rules: &[Rule]| {
            draft_moved_on(rules, RuleId(2), shown).map(|r| r.map(|r| r.revision - shown))
        };
        assert_eq!(moved(&rules), None);
        assert_eq!(moved(&later), Some(Some(1)));
        assert_eq!(moved(&rules[..1]), Some(None));

        // New rule proposals have no previous values to diff against.
        let fresh = draft(3, "claude", RuleSpec::default(), None);
        let review = Review::of(&fresh, &rules);
        assert_eq!(review.heading().sketch(), "[rule.review.proposed]");
        assert_eq!(review.was(Field::From), None);
        assert!(!review.changes(Check::Does(Action::Trash)));
    }

    #[test]
    fn each_draft_is_told_about_once() {
        let spec = RuleSpec::default;
        let mut proposals = Proposals::default();
        let there = [draft(1, "claude", spec(), None)];
        // Drafts present at startup do not trigger toast notifications.
        assert!(proposals.news(&there).is_empty());
        let more = [
            draft(1, "claude", spec(), None),
            rule(2, 1, spec()),
            draft(3, "codex", spec(), None),
        ];
        let news: Vec<_> = proposals.news(&more);
        let news: Vec<_> = news
            .iter()
            .map(|(id, said)| (id.0, said.sketch()))
            .collect();
        assert_eq!(news, [(3, "[rule.review.toast]".to_owned())]);
        assert!(proposals.news(&more).is_empty());
        // Updating an existing draft's revision does not re-notify.
        let mut changed = more.clone();
        changed[2].revision = 4;
        assert!(proposals.news(&changed).is_empty());
    }

    #[test]
    fn blocked_senders_of_a_message() {
        let entry = |address: &str| BlockedSender {
            address: address.into(),
            blocked_at: 0,
        };
        let blocked = [
            entry("spam@example.com"),
            entry("@ads.example"),
            entry("other@example.com"),
        ];
        let from = |emails: &[&str]| -> Vec<Address> {
            emails
                .iter()
                .map(|email| Address {
                    name: None,
                    email: (*email).into(),
                })
                .collect()
        };
        assert_eq!(
            blocking(&blocked, &from(&["Spam@Example.com", "x@ads.example"])),
            ["spam@example.com", "@ads.example"]
        );
        assert!(blocking(&blocked, &from(&["bob@example.com"])).is_empty());
        // A domain entry names the blocked domain; multiple entries list all matches.
        let line = |entries: &[&str]| {
            let entries: Vec<String> = entries.iter().map(|e| (*e).to_owned()).collect();
            blocked_line(&entries).sketch()
        };
        assert_eq!(line(&["spam@example.com"]), "[reader.sender_blocked]");
        assert_eq!(line(&["@ads.example"]), "[reader.domain_blocked]");
        // Multiple matching entries (including multiple domains) list every entry.
        assert_eq!(
            line(&["@ads.example", "@spam.example"]),
            "[reader.several_blocked]"
        );
        assert_eq!(
            line(&["x@ads.example", "@ads.example"]),
            "[reader.several_blocked]"
        );

        let mut message = fixtures::message(1, 1, 11);
        assert_eq!(block_sender(&message), None);
        message.from = from(&["spam@example.com"]);
        let confirm = block_sender(&message).unwrap();
        assert_eq!(confirm.title.sketch(), "[rule.block.title]");
        assert_eq!(
            RuleForm::like(&message).text(Field::From),
            "spam@example.com"
        );
    }

    #[test]
    fn a_search_becomes_a_rules_conditions() {
        let form = RuleForm::from_search("from:alice invoice");
        assert_eq!(form.text(Field::From), "alice");
        assert_eq!(form.text(Field::HasWords), "invoice");
    }
}
