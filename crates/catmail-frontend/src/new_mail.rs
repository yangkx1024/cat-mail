//! Builds system notifications for `Event::NewMail` and parses click targets.
//!
//! Announcements are gathered briefly before notifying, producing one notification per
//! message for a few arrivals or a single summary for many. Each notification carries a
//! tag that identifies where clicking it opens. See `docs/architecture/background.md`.

use std::time::Duration;

use catmail_core::{AccountId, MessageId, MessageSummary};

use crate::format;
use crate::i18n::Text;
use crate::mailbox::Destination;
use crate::mailbox::commands::one_account;

/// Delay for gathering `Event::NewMail` announcements so synced batches and multi-account
/// wakes produce unified notifications.
pub const GATHER: Duration = Duration::from_secs(1);

/// Maximum number of arrivals that each receive an individual notification.
const ONE_EACH: usize = 3;

/// Destination opened when the user clicks a notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Message(AccountId, MessageId),
    /// Multiple messages in one account's INBOX.
    Inbox(AccountId),
    /// Multiple messages across accounts; keeps the current window state.
    Window,
}

const TAG: &str = "new-mail";

impl Target {
    /// Encodes the target as a notification tag. Multi-message tags replace earlier
    /// summaries on systems that support replacement.
    pub fn tag(self) -> String {
        match self {
            Target::Message(account, message) => format!("{TAG}/{account}/{message}"),
            Target::Inbox(account) => format!("{TAG}/{account}"),
            Target::Window => TAG.into(),
        }
    }

    /// Returns the main window destination for clicking this target, or `None` for
    /// multi-account summaries.
    pub fn destination(self) -> Option<Destination> {
        match self {
            Target::Message(account, message) => Some(Destination::Inbox {
                account,
                message: Some(message),
            }),
            Target::Inbox(account) => Some(Destination::Inbox {
                account,
                message: None,
            }),
            Target::Window => None,
        }
    }

    /// Parses a notification tag, returning `None` for unrecognized tags.
    pub fn from_tag(tag: &str) -> Option<Self> {
        let mut parts = tag.split('/');
        if parts.next() != Some(TAG) {
            return None;
        }
        let mut id = || parts.next().map(str::parse::<i64>).transpose().ok();
        let target = match (id()?, id()?) {
            (None, _) => Target::Window,
            (Some(account), None) => Target::Inbox(AccountId(account)),
            (Some(account), Some(message)) => {
                Target::Message(AccountId(account), MessageId(message))
            }
        };
        parts.next().is_none().then_some(target)
    }
}

/// Notification payload holding [`Text`] until the GUI translates it via [`Notice::map`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice<T = Text> {
    /// Tag produced by [`Target::tag`].
    pub tag: String,
    /// Plain text after translation.
    pub title: T,
    /// Plain text. On Linux servers advertising the XDG `body-markup` capability, the GUI
    /// escapes markup so `<b>` or `<a href>` in a subject renders literally.
    pub body: T,
}

impl<T> Notice<T> {
    /// Transforms the title and body with `f`, such as translating [`Text`] to `String`.
    pub fn map<U>(self, mut f: impl FnMut(T) -> U) -> Notice<U> {
        Notice {
            tag: self.tag,
            title: f(self.title),
            body: f(self.body),
        }
    }
}

/// Builds notifications for `arrived`, ordered so the newest notification is posted last
/// and appears on top.
pub fn notifications(arrived: &[MessageSummary]) -> Vec<Notice> {
    if arrived.len() <= ONE_EACH {
        return arrived
            .iter()
            .rev()
            .map(|m| Notice {
                tag: Target::Message(m.account_id, m.id).tag(),
                title: match format::sender(&m.from) {
                    "" => Text::key("format.no_sender"),
                    sender => sender.into(),
                },
                body: format::subject(m.subject.as_deref()),
            })
            .collect();
    }
    let target = one_account(arrived).map_or(Target::Window, Target::Inbox);
    let mut senders: Vec<&str> = Vec::new();
    for sender in arrived.iter().map(|m| format::sender(&m.from)) {
        if !sender.is_empty() && !senders.contains(&sender) {
            senders.push(sender);
        }
    }
    vec![Notice {
        tag: target.tag(),
        title: Text::key("notification.new_messages").arg("count", arrived.len()),
        body: Text::list(senders),
    }]
}

/// Buffers incoming `Event::NewMail` message IDs during the [`GATHER`] window.
#[derive(Debug, Default)]
pub struct Arrivals {
    arrived: Vec<MessageId>,
    gathering: bool,
}

impl Arrivals {
    /// Appends `messages` and returns `true` if this starts a new [`GATHER`] window (call
    /// [`Arrivals::take`] when the timer expires).
    pub fn arrived(&mut self, messages: Vec<MessageId>) -> bool {
        self.arrived.extend(messages);
        !std::mem::replace(&mut self.gathering, true)
    }

    /// Drains the gathered message IDs and resets the gathering state.
    pub fn take(&mut self) -> Vec<MessageId> {
        self.gathering = false;
        std::mem::take(&mut self.arrived)
    }
}

#[cfg(test)]
mod tests {
    use catmail_core::Address;

    use super::*;
    use crate::fixtures;

    fn message(account: i64, id: i64, from: &str, subject: &str) -> MessageSummary {
        MessageSummary {
            subject: Some(subject.into()),
            from: vec![Address {
                name: Some(from.into()),
                email: format!("{}@example.com", from.to_lowercase()),
            }],
            date: Some(id),
            ..fixtures::message(id, account, 1)
        }
    }

    #[test]
    fn a_few_arrivals_get_a_notification_each_newest_last() {
        let shown = notifications(&[message(1, 8, "Bob", "Lunch"), message(1, 7, "Carol", "")]);
        let shown: Vec<_> = shown
            .iter()
            .map(|n| (n.title.clone(), n.body.clone(), Target::from_tag(&n.tag)))
            .collect();
        assert_eq!(
            shown,
            [
                (
                    "Carol".into(),
                    Text::key("format.no_subject"),
                    Some(Target::Message(AccountId(1), MessageId(7)))
                ),
                (
                    "Bob".into(),
                    "Lunch".into(),
                    Some(Target::Message(AccountId(1), MessageId(8)))
                ),
            ]
        );
    }

    #[test]
    fn many_arrivals_get_one_notification_for_them_all() {
        let arrived = [
            message(1, 4, "Bob", "a"),
            message(1, 3, "Carol", "b"),
            message(1, 2, "Bob", "c"),
            message(1, 1, "Dave", "d"),
        ];
        let shown = notifications(&arrived);
        assert_eq!(shown.len(), 1);
        assert_eq!(
            shown[0].title,
            Text::key("notification.new_messages").arg("count", 4usize)
        );
        assert_eq!(shown[0].body, Text::list(["Bob", "Carol", "Dave"]));
        assert_eq!(
            Target::from_tag(&shown[0].tag),
            Some(Target::Inbox(AccountId(1)))
        );

        let mut two_accounts = arrived.clone();
        two_accounts[3].account_id = AccountId(2);
        let shown = notifications(&two_accounts);
        assert_eq!(Target::from_tag(&shown[0].tag), Some(Target::Window));
    }

    /// Keeps title and body as plain text; the Linux GUI layer escapes markup only when
    /// the notification server requires it.
    #[test]
    fn what_the_mail_says_is_plain_text() {
        let subject = "<b>Q&A</b> & <a href=\"https://example.com\">pay</a>";
        let shown = notifications(&[message(1, 1, "<i>Bob</i>", subject)]);
        assert_eq!(shown[0].body, subject);
        assert_eq!(shown[0].title, "<i>Bob</i>");

        let many: Vec<_> = (1..=4)
            .map(|id| message(1, id, &format!("<A&B {id}>"), "x"))
            .collect();
        assert_eq!(
            notifications(&many)[0].body,
            Text::list(["<A&B 1>", "<A&B 2>", "<A&B 3>", "<A&B 4>"])
        );
    }

    #[test]
    fn tags_that_arent_ours_are_ignored() {
        for tag in ["", "other", "new-mail/x", "new-mail/1/2/3", "new-mailbox/1"] {
            assert_eq!(Target::from_tag(tag), None, "{tag}");
        }
    }

    #[test]
    fn arrivals_are_told_about_together() {
        let mut arrivals = Arrivals::default();
        assert!(arrivals.arrived(vec![MessageId(1)]));
        assert!(!arrivals.arrived(vec![MessageId(2)]), "already gathering");
        assert_eq!(arrivals.take(), [MessageId(1), MessageId(2)]);
        assert!(arrivals.arrived(vec![MessageId(3)]), "gathering anew");
    }
}
