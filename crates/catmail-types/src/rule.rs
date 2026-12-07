//! Rules that sort arriving mail, and global blocked senders.
//!
//! Each rule belongs to one account and runs inside the transaction that stores new
//! INBOX mail (see `docs/architecture/rules.md`). Rules drafted by AI agents
//! ([`RuleState::Draft`]) never run until activated by the user.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::folder::{all_mail, inbox_label};
use crate::{
    AccountId, ChangeReport, Folder, FolderId, FolderKind, FolderRole, MessageSummary, MovePlan,
    ReplayCounts, special_folder,
};

/// Local identifier for a rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RuleId(pub i64);

impl fmt::Display for RuleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Maximum pending rule drafts per MCP token in an account, preventing one agent from
/// crowding out user-reviewable drafts or exhausting another token's quota.
pub const MAX_RULE_DRAFTS: usize = 20;

/// Conditions a message must match; every non-empty field must match.
///
/// `from` and `to` accept comma-separated alternatives, any of which can match (each
/// parsed like a search `from:` term). `subject`, `has_words`, and `not_words` use search
/// terms (see [`SearchQuery`](crate::SearchQuery)): all `has_words` terms must match and
/// no `not_words` terms may appear in the subject, addresses, or body. Missing bodies are
/// fetched from the server before rules run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuleCriteria {
    pub from: String,
    pub to: String,
    pub subject: String,
    pub has_words: String,
    pub not_words: String,
    pub has_attachment: bool,
    /// Message size threshold in bytes (`RFC822.SIZE`).
    pub larger_than: Option<u64>,
    pub smaller_than: Option<u64>,
}

impl RuleCriteria {
    /// Returns `true` if no effective criterion is set (a rule requires at least one).
    /// Text fields use [`SearchTerm::parse`](crate::SearchTerm::parse), so `subject:`
    /// alone does not count.
    pub fn is_empty(&self) -> bool {
        ![
            &self.from,
            &self.to,
            &self.subject,
            &self.has_words,
            &self.not_words,
        ]
        .into_iter()
        .any(|s| has_terms(s))
            && !self.has_attachment
            && self.larger_than.is_none()
            && self.smaller_than.is_none()
    }

    /// Validates that at least one criterion is set and every non-empty text field parses
    /// into words (rejecting empty field prefixes like `subject:` or punctuation like
    /// `$$$` that matching would ignore).
    pub fn check(&self) -> Result<(), RuleProblem> {
        let alternatives = [&self.from, &self.to]
            .into_iter()
            .flat_map(|list| Self::alternatives(list));
        let texts = [&self.subject, &self.has_words, &self.not_words]
            .into_iter()
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty());
        if alternatives.chain(texts).any(|s| !has_terms(s)) {
            return Err(RuleProblem::NoWords);
        }
        match self.is_empty() {
            true => Err(RuleProblem::NoCriteria),
            false => Ok(()),
        }
    }

    /// Returns non-empty comma-separated alternatives from `from` or `to`.
    pub fn alternatives(list: &str) -> impl Iterator<Item = &str> {
        list.split(',').map(str::trim).filter(|s| !s.is_empty())
    }

    /// Returns `true` if `has_words` or `not_words` requires downloading message bodies
    /// before evaluating incoming mail.
    pub fn reads_bodies(&self) -> bool {
        has_terms(&self.has_words) || has_terms(&self.not_words)
    }

    /// Converts a search query string into rule criteria.
    ///
    /// Maps `from:`, `to:`, and `subject:` terms to their corresponding fields and
    /// remaining terms to `has_words`. Multiple `from:` terms combine into one
    /// AND-matched alternative, and commas inside a term are treated as spaces instead of
    /// splitting into alternatives.
    pub fn from_search(text: &str) -> Self {
        use crate::{SearchField, SearchTerm};
        let mut criteria = Self::default();
        let quoted = |t: &str| match t.contains(char::is_whitespace) {
            true => format!("\"{t}\""),
            false => t.to_owned(),
        };
        // Strip commas so search terms are not split into alternatives.
        let one = |t: &str| Self::alternatives(t).collect::<Vec<_>>().join(" ");
        let push = |field: &mut String, sep: &str, t: &str| {
            if !field.is_empty() {
                field.push_str(sep);
            }
            field.push_str(t);
        };
        for term in SearchTerm::parse(text) {
            match term.field {
                SearchField::From => push(&mut criteria.from, " ", &quoted(&one(&term.text))),
                SearchField::To => push(&mut criteria.to, " ", &quoted(&one(&term.text))),
                SearchField::Subject => push(&mut criteria.subject, " ", &quoted(&term.text)),
                SearchField::Anywhere => push(&mut criteria.has_words, " ", &quoted(&term.text)),
            }
        }
        criteria
    }
}

const KB: u64 = 1 << 10;
const MB: u64 = 1 << 20;
const GB: u64 = 1 << 30;

/// Parses a rule size string into bytes using binary units (powers of 1024). Defaults to
/// megabytes when no unit is given (`500 KB`, `500K`, `2 GB`, `1500 B`); returns `None`
/// if invalid.
pub fn parse_size(typed: &str) -> Option<u64> {
    let typed = typed.trim();
    let digits = typed.len() - typed.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let (number, unit) = typed.split_at(digits);
    let unit = match unit.trim().to_ascii_uppercase().as_str() {
        "B" | "BYTES" => 1,
        "K" | "KB" => KB,
        "" | "M" | "MB" => MB,
        "G" | "GB" => GB,
        _ => return None,
    };
    number.parse::<u64>().ok()?.checked_mul(unit)
}

/// Formats `bytes` using the largest exact binary unit so [`parse_size`] round-trips it.
pub fn size_text(bytes: u64) -> String {
    match bytes {
        n if n >= GB && n % GB == 0 => format!("{} GB", n / GB),
        n if n >= MB && n % MB == 0 => format!("{} MB", n / MB),
        n if n >= KB && n % KB == 0 => format!("{} KB", n / KB),
        n => format!("{n} B"),
    }
}

/// Actions a rule runs on matching messages.
///
/// A rule moves mail to at most one destination (`archive`, `folder`, `junk`, or
/// `trash`), except on Gmail where `folder` adds a label and can combine with `archive`
/// to move mail out of INBOX into that label.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuleActions {
    /// Moves out of INBOX: to Archive on standard accounts, or removes `\Inbox` on Gmail.
    pub archive: bool,
    pub mark_read: bool,
    pub flag: bool,
    /// Target folder to move to on standard accounts, or Gmail label to add.
    pub folder: Option<FolderId>,
    pub junk: bool,
    /// Moves to Trash (never deletes permanently).
    pub trash: bool,
}

impl RuleActions {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Encodes the boolean action flags into a bitmask.
    pub fn bits(&self) -> u32 {
        [
            self.archive,
            self.mark_read,
            self.flag,
            self.junk,
            self.trash,
        ]
        .iter()
        .enumerate()
        .map(|(i, &on)| (on as u32) << i)
        .sum()
    }

    /// Returns a copy of these actions restricted to folders and roles currently present
    /// in `folders`.
    pub fn usable(&self, folders: &[Folder]) -> Self {
        let mut usable = self.clone();
        usable.archive &= MovePlan::can_archive(folders);
        usable.junk &= special_folder(folders, FolderRole::Junk).is_some();
        usable.trash &= special_folder(folders, FolderRole::Trash).is_some();
        usable.folder = usable
            .folder
            .filter(|&id| rule_folders(folders).any(|f| f.id == id));
        usable
    }

    /// Returns the destinations configured by these actions.
    pub fn destinations(&self) -> Vec<Destination> {
        let mut to = Vec::new();
        if self.archive {
            to.push(Destination::Archive);
        }
        if let Some(folder) = self.folder {
            to.push(Destination::Folder(folder));
        }
        if self.junk {
            to.push(Destination::Junk);
        }
        if self.trash {
            to.push(Destination::Trash);
        }
        to
    }

    /// Returns `true` if the actions specify mutually incompatible destinations.
    fn clash(&self, gmail: bool) -> bool {
        let to = self.destinations();
        let mut pairs = to
            .iter()
            .enumerate()
            .flat_map(|(i, a)| to[i + 1..].iter().map(move |b| (a, b)));
        pairs.any(|(a, b)| !a.goes_with(*b, gmail))
    }

    /// Sets `to` as the destination, clearing incompatible destinations (allowing
    /// `Archive` alongside a label on Gmail) as [`RuleSpec::check`] requires.
    pub fn send_to(&mut self, to: Destination, gmail: bool) {
        for there in self.destinations() {
            if !to.goes_with(there, gmail) {
                self.take_off(there);
            }
        }
        match to {
            Destination::Archive => self.archive = true,
            Destination::Folder(folder) => self.folder = Some(folder),
            Destination::Junk => self.junk = true,
            Destination::Trash => self.trash = true,
        }
    }

    fn take_off(&mut self, there: Destination) {
        match there {
            Destination::Archive => self.archive = false,
            Destination::Folder(_) => self.folder = None,
            Destination::Junk => self.junk = false,
            Destination::Trash => self.trash = false,
        }
    }

    pub fn from_bits(bits: u32, folder: Option<FolderId>) -> Self {
        let on = |i: u32| bits & (1 << i) != 0;
        Self {
            archive: on(0),
            mark_read: on(1),
            flag: on(2),
            junk: on(3),
            trash: on(4),
            folder,
        }
    }
}

/// Target location or label for a rule. Standard rules pick one destination; Gmail rules
/// may combine `Archive` with a `Folder` label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    Archive,
    /// Target folder to move to on standard accounts, or Gmail label to add.
    Folder(FolderId),
    Junk,
    Trash,
}

impl Destination {
    /// Returns `true` if `self` and `other` can both be set on the same rule.
    fn goes_with(self, other: Destination, gmail: bool) -> bool {
        use Destination::{Archive, Folder};
        gmail && matches!((self, other), (Archive, Folder(_)) | (Folder(_), Archive))
    }
}

/// Editable rule definition used for display, persistence, and drafts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleSpec {
    #[serde(default)]
    pub name: String,
    pub criteria: RuleCriteria,
    pub actions: RuleActions,
}

impl RuleSpec {
    /// Validates this rule against the account's `folders`. Frontends use this to gate
    /// input, and the engine re-checks before saving.
    pub fn check(&self, folders: &[Folder]) -> Result<(), RuleProblem> {
        self.criteria.check()?;
        let a = &self.actions;
        if a.is_empty() {
            return Err(RuleProblem::NoActions);
        }
        if a.clash(is_gmail(folders)) {
            return Err(RuleProblem::TwoDestinations);
        }
        let usable = a.usable(folders);
        if a.archive != usable.archive {
            return Err(RuleProblem::NoArchive);
        }
        if a.junk != usable.junk {
            return Err(RuleProblem::NoJunk);
        }
        if a.trash != usable.trash {
            return Err(RuleProblem::NoTrash);
        }
        if a.folder != usable.folder {
            return Err(RuleProblem::BadFolder);
        }
        Ok(())
    }
}

/// Returns folders a rule can target: non-INBOX selectable locations on standard
/// accounts, or user labels on Gmail.
pub fn rule_folders(folders: &[Folder]) -> impl Iterator<Item = &Folder> {
    let gmail = is_gmail(folders);
    folders.iter().filter(move |f| match gmail {
        true => f.is_user_label(),
        false => {
            f.kind == FolderKind::Location
                && f.selectable
                && f.listed
                && !matches!(
                    f.role,
                    Some(
                        FolderRole::Inbox
                            | FolderRole::Drafts
                            | FolderRole::Trash
                            | FolderRole::Junk
                            | FolderRole::All
                            | FolderRole::Flagged
                    )
                )
        }
    })
}

/// Validation error preventing a rule from being saved or run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleProblem {
    NoCriteria,
    /// A text condition contains no searchable words (only field prefixes or
    /// punctuation).
    NoWords,
    NoActions,
    /// More than one incompatible destination is set.
    TwoDestinations,
    NoArchive,
    NoJunk,
    NoTrash,
    /// Target folder or label is not valid for rule actions in this account.
    BadFolder,
    /// A configured destination folder or required special folder (`Archive`, `Junk`, or
    /// `Trash`) no longer exists.
    ActionGone,
}

impl fmt::Display for RuleProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoCriteria => "a rule needs at least one criterion",
            Self::NoWords => {
                "a condition has no words to look for (only a field name like `subject:`, or \
                 only punctuation)"
            }
            Self::NoActions => "a rule needs at least one action",
            Self::TwoDestinations => {
                "a rule moves mail to one place only: archive, a folder, spam or trash"
            }
            Self::NoArchive => "the account has no Archive folder",
            Self::NoJunk => "the account has no Junk folder",
            Self::NoTrash => "the account has no Trash folder",
            Self::BadFolder => "the folder isn't one of the account's a rule can move mail to",
            Self::ActionGone => {
                "the rule can't do all it says in its account now (its folder was deleted, or \
                 the Archive, Junk or Trash folder it needs is gone): edit it first"
            }
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleState {
    /// Evaluated on arriving mail when enabled.
    Active,
    /// Proposed by an AI agent for user review; never runs automatically.
    Draft,
}

impl RuleState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Draft => "draft",
        }
    }
}

impl std::str::FromStr for RuleState {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "active" => Ok(Self::Active),
            "draft" => Ok(Self::Draft),
            other => Err(format!("unknown rule state `{other}`")),
        }
    }
}

/// Stored rule record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub id: RuleId,
    pub account_id: AccountId,
    pub state: RuleState,
    #[serde(flatten)]
    pub spec: RuleSpec,
    /// Whether an active rule runs; ignored for drafts.
    pub enabled: bool,
    /// True when `actions.folder` was deleted; the rule is skipped until assigned a new
    /// folder ([`Self::doable`]).
    pub folder_lost: bool,
    /// Name of the MCP token that drafted this rule.
    pub proposed_by: Option<String>,
    /// Active rule ID that this draft would replace if activated.
    pub replaces: Option<RuleId>,
    /// Incremented on each draft edit so activation confirms the user-reviewed version.
    pub revision: u32,
    /// Number of messages matched and timestamp of the most recent match (Unix seconds).
    pub hits: u64,
    pub last_hit_at: Option<i64>,
}

impl Rule {
    /// Checks whether the account's `folders` still support all actions in this rule
    /// ([`RuleActions::usable`]).
    ///
    /// Rules with missing destinations are skipped entirely rather than partially
    /// applied, avoiding silent side effects such as marking a message read in INBOX
    /// when its target folder no longer exists.
    pub fn doable(&self, folders: &[Folder]) -> Result<(), RuleProblem> {
        let actions = &self.spec.actions;
        match !self.folder_lost && actions.usable(folders) == *actions {
            true => Ok(()),
            false => Err(RuleProblem::ActionGone),
        }
    }
}

/// Matching INBOX messages (newest first) and total match count for a rule preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulePreview {
    pub messages: Vec<MessageSummary>,
    pub total: u32,
}

/// Result of applying a rule to existing INBOX mail, including matched count and queued
/// operations (a single message may queue multiple ops, while already-matching messages
/// queue none).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuleApplied {
    pub messages: u32,
    pub change: ChangeReport,
    /// Cumulative counts from replaying existing pending ops and drafts during the
    /// pre-apply INBOX sync. Can be merged into a [`ReplayReport`](crate::ReplayReport)
    /// via [`ReplayReport::add`](crate::ReplayReport::add).
    pub replayed_first: ReplayCounts,
}

/// Combined actions of all rules matching a message, folded in rule order via
/// [`Self::add`]. Flags and labels accumulate, while the first rule specifying a
/// destination sets the move target (on Gmail, `archive` is a destination alongside `junk`
/// and `trash`, whereas labels are not).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuleOutcome {
    pub mark_read: bool,
    pub flag: bool,
    /// Gmail labels to add.
    pub labels: Vec<FolderId>,
    /// Removes `\Inbox` on Gmail, or moves to `Archive` on standard accounts.
    pub archive: bool,
    /// Destination folder on standard accounts.
    pub move_to: Option<FolderId>,
    pub junk: bool,
    pub trash: bool,
}

impl RuleOutcome {
    /// Folds `actions` into this outcome in rule order.
    pub fn add(&mut self, actions: &RuleActions, gmail: bool) {
        self.mark_read |= actions.mark_read;
        self.flag |= actions.flag;
        if gmail {
            if let Some(label) = actions.folder
                && !self.labels.contains(&label)
            {
                self.labels.push(label);
            }
            if !self.archive && !self.junk && !self.trash {
                (self.archive, self.junk, self.trash) =
                    (actions.archive, actions.junk, actions.trash);
            }
            return;
        }
        if self.archive || self.move_to.is_some() || self.junk || self.trash {
            return;
        }
        match actions {
            RuleActions { archive: true, .. } => self.archive = true,
            RuleActions {
                folder: Some(folder),
                ..
            } => self.move_to = Some(*folder),
            RuleActions { junk: true, .. } => self.junk = true,
            RuleActions { trash: true, .. } => self.trash = true,
            _ => {}
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Returns `true` if `s` parses into at least one search term (ignoring whitespace and
/// punctuation).
fn has_terms(s: &str) -> bool {
    !crate::SearchTerm::parse(s).is_empty()
}

/// Returns `true` if `folders` represents a Gmail account (both INBOX label and All Mail
/// location exist).
pub fn is_gmail(folders: &[Folder]) -> bool {
    inbox_label(folders).is_some() && all_mail(folders).is_some()
}

/// Sender address or domain whose mail moves directly to Junk across all accounts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockedSender {
    /// Lowercase email address or `@domain` rule (exact domain only, excluding
    /// subdomains).
    pub address: String,
    /// Block timestamp in Unix seconds.
    pub blocked_at: i64,
}

impl BlockedSender {
    /// Normalizes `input` into a lowercase `user@domain` or `@domain` entry, returning
    /// `None` if invalid.
    pub fn normalize(input: &str) -> Option<String> {
        let address = input
            .trim()
            .trim_start_matches('<')
            .trim_end_matches('>')
            .to_lowercase();
        let (local, domain) = address.split_once('@')?;
        let valid = |s: &str| {
            !s.is_empty()
                && !s.contains(['@', '<', '>', ',', ';', '"'])
                && !s.contains(char::is_whitespace)
                && !s.contains(char::is_control)
        };
        let domain_ok = valid(domain) && domain.contains('.') && !domain.starts_with('.');
        (domain_ok && (local.is_empty() || valid(local))).then_some(address)
    }

    /// Yields the normalized lowercase `email` and its `@domain` key (exact domain only).
    pub fn entries_for(email: &str) -> impl Iterator<Item = String> {
        let email = email.to_lowercase();
        let domain = email.rsplit_once('@').map(|(_, d)| format!("@{d}"));
        std::iter::once(email).chain(domain)
    }

    /// Returns `true` if this entry blocks `email`.
    pub fn blocks(&self, email: &str) -> bool {
        Self::entries_for(email).any(|e| e == self.address)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(id: i64, role: Option<FolderRole>, kind: FolderKind) -> Folder {
        Folder {
            id: FolderId(id),
            account_id: AccountId(1),
            name: format!("f{id}"),
            delimiter: Some('/'),
            role,
            kind,
            listed: true,
            selectable: true,
            inferiors: true,
            unread_count: 0,
            total_count: 0,
            last_synced_at: None,
        }
    }

    fn standard() -> Vec<Folder> {
        use FolderKind::Location;
        vec![
            folder(1, Some(FolderRole::Inbox), Location),
            folder(2, Some(FolderRole::Archive), Location),
            folder(3, Some(FolderRole::Junk), Location),
            folder(4, Some(FolderRole::Trash), Location),
            folder(5, None, Location),
        ]
    }

    fn gmail() -> Vec<Folder> {
        use FolderKind::{Label, Location};
        vec![
            folder(1, Some(FolderRole::All), Location),
            folder(2, Some(FolderRole::Junk), Location),
            folder(3, Some(FolderRole::Trash), Location),
            folder(4, Some(FolderRole::Inbox), Label),
            folder(5, None, Label),
            folder(6, Some(FolderRole::Flagged), Label),
        ]
    }

    fn spec(actions: RuleActions) -> RuleSpec {
        RuleSpec {
            name: String::new(),
            criteria: RuleCriteria {
                from: "news@shop.example".into(),
                ..RuleCriteria::default()
            },
            actions,
        }
    }

    #[test]
    fn a_rule_takes_some_mail_and_does_something_with_it() {
        let folders = standard();
        let read = RuleActions {
            mark_read: true,
            ..RuleActions::default()
        };
        assert_eq!(spec(read.clone()).check(&folders), Ok(()));
        let mut none = spec(read);
        none.criteria.from = " , ".into();
        assert_eq!(none.check(&folders), Err(RuleProblem::NoCriteria));
        assert_eq!(
            spec(RuleActions::default()).check(&folders),
            Err(RuleProblem::NoActions)
        );
    }

    #[test]
    fn text_that_reads_as_no_words_is_no_condition() {
        // Matching would ignore empty terms and match every message (or every message
        // from shop).
        for (field, text) in [
            ("has", "subject:"),
            ("subject", "to:"),
            ("from", "shop, from:"),
            // Punctuation-only text produces no search terms, so "from shop, has $$$"
            // would match all shop mail.
            ("has", "$$$"),
            ("subject", "!!"),
            ("from", "shop, --"),
        ] {
            let mut criteria = RuleCriteria::default();
            match field {
                "has" => criteria.has_words = text.into(),
                "subject" => criteria.subject = text.into(),
                _ => criteria.from = text.into(),
            }
            assert_eq!(
                criteria.check(),
                Err(RuleProblem::NoWords),
                "{field}: {text}"
            );
        }
        let alone = RuleCriteria {
            has_words: "subject:".into(),
            ..Default::default()
        };
        assert!(alone.is_empty());
        let words = RuleCriteria {
            has_words: "subject:invoice".into(),
            ..Default::default()
        };
        assert_eq!(words.check(), Ok(()));
    }

    #[test]
    fn mail_goes_to_one_place() {
        let both = RuleActions {
            archive: true,
            folder: Some(FolderId(5)),
            ..RuleActions::default()
        };
        assert_eq!(
            spec(both.clone()).check(&standard()),
            Err(RuleProblem::TwoDestinations)
        );
        // On Gmail, combining archive and a label moves mail to that label.
        assert_eq!(spec(both).check(&gmail()), Ok(()));
        let junk_and_trash = RuleActions {
            junk: true,
            trash: true,
            ..RuleActions::default()
        };
        for folders in [standard(), gmail()] {
            assert_eq!(
                spec(junk_and_trash.clone()).check(&folders),
                Err(RuleProblem::TwoDestinations)
            );
        }
    }

    #[test]
    fn sizes_are_megabytes_unless_they_say() {
        for (typed, bytes) in [
            ("5", 5 * MB),
            (" 5 mb ", 5 * MB),
            ("5M", 5 * MB),
            ("500KB", 500 * KB),
            ("100k", 100 * KB),
            ("2 G", 2 * GB),
            ("1500 bytes", 1500),
            ("1500B", 1500),
        ] {
            assert_eq!(parse_size(typed), Some(bytes), "{typed}");
        }
        for typed in [
            "",
            "big",
            "5 TB",
            "1.5 MB",
            "MB",
            "-5",
            "99999999999999999999",
        ] {
            assert_eq!(parse_size(typed), None, "{typed}");
        }
        for bytes in [0, 1, 1023, KB, 1500, MB, 3 * MB + 1, 7 * GB] {
            assert_eq!(parse_size(&size_text(bytes)), Some(bytes), "{bytes}");
        }
    }

    #[test]
    fn sending_mail_somewhere_leaves_what_goes_with_it() {
        use Destination::{Archive, Folder, Junk, Trash};
        let places = [Archive, Folder(FolderId(5)), Junk, Trash];
        for folders in [standard(), gmail()] {
            let gmail = is_gmail(&folders);
            for from in places {
                for to in places {
                    let mut actions = RuleActions::default();
                    actions.send_to(from, gmail);
                    actions.send_to(to, gmail);
                    let both = from.goes_with(to, gmail);
                    let expected = match both {
                        true => vec![Archive, Folder(FolderId(5))],
                        false => vec![to],
                    };
                    assert_eq!(actions.destinations(), expected, "{from:?} then {to:?}");
                    assert_eq!(
                        spec(actions).check(&folders),
                        Ok(()),
                        "{from:?} then {to:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn only_folders_a_rule_can_use() {
        let to = |id| RuleActions {
            folder: Some(FolderId(id)),
            ..RuleActions::default()
        };
        // Rules cannot move mail into INBOX, Junk, or Trash; Archive is allowed.
        let standard = standard();
        assert_eq!(spec(to(5)).check(&standard), Ok(()));
        assert_eq!(spec(to(2)).check(&standard), Ok(()));
        for id in [1, 3, 4, 99] {
            assert_eq!(spec(to(id)).check(&standard), Err(RuleProblem::BadFolder));
        }
        // On Gmail, only user labels are valid destinations; INBOX and Starred are
        // excluded.
        let gmail = gmail();
        assert_eq!(spec(to(5)).check(&gmail), Ok(()));
        for id in [1, 2, 4, 6] {
            assert_eq!(spec(to(id)).check(&gmail), Err(RuleProblem::BadFolder));
        }
        let archive = RuleActions {
            archive: true,
            ..RuleActions::default()
        };
        let no_archive: Vec<Folder> = standard
            .into_iter()
            .filter(|f| f.role != Some(FolderRole::Archive))
            .collect();
        assert_eq!(
            spec(archive).check(&no_archive),
            Err(RuleProblem::NoArchive)
        );
    }

    #[test]
    fn rules_add_up_and_the_first_says_where_mail_goes() {
        let actions = |f: fn(&mut RuleActions)| {
            let mut a = RuleActions::default();
            f(&mut a);
            a
        };
        let mut standard = RuleOutcome::default();
        standard.add(&actions(|a| a.mark_read = true), false);
        standard.add(&actions(|a| a.folder = Some(FolderId(5))), false);
        standard.add(&actions(|a| (a.flag, a.trash) = (true, true)), false);
        assert_eq!(
            standard,
            RuleOutcome {
                mark_read: true,
                flag: true,
                move_to: Some(FolderId(5)),
                ..RuleOutcome::default()
            }
        );
        let mut gmail = RuleOutcome::default();
        gmail.add(&actions(|a| a.folder = Some(FolderId(5))), true);
        gmail.add(
            &actions(|a| (a.archive, a.folder) = (true, Some(FolderId(7)))),
            true,
        );
        gmail.add(&actions(|a| a.junk = true), true);
        gmail.add(&actions(|a| a.trash = true), true);
        // Archived by the first rule specifying a destination, matching standard accounts.
        assert_eq!(
            gmail,
            RuleOutcome {
                labels: vec![FolderId(5), FolderId(7)],
                archive: true,
                ..RuleOutcome::default()
            }
        );
        let mut spam = RuleOutcome::default();
        spam.add(&actions(|a| a.junk = true), true);
        spam.add(&actions(|a| a.archive = true), true);
        spam.add(&actions(|a| a.trash = true), true);
        assert_eq!(
            spam,
            RuleOutcome {
                junk: true,
                ..RuleOutcome::default()
            }
        );
    }

    #[test]
    fn actions_survive_their_bits() {
        let actions = RuleActions {
            archive: true,
            flag: true,
            trash: true,
            folder: Some(FolderId(3)),
            ..RuleActions::default()
        };
        assert_eq!(
            RuleActions::from_bits(actions.bits(), actions.folder),
            actions
        );
    }

    #[test]
    fn a_search_becomes_criteria() {
        let criteria =
            RuleCriteria::from_search(r#"from:alice from:bob to:me subject:"q 3" report 季度"#);
        assert_eq!(
            criteria,
            RuleCriteria {
                from: "alice bob".into(),
                to: "me".into(),
                subject: "\"q 3\"".into(),
                has_words: "report 季度".into(),
                ..RuleCriteria::default()
            }
        );
        let from: Vec<&str> = RuleCriteria::alternatives(&criteria.from).collect();
        assert_eq!(from, ["alice bob"]);

        // Commas inside a search term do not create separate alternatives.
        let criteria = RuleCriteria::from_search(r#"from:"Smith, John" to:a,b"#);
        assert_eq!(
            (criteria.from.as_str(), criteria.to.as_str()),
            ("\"Smith John\"", "\"a b\"")
        );
        assert_eq!(RuleCriteria::alternatives(&criteria.from).count(), 1);
    }

    #[test]
    fn blocking_an_address_or_a_domain() {
        assert_eq!(
            BlockedSender::normalize(" <Spam@Example.COM> ").as_deref(),
            Some("spam@example.com")
        );
        assert_eq!(
            BlockedSender::normalize("@example.com").as_deref(),
            Some("@example.com")
        );
        for bad in ["example.com", "a@b", "a b@c.d", "a@@b.c", "@", "a@.b"] {
            assert_eq!(BlockedSender::normalize(bad), None, "{bad}");
        }
        let entry = |address: &str| BlockedSender {
            address: address.into(),
            blocked_at: 0,
        };
        assert!(entry("spam@example.com").blocks("SPAM@example.com"));
        assert!(!entry("spam@example.com").blocks("spam@example.com.evil"));
        assert!(entry("@example.com").blocks("anyone@Example.com"));
        assert!(!entry("@example.com").blocks("anyone@mail.example.com"));
    }
}
