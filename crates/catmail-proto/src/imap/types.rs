use std::collections::BTreeSet;

use catmail_types::{FlagState, FolderRole};

use crate::mime::Headers;

/// Upper-cased IMAP server capabilities (such as `IMAP4REV1`, `AUTH=PLAIN`, `CONDSTORE`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capabilities(BTreeSet<String>);

impl Capabilities {
    pub fn has(&self, capability: &str) -> bool {
        self.0.contains(&capability.to_ascii_uppercase())
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns the server's global `APPEND` size limit (`APPENDLIMIT=<n>`, RFC 7889), if
    /// advertised for all mailboxes.
    ///
    /// Ignores bare `APPENDLIMIT` (which specifies per-mailbox limits in `STATUS`). A limit of `0`
    /// forbids `APPEND` altogether (RFC 7889 §5), unlike SMTP's `SIZE 0`.
    pub fn append_limit(&self) -> Option<u64> {
        self.0
            .iter()
            .find_map(|c| c.strip_prefix("APPENDLIMIT="))
            .and_then(|limit| limit.parse().ok())
    }

    /// Returns the smallest per-command message limit advertised by the server (RFC 9738):
    /// `MESSAGELIMIT=<n>` for all commands, plus `SAVELIMIT=<n>` when `copy` is `true` (`COPY`
    /// and `APPEND`).
    pub fn message_limit(&self, copy: bool) -> Option<u32> {
        self.0
            .iter()
            .filter_map(|c| {
                c.strip_prefix("MESSAGELIMIT=")
                    .or_else(|| c.strip_prefix("SAVELIMIT=").filter(|_| copy))
            })
            .filter_map(|limit| limit.parse().ok())
            .filter(|&limit| limit > 0)
            .min()
    }
}

impl<S: AsRef<str>> FromIterator<S> for Capabilities {
    fn from_iter<I: IntoIterator<Item = S>>(iter: I) -> Self {
        Self(
            iter.into_iter()
                .map(|c| c.as_ref().to_ascii_uppercase())
                .collect(),
        )
    }
}

/// Messages in the selected mailbox whose flags changed during `IDLE` or `NOOP` polling (see
/// [`Session::idle`](crate::imap::Session::idle)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangedFlags {
    /// Changed message UIDs in ascending order (empty if nothing changed).
    Uids(Vec<u32>),
    /// Flags changed, but the server or connection could not determine which UIDs.
    Unknown,
}

impl Default for ChangedFlags {
    fn default() -> Self {
        Self::Uids(Vec::new())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedMailbox {
    /// Mailbox name exactly as returned by the server; pass this value to IMAP commands.
    pub raw_name: String,
    /// Display name decoded from modified UTF-7 to UTF-8 (falls back to `raw_name` if decoding
    /// fails).
    pub name: String,
    pub delimiter: Option<char>,
    /// `false` for `\Noselect` or `\NonExistent` hierarchy nodes.
    pub selectable: bool,
    /// `false` for `\Noinferiors` (no child mailboxes can be created beneath it).
    pub inferiors: bool,
    /// `SPECIAL-USE` attribute (RFC 6154), if advertised.
    pub special_use: Option<FolderRole>,
}

/// Mailbox metadata returned by `EXAMINE` or `SELECT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MailboxStatus {
    pub uidvalidity: u32,
    pub uidnext: Option<u32>,
    pub exists: u32,
    /// `None` when `CONDSTORE` is unavailable or the mailbox reports `NOMODSEQ`.
    pub highest_modseq: Option<u64>,
}

impl MailboxStatus {
    /// Returns `true` if UIDs recorded under `expected` still refer to the same messages
    /// (`expected == Some(self.uidvalidity)`).
    ///
    /// Returns `false` when `expected` is `None`. Callers decide how to handle a new generation;
    /// callers using only current mailbox UIDs need no check.
    pub fn same_generation(&self, expected: Option<u32>) -> bool {
        expected == Some(self.uidvalidity)
    }
}

/// `UIDVALIDITY` and `UIDNEXT` returned by `STATUS`.
///
/// Either field may be `None` (for example, NetEase Coremail replies with an empty `STATUS` list).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UidStatus {
    pub uidvalidity: Option<u32>,
    pub uidnext: Option<u32>,
}

/// Metadata level requested when fetching messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Items {
    Standard,
    /// Include Gmail's `X-GM-MSGID`, `X-GM-THRID`, and `X-GM-LABELS` (`X-GM-EXT-1`).
    ///
    /// Only use in a canonical location mailbox (`All Mail`, `Trash`, or `Spam`); label
    /// mailboxes omit their own label from `X-GM-LABELS`.
    Gmail,
}

/// Message summary fetched for list views.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedMessage {
    pub state: FlagState,
    /// Server `INTERNALDATE` as Unix seconds.
    pub internal_date: Option<i64>,
    pub size: Option<u32>,
    pub headers: Headers,
    pub has_attachments: bool,
    /// Gmail `X-GM-MSGID` and `X-GM-THRID`, populated when using [`Items::Gmail`].
    pub gm_msgid: Option<u64>,
    pub gm_thrid: Option<u64>,
    /// Normalized server preview snippet (RFC 8970 `PREVIEW`) passed through
    /// [`preview_snippet`](crate::mime::preview_snippet).
    ///
    /// `None` if no cached preview was available; `Some(None)` if the server cannot generate one
    /// or nothing remains after stripping.
    pub preview: Option<Option<String>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_limit_is_the_one_for_every_mailbox() {
        let caps = |list: &[&str]| list.iter().collect::<Capabilities>();
        assert_eq!(
            caps(&["IMAP4rev1", "appendlimit=35882577"]).append_limit(),
            Some(35_882_577)
        );
        assert_eq!(caps(&["APPENDLIMIT"]).append_limit(), None, "per mailbox");
        assert_eq!(
            caps(&["APPENDLIMIT=0"]).append_limit(),
            Some(0),
            "no APPEND"
        );
        assert_eq!(caps(&["IMAP4rev1"]).append_limit(), None);
    }
}
