//! Rules that sort arriving mail, and the senders blocked in every account.
//!
//! A rule belongs to one account. It is run by the engine on mail arriving in the
//! account's INBOX, in the transaction that stores it; see `docs/architecture/rules.md`.
//! A rule an AI agent drafted ([`RuleState::Draft`]) never runs until the user activates
//! it.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::folder::{all_mail, inbox_label};
use crate::{
    AccountId, ChangeReport, Folder, FolderId, FolderKind, FolderRole, MessageSummary, MovePlan,
    ReplayCounts, special_folder,
};

/// Local identifier of a rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RuleId(pub i64);

impl fmt::Display for RuleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// The most drafts of rules one MCP token keeps waiting for the user in an account, so
/// that an agent can't bury the ones worth looking at. Each token's own: an agent can only
/// discard its own drafts, and one that filled a shared allowance would leave the others
/// waiting for the user.
pub const MAX_RULE_DRAFTS: usize = 20;

/// Which mail a rule takes: every field filled in must match.
///
/// `from` and `to` are lists of alternatives, separated by commas, any of which matches
/// (each like a search's `from:` term: words of the name or the address). `subject`,
/// `has_words` and `not_words` hold search terms (see `SearchQuery`); `has_words` must
/// all be in the message and none of `not_words` may be: in its subject, addresses or
/// body. The body is asked of the server when it isn't downloaded.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuleCriteria {
    pub from: String,
    pub to: String,
    pub subject: String,
    pub has_words: String,
    pub not_words: String,
    pub has_attachment: bool,
    /// Bytes, as the server counts the message (`RFC822.SIZE`).
    pub larger_than: Option<u64>,
    pub smaller_than: Option<u64>,
}

impl RuleCriteria {
    /// Whether it takes no mail apart from every message: a rule needs a criterion. Text
    /// counts as a search reads it ([`SearchTerm::parse`](crate::SearchTerm::parse)), as
    /// matching does: `subject:` alone is no criterion.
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

    /// Fails if it takes every message, or if some text in it reads as no words at all
    /// (`subject:`, or only punctuation as `$$$`): matching would leave that condition
    /// out, and take more than what was asked for.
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

    /// The alternatives of `from` or `to`, without blank ones.
    pub fn alternatives(list: &str) -> impl Iterator<Item = &str> {
        list.split(',').map(str::trim).filter(|s| !s.is_empty())
    }

    /// Whether it has words to have or not to have, which may be in the body: arriving
    /// mail's is fetched before the rules run on it.
    pub fn reads_bodies(&self) -> bool {
        has_terms(&self.has_words) || has_terms(&self.not_words)
    }

    /// The criteria a search typed as `text` would be: its `from:`, `to:` and `subject:`
    /// terms, and the rest as words to have. Several `from:` terms are one alternative,
    /// whose words must all match as the search's must: not a list, any of which would.
    /// Nor does a comma in one make a list of it (`from:"Smith, John"`): a search reads
    /// it as it reads a space.
    pub fn from_search(text: &str) -> Self {
        use crate::{SearchField, SearchTerm};
        let mut criteria = Self::default();
        let quoted = |t: &str| match t.contains(char::is_whitespace) {
            true => format!("\"{t}\""),
            false => t.to_owned(),
        };
        // Without the commas that would split it into alternatives.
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

/// A size a rule's condition is typed as, in bytes: a number, in megabytes unless a unit
/// follows (`500 KB`, `500K`, `2 GB`, `1500 B`, `1500 bytes`; powers of 1024). `None` if
/// it isn't one.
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

/// A size in the largest unit that says it exactly: what [`parse_size`] reads back as
/// the same.
pub fn size_text(bytes: u64) -> String {
    match bytes {
        n if n >= GB && n % GB == 0 => format!("{} GB", n / GB),
        n if n >= MB && n % MB == 0 => format!("{} MB", n / MB),
        n if n >= KB && n % KB == 0 => format!("{} KB", n / KB),
        n => format!("{n} B"),
    }
}

/// What a rule does with the mail it takes.
///
/// Where the mail goes is one of `archive`, `folder` (on a standard account), `junk` and
/// `trash`; on Gmail `folder` is a label to add, which goes with `archive` (together they
/// move the mail out of INBOX to the label).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuleActions {
    /// Out of INBOX: to the Archive folder, or on Gmail `\Inbox` taken off.
    pub archive: bool,
    pub mark_read: bool,
    pub flag: bool,
    /// The folder to move to, or on Gmail the label to add.
    pub folder: Option<FolderId>,
    pub junk: bool,
    /// To Trash; never deleted for good.
    pub trash: bool,
}

impl RuleActions {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The bits stored for the actions besides `folder`.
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

    /// These actions as far as the account with `folders` can take them: one whose
    /// folder is gone, or that has no Junk, Trash or Archive now, does without.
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

    /// Where the mail goes: nowhere, one place, or on Gmail archived with a label.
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

    /// Whether the mail would go to two places that don't go together.
    fn clash(&self, gmail: bool) -> bool {
        let to = self.destinations();
        let mut pairs = to
            .iter()
            .enumerate()
            .flat_map(|(i, a)| to[i + 1..].iter().map(move |b| (a, b)));
        pairs.any(|(a, b)| !a.goes_with(*b, gmail))
    }

    /// Sends the mail to `to`, instead of where else it went unless that goes with it
    /// (on Gmail, `gmail`, archiving and a label do): what [`RuleSpec::check`] allows.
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

/// Where a rule sends the mail it takes. Mail goes to one place, except that on Gmail
/// archiving goes with a label: together they move the mail out of INBOX to the label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    Archive,
    /// The folder to move to, or on Gmail the label to add.
    Folder(FolderId),
    Junk,
    Trash,
}

impl Destination {
    /// Whether a rule may send mail both here and to `other`, on Gmail (`gmail`) or not.
    fn goes_with(self, other: Destination, gmail: bool) -> bool {
        use Destination::{Archive, Folder};
        gmail && matches!((self, other), (Archive, Folder(_)) | (Folder(_), Archive))
    }
}

/// A rule as written: what is shown, saved and drafted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleSpec {
    #[serde(default)]
    pub name: String,
    pub criteria: RuleCriteria,
    pub actions: RuleActions,
}

impl RuleSpec {
    /// Why the rule can't be saved for an account with these `folders`, if it can't.
    /// Frontends offer what this allows; the engine checks it again.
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

/// The folders a rule may move mail to (on a standard account) or the labels it may add
/// (on Gmail): not INBOX, where the mail is, nor the folders the other actions are for.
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

/// Why a rule can't be saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleProblem {
    NoCriteria,
    /// A condition's text reads as no words: only a field name.
    NoWords,
    NoActions,
    /// More than one place for the mail to go.
    TwoDestinations,
    NoArchive,
    NoJunk,
    NoTrash,
    /// The folder or label isn't one of the account's a rule may use.
    BadFolder,
    /// Running or applying a rule one of whose actions the account can't take now: its
    /// folder was deleted, or the Archive, Junk or Trash it needs is gone.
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
    /// Run on arriving mail, while enabled.
    Active,
    /// Drafted by an AI agent, waiting for the user: never run.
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

/// A rule as stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub id: RuleId,
    pub account_id: AccountId,
    pub state: RuleState,
    #[serde(flatten)]
    pub spec: RuleSpec,
    /// Off: kept, but not run. Only for an active rule.
    pub enabled: bool,
    /// Its folder (`actions.folder`) was deleted: the rule does nothing until it is given
    /// another ([`doable`](Self::doable)).
    pub folder_lost: bool,
    /// A draft's: the name of the MCP token that drafted it.
    pub proposed_by: Option<String>,
    /// A draft's: the active rule it would replace.
    pub replaces: Option<RuleId>,
    /// Bumped by each change of a draft: activating names the one the user saw.
    pub revision: u32,
    /// Messages it took, and when it last took one (unix seconds).
    pub hits: u64,
    pub last_hit_at: Option<i64>,
}

impl Rule {
    /// Whether the account with `folders` can do all the rule says now: its folder wasn't
    /// deleted, and it has the Archive, Junk or Trash its actions need
    /// ([`RuleActions::usable`]). One that can't does nothing, rather than the rest of it:
    /// moving mail to a folder deleted since and marking it read would leave it read in
    /// INBOX, unannounced, where the user never looks for it.
    pub fn doable(&self, folders: &[Folder]) -> Result<(), RuleProblem> {
        let actions = &self.spec.actions;
        match !self.folder_lost && actions.usable(folders) == *actions {
            true => Ok(()),
            false => Err(RuleProblem::ActionGone),
        }
    }
}

/// The messages in an account's INBOX that a rule takes: the newest, and how many.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulePreview {
    pub messages: Vec<MessageSummary>,
    pub total: u32,
}

/// What applying a rule to the mail in INBOX did: how many messages it matched there (its
/// hits; one already as the rule would leave it, read say, needs no change, and one can
/// take several ops: marked read and archived), and the change, queued for the server.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuleApplied {
    pub messages: u32,
    pub change: ChangeReport,
    /// What making the account's queued changes on the server made of them as INBOX was
    /// synced first, every folder's, and the drafts': those queued before, and those
    /// rules queued for mail arriving then. None of the rule's own; only what adds up
    /// (what was left pending, or refused and is tried again, a replay after says). A
    /// command that reports what replaying its changes came to adds it to that
    /// ([`ReplayReport::add`](crate::ReplayReport::add)).
    pub replayed_first: ReplayCounts,
}

/// What the rules a message matched do with it together, folded in their order
/// ([`add`](Self::add)): flags and labels add up, and the mail goes where the first rule
/// sending it somewhere says, on Gmail as on a standard account (archiving there is out
/// of INBOX, a place as Spam and Trash are; a label is not).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuleOutcome {
    pub mark_read: bool,
    pub flag: bool,
    /// Gmail labels to add.
    pub labels: Vec<FolderId>,
    /// On Gmail, `\Inbox` taken off; on a standard account, a move to Archive.
    pub archive: bool,
    /// A standard account's folder to move to.
    pub move_to: Option<FolderId>,
    pub junk: bool,
    pub trash: bool,
}

impl RuleOutcome {
    /// Adds what `actions` does, on Gmail (`gmail`) or not, after what the rules before
    /// it did.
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

/// Whether `s` holds a word, not only blanks and punctuation.
/// Whether `s` reads as words to look for, as a search reads it.
fn has_terms(s: &str) -> bool {
    !crate::SearchTerm::parse(s).is_empty()
}

/// Whether the account `folders` are of is Gmail's: its INBOX is a label.
pub fn is_gmail(folders: &[Folder]) -> bool {
    inbox_label(folders).is_some() && all_mail(folders).is_some()
}

/// A sender whose mail goes to Junk, in every account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockedSender {
    /// Lowercase: an address, or `@` and a domain for all of the domain's (not its
    /// subdomains').
    pub address: String,
    /// Unix seconds.
    pub blocked_at: i64,
}

impl BlockedSender {
    /// `input` as stored: trimmed and lowercased, `a@b.c` or `@b.c`. `None` if it is
    /// neither.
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

    /// The entries that block mail from `email`: the address, and `@` its domain (not a
    /// parent domain's), lowercase.
    pub fn entries_for(email: &str) -> impl Iterator<Item = String> {
        let email = email.to_lowercase();
        let domain = email.rsplit_once('@').map(|(_, d)| format!("@{d}"));
        std::iter::once(email).chain(domain)
    }

    /// Whether mail from `email` is blocked by this entry.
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
        // Matching would leave each out, and take every message (or every one from shop).
        for (field, text) in [
            ("has", "subject:"),
            ("subject", "to:"),
            ("from", "shop, from:"),
            // Indexed as no words: "from shop, has $$$" would take all shop's mail.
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
        // On Gmail that is moving the mail to the label.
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
        // INBOX, Junk, Trash are not where a rule moves mail; Archive is.
        let standard = standard();
        assert_eq!(spec(to(5)).check(&standard), Ok(()));
        assert_eq!(spec(to(2)).check(&standard), Ok(()));
        for id in [1, 3, 4, 99] {
            assert_eq!(spec(to(id)).check(&standard), Err(RuleProblem::BadFolder));
        }
        // On Gmail only the user's labels; not INBOX or Starred.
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
        // Archived by the first to say where it goes, as a standard account would.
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

        // A comma in a search's term is no list of alternatives.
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
