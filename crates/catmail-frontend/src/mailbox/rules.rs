//! The rules that sort arriving mail, without their widgets: a rule as its form holds
//! it, what the account lets it do, how a rule reads in a line, what a draft an AI agent proposed changes, the
//! drafts not told about yet, and what blocking a sender asks. The rules themselves are
//! the engine's (`docs/architecture/rules.md`).

use std::collections::HashSet;

use catmail_core::{
    Address, BlockedSender, FolderId, MessageSummary, Rule, RuleActions, RuleCriteria, RuleId,
    RuleProblem, RuleSpec, RuleState,
};

use crate::confirm::Confirm;
use crate::format;
use crate::i18n::Text;
use crate::mailbox::AccountEntry;

/// A rule's action that is on or off; the folder to move to is chosen apart
/// ([`RuleForm::move_to`]).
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

    /// Whether it takes the mail where it is hard to find again: a draft that does is
    /// shown so.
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

/// A condition of a rule that is typed.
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

/// A box of the form: the one condition that isn't typed, or something the rule does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    HasAttachment,
    Does(Action),
}

/// A rule as its dialog holds it: the conditions as typed, the sizes with their unit.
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

    /// A new rule for mail like `message`: from its sender.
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

    /// A new rule for what a search typed as `text` finds.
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

    /// Checks the box or clears it. Mail goes to one place: an action that says where
    /// turns off the others that do (on an account whose folders are labels, Gmail, a
    /// label goes with archiving).
    pub fn check(&mut self, check: Check, on: bool, offers: &Offers) {
        match check {
            Check::HasAttachment => self.has_attachment = on,
            Check::Does(action) => self.set(action, on, offers),
        }
    }

    /// Whether the box can be changed: an action the account has no folder for can't be
    /// chosen, but one the rule has can be cleared, or the rule could never be saved.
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
        let labels = offers.labels;
        if on {
            match action {
                Action::Archive => {
                    (self.actions.junk, self.actions.trash) = (false, false);
                    if !labels {
                        self.actions.folder = None;
                    }
                }
                Action::Junk | Action::Trash => {
                    self.actions.archive = false;
                    self.actions.folder = None;
                    (self.actions.junk, self.actions.trash) = (false, false);
                }
                Action::MarkRead | Action::Flag => {}
            }
        }
        *action.slot(&mut self.actions) = on;
    }

    /// Moves the mail to `folder` (on Gmail, adds that label), or with `None` doesn't;
    /// as [`check`](Self::check), instead of where else it went.
    pub fn move_to(&mut self, folder: Option<FolderId>, offers: &Offers) {
        let labels = offers.labels;
        if folder.is_some() {
            (self.actions.junk, self.actions.trash) = (false, false);
            if !labels {
                self.actions.archive = false;
            }
        }
        self.actions.folder = folder;
    }

    /// For another account: without the folder, which was the other's, and without what
    /// this one has no folder for.
    pub fn for_account(&mut self, entry: &AccountEntry) {
        self.actions.folder = None;
        self.actions = entry.folders.rule_actions(&self.actions);
    }

    /// The conditions as typed, if the sizes read as sizes.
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

    /// The conditions, once they take some mail and not all of it: what a preview
    /// counts. `None` while they are being typed.
    pub fn criteria(&self) -> Option<RuleCriteria> {
        let criteria = self.typed_criteria().ok()?;
        criteria.check().is_ok().then_some(criteria)
    }

    /// The rule to save for the account, or why it can't be.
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

/// What the account lets a rule do: the actions it has a folder for, and where a rule
/// may move mail.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Offers {
    usable: RuleActions,
    /// The folders a rule may move mail to, or on Gmail the labels it may add.
    folders: Vec<(FolderId, Text)>,
    /// The account's folders are Gmail's labels: a rule adds one rather than move to it.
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
            labels: entry.has_labels(),
        }
    }

    pub fn has(&self, action: Action) -> bool {
        action.of(&self.usable)
    }

    /// What the choice of a folder offers: none, then each folder a rule may move mail
    /// to (on Gmail, each label it may add), by name; and whether it is `chosen`.
    pub fn choices(&self, chosen: Option<FolderId>) -> Vec<(Option<FolderId>, Text, bool)> {
        let none = (None, Text::key("rule.action.no_folder"));
        let folders = self.folders.iter().cloned();
        let all = std::iter::once(none).chain(folders.map(|(id, name)| (Some(id), name)));
        all.map(|(folder, name)| (folder, name, folder == chosen))
            .collect()
    }

    /// What the choice of a folder is called: moving to one, or adding a label.
    pub fn folder_label(&self) -> Text {
        Text::key(match self.labels {
            true => "rule.action.label",
            false => "rule.action.move_to",
        })
    }

    /// The folder chosen, by name; "None" without one, and that it is gone for one the
    /// account no longer has.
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

    /// Moving to the folder `id`, or adding that label, in a rule's line.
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

const KB: u64 = 1 << 10;
const MB: u64 = 1 << 20;
const GB: u64 = 1 << 30;

/// A size as its field shows it, in the largest unit that says it exactly: what
/// [`parse_size`] reads back as the same.
fn size_text(bytes: u64) -> String {
    match bytes {
        n if n >= GB && n % GB == 0 => format!("{} GB", n / GB),
        n if n >= MB && n % MB == 0 => format!("{} MB", n / MB),
        n if n >= KB && n % KB == 0 => format!("{} KB", n / KB),
        n => format!("{n} B"),
    }
}

/// The size typed, in bytes: a number, in megabytes unless a unit follows (`500 KB`,
/// `2 GB`, `1500 B`). `None` for nothing typed.
fn parse_size(typed: &str) -> Result<Option<u64>, Text> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Ok(None);
    }
    let bad = || Text::key("rule.problem.bad_size").arg("size", typed);
    let digits = typed.len() - typed.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let (number, unit) = typed.split_at(digits);
    let unit = match unit.trim().to_ascii_uppercase().as_str() {
        "B" | "BYTES" => 1,
        "K" | "KB" => KB,
        "" | "M" | "MB" => MB,
        "G" | "GB" => GB,
        _ => return Err(bad()),
    };
    let number: u64 = number.parse().map_err(|_| bad())?;
    number.checked_mul(unit).map(Some).ok_or_else(bad)
}

/// The conditions in a line: `From news@shop.example · Subject sale`.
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

/// What the rule does in a line, the folder by its name in the account: `Skip the
/// Inbox, Mark as read`.
fn actions_line(actions: &RuleActions, entry: Option<&AccountEntry>) -> Text {
    // The account's folders are read only for a rule that names one.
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

/// What a rule is listed as: its name, or without one its conditions.
pub fn title(rule: &Rule) -> Text {
    match rule.spec.name.trim() {
        "" => criteria_line(&rule.spec.criteria),
        name => name.into(),
    }
}

/// Under a rule's title: what it does and when it last took a message (`last_hit`, the
/// time as shown), or that it can't run in its account as it is.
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

/// Whether the rule can't run as it is ([`rule_line`] says so): shown with a warning.
pub fn cant_run(rule: &Rule, entry: Option<&AccountEntry>) -> bool {
    !entry.is_some_and(|e| e.folders.can_run(rule))
}

/// Under a draft's conditions: what it would do, and who proposed it for which account.
/// Not its name, which the agent wrote: the review goes by what the rule does.
pub fn draft_line(rule: &Rule, entry: Option<&AccountEntry>) -> Text {
    Text::key("settings.rules.draft_line")
        .arg("actions", actions_line(&rule.spec.actions, entry))
        .arg("by", proposer(rule))
        .arg("account", entry.map_or("", |e| e.account.email.as_str()))
}

fn proposer(rule: &Rule) -> &str {
    rule.proposed_by.as_deref().unwrap_or_default()
}

/// The active rules, in the order they run.
pub fn active(rules: &[Rule]) -> impl Iterator<Item = &Rule> {
    rules.iter().filter(|r| r.state == RuleState::Active)
}

/// The drafts waiting for the user.
pub fn drafts(rules: &[Rule]) -> impl Iterator<Item = &Rule> {
    rules.iter().filter(|r| r.state == RuleState::Draft)
}

/// The account's active rules with `rule` one place earlier (`up`) or later, for
/// `reorder_rules`; `None` if it is at that end already.
pub fn moved(rules: &[Rule], rule: RuleId, up: bool) -> Option<Vec<RuleId>> {
    let account = rules.iter().find(|r| r.id == rule)?.account_id;
    let own = active(rules).filter(|r| r.account_id == account);
    let mut order: Vec<RuleId> = own.map(|r| r.id).collect();
    let at = order.iter().position(|&id| id == rule)?;
    let to = match up {
        true => at.checked_sub(1)?,
        false => Some(at + 1).filter(|&to| to < order.len())?,
    };
    order.swap(at, to);
    Some(order)
}

/// A draft under review: who proposed it, and the rule it would replace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    by: String,
    proposed: RuleSpec,
    replaces: Option<Rule>,
}

impl Review {
    /// Of the draft `rule`, among `rules`.
    pub fn of(rule: &Rule, rules: &[Rule]) -> Self {
        Self {
            by: proposer(rule).to_owned(),
            proposed: rule.spec.clone(),
            replaces: rule
                .replaces
                .and_then(|id| rules.iter().find(|r| r.id == id).cloned()),
        }
    }

    /// Over the form: who proposed the rule, and which one it changes.
    pub fn heading(&self) -> Text {
        match &self.replaces {
            Some(old) => Text::key("rule.review.changes")
                .arg("by", &self.by)
                .arg("rule", title(old)),
            None => Text::key("rule.review.proposed").arg("by", &self.by),
        }
    }

    /// Under a field the draft changes: what the rule it replaces has there.
    pub fn was(&self, field: Field) -> Option<Text> {
        let old = RuleForm::of(&self.replaces.as_ref()?.spec);
        let old = old.text(field);
        (old != RuleForm::of(&self.proposed).text(field)).then(|| match old {
            "" => Text::key("rule.review.was_empty"),
            old => Text::key("rule.review.was").arg("text", old),
        })
    }

    /// Whether the draft checks or clears `check` in the rule it replaces.
    pub fn changes(&self, check: Check) -> bool {
        let checked = |spec| RuleForm::of(spec).checked(check);
        let old = self.replaces.as_ref().map(|r| &r.spec);
        old.is_some_and(|old| checked(old) != checked(&self.proposed))
    }

    pub fn changes_folder(&self) -> bool {
        let old = self.replaces.as_ref().map(|r| &r.spec.actions);
        old.is_some_and(|old| old.folder != self.proposed.actions.folder)
    }

    /// The rule as the user changed it, for `activate_rule`; `None` as it was proposed.
    pub fn edited(&self, spec: RuleSpec) -> Option<RuleSpec> {
        (spec != self.proposed).then_some(spec)
    }
}

/// How many messages in the account's INBOX the conditions take.
pub fn matches(total: u32) -> Text {
    match total {
        0 => Text::key("rule.preview.none"),
        1 => Text::key("rule.preview.one"),
        n => Text::key("rule.preview.many").arg("count", n),
    }
}

/// One of the messages a preview found, in a line: who sent it, and its subject.
pub fn preview_line(message: &MessageSummary) -> Text {
    Text::key("rule.preview.line")
        .arg("sender", format::sender(&message.from))
        .arg("subject", format::subject(message.subject.as_deref()))
}

/// After a rule was applied to the mail in INBOX: how many messages it took.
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

/// Blocking the senders of a message, asked first: it moves to Spam too. `None` without
/// a sender.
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

/// The entries of the block list that block mail `from` these: what the reader says is
/// blocked, and what unblocking takes off.
pub fn blocking(blocked: &[BlockedSender], from: &[Address]) -> Vec<String> {
    blocked
        .iter()
        .filter(|entry| from.iter().any(|a| entry.blocks(&a.email)))
        .map(|entry| entry.address.clone())
        .collect()
}

/// What the reader says over a message `entries` of the block list block, which
/// unblocking takes off: that its sender is blocked, with an entry for a domain that
/// everyone there is, and with several entries each of them, as the list has it.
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

/// The draft `id` as the window has it now, if it isn't the one shown at `revision` any
/// more: changed since (`Some`), or gone (`None`).
pub fn draft_moved_on(rules: &[Rule], id: RuleId, revision: u32) -> Option<Option<&Rule>> {
    match drafts(rules).find(|r| r.id == id) {
        Some(now) if now.revision > revision => Some(Some(now)),
        Some(_) => None,
        None => Some(None),
    }
}

/// The drafts the window told about, so that each is told about once: those there when
/// it opened wait in Settings, without a word.
#[derive(Debug, Default)]
pub struct Proposals {
    known: Option<HashSet<RuleId>>,
}

impl Proposals {
    /// The rules were read: what to say of each draft that is new since the last read.
    /// Not its name: see [`draft_line`].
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

/// How many drafts wait for the user.
pub fn waiting(rules: &[Rule]) -> usize {
    drafts(rules).count()
}

#[cfg(test)]
mod tests {
    use catmail_core::AccountId;

    use super::*;
    use crate::fixtures::{self, folder, gmail, gmail_folder, standard};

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

    /// What an account offers whose folders are labels, or aren't.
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
        // To the folder instead of Archive, on a standard account.
        assert_eq!(on(&form), [Action::MarkRead]);
        assert_eq!(form.moves_to(), Some(FolderId(15)));
        form.set(Action::Trash, true, &offering(false));
        assert_eq!(on(&form), [Action::MarkRead, Action::Trash]);
        assert_eq!(form.moves_to(), None);
        form.set(Action::Junk, true, &offering(false));
        assert_eq!(on(&form), [Action::MarkRead, Action::Junk]);
        form.set(Action::Archive, true, &offering(false));
        assert_eq!(on(&form), [Action::Archive, Action::MarkRead]);

        // On Gmail a label goes with archiving, not with Spam.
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
    fn sizes_are_megabytes_unless_they_say() {
        for (typed, bytes) in [
            ("", None),
            ("5", Some(5 * MB)),
            (" 5 mb ", Some(5 * MB)),
            ("500KB", Some(500 * KB)),
            ("2 G", Some(2 * GB)),
            ("1500 bytes", Some(1500)),
        ] {
            assert_eq!(parse_size(typed), Ok(bytes), "{typed}");
        }
        for typed in ["big", "5 TB", "1.5 MB", "MB", "99999999999999999999"] {
            assert!(parse_size(typed).is_err(), "{typed}");
        }
        for bytes in [0, 1, 1023, KB, 1500, MB, 3 * MB + 1, 7 * GB] {
            assert_eq!(parse_size(&size_text(bytes)), Ok(Some(bytes)), "{bytes}");
        }
    }

    #[test]
    fn a_rule_that_cant_be_saved_says_why() {
        let account = standard(1);
        let problem = |form: &RuleForm| form.spec(&account).unwrap_err().sketch();
        let mut form = RuleForm::default();
        assert_eq!(problem(&form), "[rule.problem.no_criteria]");
        // Nothing to count yet either.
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
        // The fixture's account has no Spam folder.
        form.set(Action::Junk, true, &offering(false));
        assert_eq!(problem(&form), "[rule.problem.no_junk]");
    }

    #[test]
    fn an_account_offers_what_it_has_folders_for() {
        let offers = Offers::of(&standard(1));
        assert!(offers.has(Action::Archive) && offers.has(Action::Trash));
        assert!(!offers.has(Action::Junk));
        // Not INBOX or Trash; Sent and Archive are folders like any other here.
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

        // What the account can't do can't be chosen, but a rule that does it can stop.
        let (junk, no_junk) = (Check::Does(Action::Junk), Offers::of(&standard(1)));
        let mut form = from_shop();
        assert!(!form.offered(junk, &no_junk));
        assert!(form.offered(Check::Does(Action::Trash), &no_junk));
        form.set(Action::Junk, true, &no_junk);
        assert!(form.offered(junk, &no_junk));
        form.check(junk, false, &no_junk);
        assert!(!form.offered(junk, &no_junk));

        // Chosen for another account, a rule keeps only what that one can do.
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
        // Without a name, by its conditions.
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
        // Its folder deleted, or its account not read yet: it can't run.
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
        let ids = |order: Option<Vec<RuleId>>| order.map(|o| o.iter().map(|id| id.0).collect());
        assert_eq!(ids(moved(&rules, RuleId(3), true)), Some(vec![3, 1, 5]));
        assert_eq!(ids(moved(&rules, RuleId(3), false)), Some(vec![1, 5, 3]));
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
        // A size the draft sets or changes takes more mail, or less: shown too.
        assert!(review.was(Field::LargerThan).is_some());
        assert_eq!(review.was(Field::SmallerThan), None);
        let changes = |action| review.changes(Check::Does(action));
        assert!(changes(Action::Archive) && changes(Action::Trash));
        assert!(!changes(Action::MarkRead));
        assert!(!review.changes(Check::HasAttachment) && !review.changes_folder());
        // Applied as proposed, or as the user changed it.
        assert_eq!(review.edited(new.clone()), None);
        let mut edited = new;
        edited.actions.mark_read = true;
        assert_eq!(review.edited(edited.clone()), Some(edited));

        // The draft as it is now, once it isn't the one shown.
        let mut later = rules.to_vec();
        later[1].revision += 1;
        let shown = rules[1].revision;
        let moved = |rules: &[Rule]| {
            draft_moved_on(rules, RuleId(2), shown).map(|r| r.map(|r| r.revision - shown))
        };
        assert_eq!(moved(&rules), None);
        assert_eq!(moved(&later), Some(Some(1)));
        assert_eq!(moved(&rules[..1]), Some(None));

        // A new rule changes nothing.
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
        // Those waiting when the window opened are in Settings.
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
        // Changed by its agent, it is the same draft.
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
        // A domain's entry says whom unblocking lets back in.
        let line = |entries: &[&str]| {
            let entries: Vec<String> = entries.iter().map(|e| (*e).to_owned()).collect();
            blocked_line(&entries).sketch()
        };
        assert_eq!(line(&["spam@example.com"]), "[reader.sender_blocked]");
        assert_eq!(line(&["@ads.example"]), "[reader.domain_blocked]");
        // Each of several, a second domain too: unblocking takes them all off.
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
