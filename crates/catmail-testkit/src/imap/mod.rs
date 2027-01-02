mod mime;
mod search;
mod wire;

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;

use self::search::{SearchKey, search_key};
use self::wire::{Read, Tok, literal, quote, read_command, tokenize};
use crate::TestCert;
use crate::sasl;
use crate::tls::{Stream, TlsMode, lock};

#[derive(Debug, Clone)]
pub struct FakeMessage {
    pub uid: u32,
    /// Flags in wire form, such as `\Seen` or `$Junk`.
    pub flags: Vec<String>,
    pub modseq: u64,
    /// Raw message bytes; `BODYSTRUCTURE` and body sections are derived from this.
    pub raw: Vec<u8>,
    /// IMAP internal date-time, such as `17-Oct-2026 09:30:01 +0800`.
    pub internal_date: String,
    /// Gmail `X-GM-MSGID`, `X-GM-THRID`, and wire labels (such as `\Inbox` or `Work`).
    /// Assigned when a message first appears in a Gmail location (`0` until then).
    pub gm_msgid: u64,
    pub gm_thrid: u64,
    pub labels: Vec<String>,
}

/// Formats a message timestamp on 17 Oct 2026 starting at 09:30, one second apart per UID.
///
/// Ordering messages newest-first therefore reverses UID order, matching real mail.
fn time_of(uid: u32) -> String {
    let seconds = 9 * 3600 + 30 * 60 + uid;
    assert!(seconds < 24 * 3600, "UID {uid} would arrive the next day");
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

#[derive(Debug, Clone)]
pub struct FakeMailbox {
    /// Mailbox name in IMAP wire encoding (modified UTF-7 for non-ASCII).
    pub name: String,
    /// `LIST` attributes, such as `\Sent` or `\Noselect`.
    pub attributes: Vec<String>,
    /// Hierarchy delimiter returned by `LIST`; defaults to `/`.
    pub delimiter: char,
    pub uidvalidity: u32,
    pub uidnext: u32,
    pub highest_modseq: u64,
    pub messages: Vec<FakeMessage>,
}

impl FakeMailbox {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.into(),
            attributes: Vec::new(),
            delimiter: '/',
            uidvalidity: 1,
            uidnext: 1,
            highest_modseq: 1,
            messages: Vec::new(),
        }
    }

    pub fn with_attribute(mut self, attribute: &str) -> Self {
        self.attributes.push(attribute.into());
        self
    }

    pub fn append(&mut self, raw: &[u8], flags: &[&str]) -> u32 {
        let uid = self.uidnext;
        self.uidnext += 1;
        self.highest_modseq += 1;
        self.messages.push(FakeMessage {
            uid,
            flags: flags.iter().map(|f| f.to_string()).collect(),
            modseq: self.highest_modseq,
            raw: raw.to_vec(),
            internal_date: format!("17-Oct-2026 {} +0800", time_of(uid)),
            gm_msgid: 0,
            gm_thrid: 0,
            labels: Vec::new(),
        });
        uid
    }

    pub fn append_simple(&mut self, subject: &str) -> u32 {
        self.append_text(subject, "Hello\r\n")
    }

    pub fn append_text(&mut self, subject: &str, text: &str) -> u32 {
        let uid = self.uidnext;
        let raw = format!(
            "From: Alice <alice@example.com>\r\nTo: bob@example.com\r\nSubject: {subject}\r\n\
             Date: Sat, 17 Oct 2026 {} +0800\r\nMessage-ID: <{uid}.{subject}@example.com>\r\n\
             \r\n{text}",
            time_of(uid)
        );
        self.append(raw.as_bytes(), &[])
    }

    pub fn message_mut(&mut self, uid: u32) -> &mut FakeMessage {
        self.messages
            .iter_mut()
            .find(|m| m.uid == uid)
            .expect("no such uid")
    }

    pub fn set_flags(&mut self, uid: u32, flags: &[&str]) {
        self.change(uid, |msg| {
            msg.flags = flags.iter().map(|f| f.to_string()).collect();
            true
        });
    }

    /// Sets the message's Gmail labels in wire form (`\Inbox`, `Work`), raising its `MODSEQ`.
    pub fn set_labels(&mut self, uid: u32, labels: &[&str]) {
        self.change(uid, |msg| {
            msg.labels = labels.iter().map(|l| l.to_string()).collect();
            true
        });
    }

    pub fn expunge(&mut self, uid: u32) {
        self.messages.retain(|m| m.uid != uid);
        self.highest_modseq += 1;
    }

    /// Sets or clears `flag` on the message, bumping `MODSEQ` if the flags changed.
    fn change_flag(&mut self, uid: u32, flag: &str, on: bool) -> bool {
        self.change(uid, |msg| toggle(&mut msg.flags, flag, on))
    }

    fn change_label(&mut self, uid: u32, label: &str, on: bool) -> bool {
        self.change(uid, |msg| toggle(&mut msg.labels, label, on))
    }

    /// Applies `edit` to the message and bumps its `MODSEQ` if `edit` reports a change.
    fn change(&mut self, uid: u32, edit: impl FnOnce(&mut FakeMessage) -> bool) -> bool {
        if !edit(self.message_mut(uid)) {
            return false;
        }
        self.highest_modseq += 1;
        let modseq = self.highest_modseq;
        self.message_mut(uid).modseq = modseq;
        true
    }

    /// Removes `\Deleted` messages matching `uids` (or all `\Deleted` messages if `None`) and
    /// returns `* n EXPUNGE` lines.
    fn expunge_deleted(&mut self, uids: Option<&[u32]>) -> String {
        let mut out = String::new();
        // Each EXPUNGE shifts later sequence numbers, so emit them from highest to lowest.
        for i in (0..self.messages.len()).rev() {
            let msg = &self.messages[i];
            if has(&msg.flags, "\\Deleted") && uids.is_none_or(|uids| uids.contains(&msg.uid)) {
                self.messages.remove(i);
                out += &format!("* {} EXPUNGE\r\n", i + 1);
            }
        }
        if !out.is_empty() {
            self.highest_modseq += 1;
        }
        out
    }

    fn has_attribute(&self, attribute: &str) -> bool {
        self.attributes
            .iter()
            .any(|a| a.eq_ignore_ascii_case(attribute))
    }

    /// Returns `true` if this mailbox stores messages on Gmail (`All Mail`, `Trash`, or `Spam`).
    pub fn is_location(&self) -> bool {
        ["\\All", "\\Trash", "\\Junk"]
            .iter()
            .any(|a| self.has_attribute(a))
    }

    /// Returns the Gmail label represented by this mailbox in wire form.
    ///
    /// Returns `None` for storage locations, `\Noselect` folders, and Starred (which maps
    /// to `\Flagged`).
    fn label(&self) -> Option<String> {
        if self.is_location() || self.has_attribute("\\Noselect") || self.has_attribute("\\Flagged")
        {
            return None;
        }
        let system = [
            ("\\Sent", "\\Sent"),
            ("\\Drafts", "\\Draft"),
            ("\\Important", "\\Important"),
        ];
        Some(if self.name == "INBOX" {
            "\\Inbox".into()
        } else {
            system
                .iter()
                .find(|(attribute, _)| self.has_attribute(attribute))
                .map_or_else(|| self.name.clone(), |(_, label)| label.to_string())
        })
    }

    /// Returns `true` if `msg` in All Mail should appear in this Gmail label mailbox.
    fn shows(&self, msg: &FakeMessage) -> bool {
        if self.has_attribute("\\Flagged") {
            return has(&msg.flags, "\\Flagged");
        }
        self.label().is_some_and(|label| has(&msg.labels, &label))
    }

    /// Simulates a mailbox rebuild by setting `uidvalidity` and renumbering UIDs from 1.
    pub fn reset_uidvalidity(&mut self, uidvalidity: u32) {
        self.uidvalidity = uidvalidity;
        for (i, msg) in self.messages.iter_mut().enumerate() {
            msg.uid = i as u32 + 1;
        }
        self.uidnext = self.messages.len() as u32 + 1;
        self.highest_modseq += 1;
    }
}

/// Fault-injection settings that control how [`FakeImap`] deviates from a standard server.
#[derive(Debug, Clone)]
pub struct Faults {
    /// Advertise `CONDSTORE` and report `MODSEQ` values.
    pub condstore: bool,
    /// Advertise `AUTH=PLAIN` (when `false`, only `LOGIN` is advertised for password auth).
    pub auth_plain: bool,
    /// Advertise `AUTH=XOAUTH2`, treating `password` as the valid access token.
    pub auth_xoauth2: bool,
    /// Reject invalid `XOAUTH2` tokens using Gmail's two-step flow: send a JSON challenge
    /// (expecting an empty response), then `NO` (or `BAD` on a non-empty response). When
    /// `false`, reply with `NO` immediately (Exchange behavior).
    pub xoauth2_challenge: bool,
    /// Close the connection without replying when the `n`-th header `FETCH` arrives
    /// (1-based across connections). Fires once.
    pub drop_on_fetch: Option<usize>,
    /// Leave header `FETCH` commands unanswered while keeping the connection open.
    pub hang_on_fetch: bool,
    /// Hold each header `FETCH` until a semaphore permit is available.
    pub fetch_gate: Option<Arc<Semaphore>>,
    /// Close the connection without replying when the `n`-th body `FETCH` (`BODY.PEEK[]`
    /// or `BODY.PEEK[<section>]`) arrives (1-based across connections). Fires once.
    pub drop_on_body_fetch: Option<usize>,
    /// Leave body `FETCH` commands unanswered while keeping the connection open.
    pub hang_on_body_fetch: bool,
    /// Hold each body `FETCH` until a semaphore permit is available.
    pub body_fetch_gate: Option<Arc<Semaphore>>,
    /// Reply to `BODY.PEEK[<section>]` with `NIL`, simulating an unreadable part.
    pub nil_sections: bool,
    /// Reply with `NIL` only for the listed body section specs.
    pub nil_parts: Vec<&'static str>,
    /// Reply to this many body `UID FETCH` commands with only `OK` (no `FETCH` data),
    /// simulating a UID missing from the session's view.
    pub empty_body_fetches: usize,
    /// Refuse body `FETCH` commands for these UIDs with `NO` every time.
    pub refuse_body_fetch: Vec<u32>,
    /// Refuse with `NO` any `FETCH` requesting more than one body section.
    pub refuse_several_sections: bool,
    /// Refuse every body `FETCH` with `NO <text>` (for example, NetEase's `Fetch volume limit exceed`).
    pub body_fetch_refusal: Option<String>,
    /// Send every `FETCH` response twice.
    pub duplicate_fetch: bool,
    /// Report `RFC822.SIZE` one byte larger than the raw message length.
    pub inexact_sizes: bool,
    /// Return `FETCH` responses in descending UID order.
    pub reverse_fetch: bool,
    /// Interleave unsolicited `* 1 FETCH (FLAGS ...)` lines without UIDs and append `* n EXISTS`.
    pub unsolicited: bool,
    /// After `OK Begin TLS`, append a forged plaintext `* CAPABILITY` line.
    pub inject_after_starttls: bool,
    /// Reject every login attempt.
    pub reject_login: bool,
    /// Refuse every login with `NO <text>` even with valid credentials (for example, Gmail's
    /// bandwidth-limit alert).
    pub login_refusal: Option<String>,
    /// Send a `* PREAUTH` greeting so the connection starts authenticated.
    pub preauth: bool,
    /// Advertise and respond to `ID` (RFC 2971).
    pub id: bool,
    /// Refuse every `ID` command with `NO <text>`.
    pub id_refusal: Option<String>,
    /// Refuse `EXAMINE` and `SELECT` until the connection sends `ID` (NetEase behavior).
    pub require_id: bool,
    /// Refuse `EXAMINE` and `SELECT` for this mailbox name with `NO [UNAVAILABLE]`.
    pub refuse_open: Option<String>,
    /// Replace the first untagged response line containing this substring with unparseable
    /// output (for example, `"* SEARCH"` or `"* LIST"`). Fires once.
    pub garble: Option<String>,
    /// Omit the first untagged response line containing this substring. Fires once.
    pub omit: Option<String>,
    /// Leave these UIDs out of every `SEARCH` response.
    pub search_hides: Vec<u32>,
    /// Name these UIDs in every `SEARCH` response, whatever was asked.
    pub search_adds: Vec<u32>,
    /// Answer a search that finds nothing with `OK` alone, without a `SEARCH` response (as
    /// iCloud does).
    pub silent_empty_search: bool,
    /// Split each `FETCH` response into two lines: `UID`/`FLAGS`/`MODSEQ` first, then `UID`
    /// and the remaining items.
    pub split_fetch: bool,
    /// Send an unparseable `BODYSTRUCTURE` for these UIDs on every `FETCH` while keeping
    /// the rest of the response valid.
    pub broken_bodystructure: Vec<u32>,
    /// Send `FLAGS NIL` for these UIDs on every `FETCH`.
    pub broken_flags: Vec<u32>,
    /// Send `INTERNALDATE NIL` for these UIDs on every `FETCH`.
    pub no_internal_date: Vec<u32>,
    /// Advertise `IMAP4rev2` (RFC 9051) instead of `IMAP4rev1`.
    pub imap4rev2_only: bool,
    /// Advertise `UIDPLUS` and include `APPENDUID` in `APPEND` responses.
    pub uidplus: bool,
    /// Refuse this many `APPEND` commands with `NO` before accepting `APPEND` again.
    pub reject_appends: usize,
    /// Refuse `APPEND` literals with `NO` immediately instead of sending `+` (Dovecot
    /// quota or storage failure behavior).
    pub reject_append_literal: bool,
    /// Store the next `APPEND` message, then close the connection without replying so the
    /// client cannot tell whether it succeeded. Fires once.
    pub drop_after_append: bool,
    /// Store the next `APPEND` message and emit an unparseable line before `OK`. Fires once.
    pub garble_append: bool,
    /// Advertise `MOVE` (when `false`, clients must `COPY`, set `\Deleted`, and expunge).
    pub move_command: bool,
    /// Refuse `STORE`, `COPY`, and `MOVE` with `NO <text>` (for example, `[CANNOT] Permission denied`).
    pub refuse_changes: Option<String>,
    /// Refuse this many `STORE`, `COPY`, and `MOVE` commands with `NO [CANNOT] Refused`
    /// before succeeding again.
    pub refuse_next_changes: usize,
    /// Execute the next `STORE`, `COPY`, `MOVE`, or `EXPUNGE`, then close the connection
    /// without replying. Fires once.
    pub drop_after_change: bool,
    /// Close the connection when the next `STORE`, `COPY`, `MOVE`, or `EXPUNGE` arrives,
    /// without executing it. Fires once.
    pub drop_before_change: bool,
    /// Execute the next `EXPUNGE` or `UID EXPUNGE`, then close the connection without
    /// replying. Fires once.
    pub drop_after_expunge: bool,
    /// Before the next `UID COPY` runs, append `(mailbox, raw)` to simulate concurrent
    /// delivery. Fires once.
    pub deliver_before_copy: Option<(String, Vec<u8>)>,
    /// Override `[COPYUID ...]` on `COPY` and `MOVE` with `[COPYUID <this>]` (for example,
    /// `"1 1:4294967295 1:4294967295"`).
    pub forged_copyuid: Option<String>,
    /// Advertise `IDLE` and stream changes to the selected mailbox while idling.
    pub idle: bool,
    /// Advertise `APPENDLIMIT=<n>` (RFC 7889); larger `APPEND` commands are still accepted.
    pub append_limit: Option<u64>,
    /// Accept `IDLE` with `+ idling`, then close the connection immediately.
    pub drop_on_idle: bool,
    /// Accept `IDLE` with `+ idling`, then immediately terminate it with `OK` before the
    /// client sends `DONE`.
    pub end_idle_early: bool,
    /// Accept `IDLE` with `+ idling`, then send an unparseable line.
    pub garble_idle: bool,
    /// Refuse every `IDLE` with `NO <text>`.
    pub idle_refusal: Option<String>,
    /// Accept `IDLE`, then close the connection with `* BYE <text>`.
    pub bye_on_idle: Option<String>,
    /// Refuse every `NOOP` with `NO <text>`.
    pub noop_refusal: Option<String>,
    /// Close the connection on every `NOOP` with `* BYE <text>`.
    pub bye_on_noop: Option<String>,
    /// Emit an unparseable line before `OK` on every `NOOP`.
    pub garble_noop: bool,
    /// Hold every command starting with `prefix` until a semaphore permit is available.
    ///
    /// Commands are logged before waiting; an already-waiting command stays blocked even
    /// if the gate is cleared later.
    pub gate: Option<(String, Arc<Semaphore>)>,
    /// Close this many incoming connections before sending the greeting.
    pub refuse_connections: usize,
    /// Execute the next `CREATE`, `RENAME`, or `DELETE`, then close the connection without
    /// replying. Fires once.
    pub drop_after_mailbox_change: bool,
    /// Reply to `STATUS` with an empty item list (`* STATUS "INBOX" ()`), matching NetEase.
    pub bare_status: bool,
    /// Omit `UIDNEXT` from `EXAMINE` and `SELECT` responses, matching NetEase.
    pub no_uidnext: bool,
    /// Refuse every `SEARCH` that specifies a `CHARSET` with `NO [BADCHARSET (US-ASCII)]`.
    pub refuse_search_charset: bool,
    /// Match every message in `UID SEARCH` when the query contains text terms (`TEXT`,
    /// `BODY`, `HEADER`, or `X-GM-RAW`).
    pub search_ignores_text: bool,
    /// Simulate QQ Mail: greet with `QQMail XMIMAP4Server ready`, match all messages on
    /// `UID SEARCH TEXT`, and accept `{n}` literals in `UID SEARCH`.
    pub qq_mail: bool,
    /// Greet with `Coremail System IMap Server Ready(fake)`.
    pub coremail: bool,
    /// Close an idle non-`IDLE` connection without replying after this duration without a command.
    pub idle_timeout: Option<Duration>,
    /// Advertise `PREVIEW` (RFC 8970) and generate previews according to [`Previews`].
    pub preview: Option<Previews>,
    /// Advertise `LITERAL+` (RFC 7888) so clients may send literals of any size without `+`.
    /// When both `literal_plus` and `literal_minus` are `false`, non-synchronizing literals
    /// close the connection.
    pub literal_plus: bool,
    /// Advertise `LITERAL-` (RFC 7888), allowing non-synchronizing literals up to 4096 bytes.
    pub literal_minus: bool,
    /// Advertise `MESSAGELIMIT=<n>` (RFC 9738) and enforce it on non-Gmail accounts.
    ///
    /// `UID SEARCH`, `UID FETCH`, `UID STORE`, `UID MOVE`, and `UID EXPUNGE` process at most
    /// `n` messages from the highest UID down and return `OK [MESSAGELIMIT <n> <LastUID>]`.
    /// `UID COPY` refuses batches exceeding `n` with `NO [MESSAGELIMIT <n>]`. `UID SEARCH`
    /// counts messages within its `UID` filter even when other keys do not match.
    pub message_limit: Option<u32>,
    /// Enforce `message_limit` without advertising `MESSAGELIMIT=<n>` (RFC 9738 §4.2),
    /// simulating a server that caps commands without telling the client the batch size.
    pub hide_message_limit: bool,
    /// Omit `<LastUID>` from `[MESSAGELIMIT <n>]` responses, as RFC 9738 allows when the
    /// server does not know it.
    pub message_limit_without_uid: bool,
    /// Emit `[MESSAGELIMIT 0 0]` instead of valid nonzero values to simulate a broken server.
    pub message_limit_zero: bool,
    /// Allow this many `UID COPY` commands, then refuse subsequent ones with
    /// `NO [OVERQUOTA] Quota exceeded`.
    pub refuse_copies_after: Option<usize>,
}

/// Controls how [`FakeImap`] answers `PREVIEW` requests (see [`Faults::preview`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Previews {
    /// Generate previews on demand; requests with `LAZY` return `NIL`.
    OnDemand,
    /// Pre-generate previews on arrival so `LAZY` requests also return them.
    AtHand,
    /// Like `OnDemand`, but refuse non-`LAZY` `PREVIEW` requests with `NO`.
    Refused,
}

impl Default for Faults {
    fn default() -> Self {
        Self {
            condstore: true,
            auth_plain: false,
            auth_xoauth2: false,
            xoauth2_challenge: false,
            drop_on_fetch: None,
            hang_on_fetch: false,
            fetch_gate: None,
            drop_on_body_fetch: None,
            hang_on_body_fetch: false,
            body_fetch_gate: None,
            nil_sections: false,
            nil_parts: Vec::new(),
            empty_body_fetches: 0,
            refuse_body_fetch: Vec::new(),
            refuse_several_sections: false,
            body_fetch_refusal: None,
            duplicate_fetch: false,
            inexact_sizes: false,
            reverse_fetch: false,
            unsolicited: false,
            inject_after_starttls: false,
            reject_login: false,
            login_refusal: None,
            preauth: false,
            id: true,
            id_refusal: None,
            require_id: false,
            refuse_open: None,
            garble: None,
            omit: None,
            search_hides: Vec::new(),
            search_adds: Vec::new(),
            silent_empty_search: false,
            split_fetch: false,
            broken_bodystructure: Vec::new(),
            broken_flags: Vec::new(),
            no_internal_date: Vec::new(),
            imap4rev2_only: false,
            uidplus: true,
            reject_appends: 0,
            reject_append_literal: false,
            drop_after_append: false,
            garble_append: false,
            move_command: true,
            refuse_changes: None,
            refuse_next_changes: 0,
            drop_after_change: false,
            drop_before_change: false,
            drop_after_expunge: false,
            deliver_before_copy: None,
            forged_copyuid: None,
            idle: true,
            append_limit: None,
            drop_on_idle: false,
            end_idle_early: false,
            garble_idle: false,
            idle_refusal: None,
            bye_on_idle: None,
            noop_refusal: None,
            bye_on_noop: None,
            garble_noop: false,
            gate: None,
            refuse_connections: 0,
            drop_after_mailbox_change: false,
            bare_status: false,
            no_uidnext: false,
            refuse_search_charset: false,
            search_ignores_text: false,
            qq_mail: false,
            coremail: false,
            idle_timeout: None,
            preview: None,
            literal_plus: false,
            literal_minus: false,
            message_limit: None,
            hide_message_limit: false,
            message_limit_without_uid: false,
            message_limit_zero: false,
            refuse_copies_after: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoggedCommand {
    pub tls: bool,
    /// Command line without its tag, with literals inlined.
    pub line: String,
}

fn has(list: &[String], item: &str) -> bool {
    list.iter().any(|i| i.eq_ignore_ascii_case(item))
}

/// Adds or removes `item` in `list` case-insensitively, returning `true` if `list` changed.
fn toggle(list: &mut Vec<String>, item: &str, on: bool) -> bool {
    if has(list, item) == on {
        return false;
    }
    if on {
        list.push(item.to_owned());
    } else {
        list.retain(|i| !i.eq_ignore_ascii_case(item));
    }
    true
}

#[derive(Debug)]
pub struct ServerState {
    pub username: String,
    pub password: String,
    pub mailboxes: Vec<FakeMailbox>,
    /// Subscribed mailbox names in wire form.
    pub subscriptions: BTreeSet<String>,
    /// Enables Gmail `X-GM-EXT-1` simulation (see [`ServerState::gmail`]).
    pub gmail: bool,
    next_gm_msgid: u64,
    pub faults: Faults,
    pub log: Vec<LoggedCommand>,
    /// Total connections accepted.
    pub connections: usize,
    /// Currently open connections.
    pub open_connections: usize,
    header_fetches: usize,
    body_fetches: usize,
    /// Number of literals for which the server sent a `+` continuation prompt.
    pub synchronized_literals: usize,
    /// Connections with ID `<= dropped_through` close on their next command.
    dropped_through: usize,
    /// Connections with ID `<= silenced_through` stop replying and stay open.
    silenced_through: usize,
}

impl ServerState {
    pub fn new(username: &str, password: &str) -> Self {
        Self {
            username: username.into(),
            password: password.into(),
            mailboxes: vec![FakeMailbox::new("INBOX")],
            subscriptions: BTreeSet::new(),
            gmail: false,
            next_gm_msgid: 1_850_000_000_000_000_001,
            faults: Faults::default(),
            log: Vec::new(),
            connections: 0,
            open_connections: 0,
            header_fetches: 0,
            body_fetches: 0,
            synchronized_literals: 0,
            dropped_through: 0,
            silenced_through: 0,
        }
    }

    /// Creates server state for `username` using `AUTH=XOAUTH2`, with `token` as the valid
    /// access token.
    pub fn xoauth2(username: &str, token: &str) -> Self {
        let mut state = Self::new(username, token);
        state.faults.auth_xoauth2 = true;
        state
    }

    /// Creates a Gmail-mode server matching real Gmail behavior (`docs/architecture/labels.md`).
    ///
    /// All Mail, Trash, and Spam store messages; `INBOX` and other mailboxes act as labels
    /// rebuilt from All Mail before each command, each maintaining independent UIDs. Tests
    /// should modify messages in All Mail, Trash, or Spam (using
    /// [`FakeMailbox::append_simple`] and [`FakeMailbox::set_labels`]); edits made directly
    /// in a label mailbox are overwritten. Commands on a label mailbox act on the underlying
    /// message in its storage location: flags are shared, `\Deleted` removes only the label
    /// (except in Drafts, where it expunges the message), and moving between locations
    /// preserves `X-GM-MSGID`. All Mail takes no `\Deleted`, so nothing is expunged in it:
    /// a message is deleted for good in Trash or Spam.
    pub fn gmail(username: &str, password: &str) -> Self {
        let mut state = Self::new(username, password);
        state.gmail = true;
        // Match Gmail's advertised LITERAL- capability.
        state.faults.literal_minus = true;
        let mailbox =
            |name: &str, attribute: &str| FakeMailbox::new(name).with_attribute(attribute);
        state.mailboxes.extend([
            mailbox("[Gmail]", "\\Noselect"),
            mailbox("[Gmail]/All Mail", "\\All"),
            mailbox("[Gmail]/Drafts", "\\Drafts"),
            mailbox("[Gmail]/Important", "\\Important"),
            mailbox("[Gmail]/Sent Mail", "\\Sent"),
            mailbox("[Gmail]/Spam", "\\Junk"),
            mailbox("[Gmail]/Starred", "\\Flagged"),
            mailbox("[Gmail]/Trash", "\\Trash"),
        ]);
        state
    }

    pub fn all_mail(&mut self) -> &mut FakeMailbox {
        let i = self.all_mail_index().expect("a Gmail server has All Mail");
        &mut self.mailboxes[i]
    }

    fn all_mail_index(&self) -> Option<usize> {
        self.mailboxes
            .iter()
            .position(|mb| mb.has_attribute("\\All"))
    }

    /// Assigns `X-GM-MSGID` and `X-GM-THRID` to new messages in Gmail storage locations and
    /// rebuilds every label mailbox from All Mail, preserving existing UIDs for retained labels.
    fn refresh_labels(&mut self) {
        if !self.gmail {
            return;
        }
        for mb in self.mailboxes.iter_mut().filter(|mb| mb.is_location()) {
            for msg in mb.messages.iter_mut().filter(|m| m.gm_msgid == 0) {
                msg.gm_msgid = self.next_gm_msgid;
                msg.gm_thrid = self.next_gm_msgid;
                self.next_gm_msgid += 1;
            }
        }
        let Some(all) = self.all_mail_index() else {
            return;
        };
        let all_mail = self.mailboxes[all].clone();
        for mb in &mut self.mailboxes {
            if mb.is_location() || mb.has_attribute("\\Noselect") {
                continue;
            }
            let before = std::mem::take(&mut mb.messages);
            let mut kept: Vec<FakeMessage> = Vec::new();
            for old in &before {
                if let Some(msg) = all_mail
                    .messages
                    .iter()
                    .find(|m| m.gm_msgid == old.gm_msgid && mb.shows(m))
                {
                    kept.push(FakeMessage {
                        uid: old.uid,
                        ..msg.clone()
                    });
                }
            }
            let mut uidnext = mb.uidnext;
            for msg in all_mail.messages.iter().filter(|m| mb.shows(m)) {
                if !kept.iter().any(|k| k.gm_msgid == msg.gm_msgid) {
                    kept.push(FakeMessage {
                        uid: uidnext,
                        ..msg.clone()
                    });
                    uidnext += 1;
                }
            }
            mb.uidnext = uidnext;
            let same = kept.len() == before.len()
                && kept
                    .iter()
                    .zip(&before)
                    .all(|(a, b)| (a.uid, &a.flags, a.modseq) == (b.uid, &b.flags, b.modseq));
            // Match All Mail's MODSEQ whenever a label mailbox changes so CHANGEDSINCE detects it.
            if !same {
                mb.highest_modseq = mb.highest_modseq.max(all_mail.highest_modseq);
            }
            mb.messages = kept;
        }
    }

    /// Returns `(mailbox_index, message_index)` for the Gmail storage location holding `gm_msgid`.
    fn locate(&self, gm_msgid: u64) -> Option<(usize, usize)> {
        self.mailboxes.iter().enumerate().find_map(|(i, mb)| {
            mb.is_location()
                .then(|| mb.messages.iter().position(|m| m.gm_msgid == gm_msgid))
                .flatten()
                .map(|at| (i, at))
        })
    }

    /// Moves `gm_msgid` to storage location `to` under a new UID, stripping `\Inbox` in Trash
    /// and `\Inbox` plus `\Important` in Spam.
    fn relocate(&mut self, gm_msgid: u64, to: usize) {
        let Some((from, at)) = self.locate(gm_msgid) else {
            return;
        };
        if from == to {
            return;
        }
        let mut msg = self.mailboxes[from].messages.remove(at);
        self.mailboxes[from].highest_modseq += 1;
        let target = &mut self.mailboxes[to];
        let dropped: &[&str] = if target.has_attribute("\\Trash") {
            &["\\Inbox"]
        } else if target.has_attribute("\\Junk") {
            &["\\Inbox", "\\Important"]
        } else {
            &[]
        };
        msg.labels
            .retain(|l| !dropped.iter().any(|d| d.eq_ignore_ascii_case(l)));
        target.highest_modseq += 1;
        msg.uid = target.uidnext;
        msg.modseq = target.highest_modseq;
        target.uidnext += 1;
        target.messages.push(msg);
    }

    /// Moves the message at `uid` from location `from` to location `to` and returns its new UID.
    pub fn move_message(&mut self, from: &str, uid: u32, to: &str) -> u32 {
        self.refresh_labels();
        let gm_msgid = self.mailbox_mut(from).message_mut(uid).gm_msgid;
        let to = self.find(to).unwrap_or_else(|| panic!("no mailbox {to}"));
        self.relocate(gm_msgid, to);
        self.mailboxes[to].uidnext - 1
    }

    /// Adds or removes `label` on `gm_msgid`; `\Starred` maps to the `\Flagged` flag.
    fn change_label(&mut self, gm_msgid: u64, label: &str, on: bool) {
        let Some((i, at)) = self.locate(gm_msgid) else {
            return;
        };
        let mb = &mut self.mailboxes[i];
        let uid = mb.messages[at].uid;
        if label.eq_ignore_ascii_case("\\Starred") {
            mb.change_flag(uid, "\\Flagged", on);
        } else {
            mb.change_label(uid, label, on);
        }
    }

    pub fn mailbox_mut(&mut self, name: &str) -> &mut FakeMailbox {
        self.mailboxes
            .iter_mut()
            .find(|m| m.name == name)
            .unwrap_or_else(|| panic!("no mailbox {name}"))
    }

    /// Removes and returns a mailbox. On Gmail this hides it from IMAP, as its settings can;
    /// push it back to `mailboxes` to show it again.
    pub fn take_mailbox(&mut self, name: &str) -> FakeMailbox {
        let at = self.mailboxes.iter().position(|m| m.name == name);
        self.mailboxes
            .remove(at.unwrap_or_else(|| panic!("no mailbox {name}")))
    }

    /// Marks all open connections to close on their next command or `IDLE` tick.
    pub fn drop_open_connections(&mut self) {
        self.dropped_through = self.connections;
    }

    /// Silences all open connections (including `IDLE`) without closing them, simulating
    /// half-open TCP drops.
    pub fn silence_open_connections(&mut self) {
        self.silenced_through = self.connections;
    }

    pub fn inbox(&mut self) -> &mut FakeMailbox {
        self.mailbox_mut("INBOX")
    }

    /// Holds every header `FETCH` until the returned semaphore receives a permit (`fetch_gate`).
    pub fn hold_fetches(&mut self) -> Arc<Semaphore> {
        let gate = Arc::new(Semaphore::new(0));
        self.faults.fetch_gate = Some(gate.clone());
        gate
    }

    /// Holds every body `FETCH` until the returned semaphore receives a permit (`body_fetch_gate`).
    pub fn hold_body_fetches(&mut self) -> Arc<Semaphore> {
        let gate = Arc::new(Semaphore::new(0));
        self.faults.body_fetch_gate = Some(gate.clone());
        gate
    }

    /// Holds every command starting with `prefix` until the returned semaphore receives a permit (`gate`).
    pub fn hold(&mut self, prefix: &str) -> Arc<Semaphore> {
        let gate = Arc::new(Semaphore::new(0));
        self.faults.gate = Some((prefix.into(), gate.clone()));
        gate
    }

    /// Returns the total number of header `FETCH` commands received, including those held at `fetch_gate`.
    pub fn header_fetches(&self) -> usize {
        self.header_fetches
    }

    /// Returns the total number of body `FETCH` commands received, including those held at `body_fetch_gate`.
    pub fn body_fetches(&self) -> usize {
        self.body_fetches
    }

    /// Returns how many logged commands start with `prefix` (such as `IDLE` or `LIST`).
    pub fn received(&self, prefix: &str) -> usize {
        self.log
            .iter()
            .filter(|c| c.line.starts_with(prefix))
            .count()
    }

    /// Returns all mailbox names in wire form.
    pub fn mailbox_names(&self) -> Vec<String> {
        self.mailboxes.iter().map(|m| m.name.clone()).collect()
    }

    /// Handles `CREATE`, creating an empty mailbox (or a Gmail label) with a fresh
    /// `UIDVALIDITY` and its parent's hierarchy delimiter.
    fn create(&mut self, name: &str) -> Result<(), &'static str> {
        if self.find(name).is_some() {
            return Err("[ALREADYEXISTS] Mailbox already exists");
        }
        let mut mailbox = FakeMailbox::new(name);
        if let Some(parent) = self
            .mailboxes
            .iter()
            .filter(|m| under(name, &m.name, m.delimiter))
            .max_by_key(|m| m.name.len())
        {
            mailbox.delimiter = parent.delimiter;
        }
        mailbox.uidvalidity = self
            .mailboxes
            .iter()
            .map(|m| m.uidvalidity)
            .max()
            .unwrap_or(0)
            + 1;
        self.mailboxes.push(mailbox);
        Ok(())
    }

    /// Returns `true` if the mailbox cannot be renamed or deleted (`INBOX` or a Gmail location).
    fn fixed(&self, i: usize) -> bool {
        let mb = &self.mailboxes[i];
        mb.name == "INBOX" || mb.is_location() && self.gmail
    }

    /// Handles `RENAME`, renaming the mailbox and its descendants while keeping `UIDVALIDITY`.
    ///
    /// On Gmail, also renames the corresponding label on all stored messages.
    fn rename(&mut self, from: &str, to: &str) -> Result<(), &'static str> {
        let Some(i) = self.find(from) else {
            return Err("[NONEXISTENT] Mailbox doesn't exist");
        };
        if self.fixed(i) {
            return Err("[CANNOT] Can't rename this mailbox");
        }
        if self.find(to).is_some() {
            return Err("[ALREADYEXISTS] Target mailbox already exists");
        }
        let d = self.mailboxes[i].delimiter;
        let renamed = |name: &str| {
            (name == from || under(name, from, d)).then(|| format!("{to}{}", &name[from.len()..]))
        };
        for mb in &mut self.mailboxes {
            if let Some(name) = renamed(&mb.name) {
                mb.name = name;
            }
        }
        if self.gmail {
            for mb in self.mailboxes.iter_mut().filter(|mb| mb.is_location()) {
                for uid in mb.messages.iter().map(|m| m.uid).collect::<Vec<_>>() {
                    mb.change(uid, |msg| {
                        let mut changed = false;
                        for label in &mut msg.labels {
                            if let Some(name) = renamed(label) {
                                *label = name;
                                changed = true;
                            }
                        }
                        changed
                    });
                }
            }
        }
        Ok(())
    }

    /// Handles `DELETE`: converts a non-empty parent mailbox to `\Noselect`, or removes it if
    /// it has no children (RFC 3501 §6.3.4).
    ///
    /// On Gmail, also removes the deleted label from all messages.
    fn delete(&mut self, name: &str) -> Result<(), &'static str> {
        let Some(i) = self.find(name) else {
            return Err("[NONEXISTENT] Mailbox doesn't exist");
        };
        if self.fixed(i) {
            return Err("[CANNOT] Can't delete this mailbox");
        }
        let mb = &self.mailboxes[i];
        let inferiors = self
            .mailboxes
            .iter()
            .any(|m| under(&m.name, &mb.name, mb.delimiter));
        if inferiors && mb.has_attribute("\\Noselect") {
            return Err("[CANNOT] Mailbox has children");
        }
        if self.gmail
            && let Some(label) = mb.label()
        {
            for location in self.mailboxes.iter_mut().filter(|mb| mb.is_location()) {
                for uid in location.messages.iter().map(|m| m.uid).collect::<Vec<_>>() {
                    location.change_label(uid, &label, false);
                }
            }
        }
        if inferiors {
            let mb = &mut self.mailboxes[i];
            mb.messages.clear();
            mb.attributes.push("\\Noselect".into());
        } else {
            self.mailboxes.remove(i);
        }
        Ok(())
    }

    fn find(&self, name: &str) -> Option<usize> {
        self.mailboxes.iter().position(|m| {
            m.name == name || (name.eq_ignore_ascii_case("INBOX") && m.name == "INBOX")
        })
    }
}

/// A running fake IMAP server. Dropping it stops the accept loop.
pub struct FakeImap {
    addr: SocketAddr,
    state: Arc<Mutex<ServerState>>,
    task: JoinHandle<()>,
}

impl Drop for FakeImap {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeImap {
    /// Starts a plaintext IMAP server on `127.0.0.1`.
    pub async fn start(state: ServerState) -> Self {
        Self::spawn(state, TlsMode::None, None).await
    }

    /// Starts an implicit-TLS IMAP server.
    pub async fn start_tls(state: ServerState, cert: &TestCert) -> Self {
        Self::spawn(state, TlsMode::Implicit, Some(cert.clone())).await
    }

    /// Starts a plaintext IMAP server with `STARTTLS`; `LOGIN` is refused until TLS starts.
    pub async fn start_starttls(state: ServerState, cert: &TestCert) -> Self {
        Self::spawn(state, TlsMode::StartTls, Some(cert.clone())).await
    }

    async fn spawn(state: ServerState, mode: TlsMode, cert: Option<TestCert>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local addr");
        let state = Arc::new(Mutex::new(state));
        let task = tokio::spawn({
            let state = state.clone();
            async move {
                while let Ok((tcp, _)) = listener.accept().await {
                    let state = state.clone();
                    let cert = cert.clone();
                    tokio::spawn(async move {
                        let id = {
                            let mut st = lock(&state);
                            st.connections += 1;
                            st.open_connections += 1;
                            st.connections
                        };
                        let result = match (mode, &cert) {
                            (TlsMode::Implicit, Some(cert)) => {
                                match cert.acceptor().accept(tcp).await {
                                    Ok(tls) => {
                                        serve(Box::new(tls), id, true, mode, None, state.clone())
                                            .await
                                    }
                                    Err(e) => Err(e),
                                }
                            }
                            _ => serve(Box::new(tcp), id, false, mode, cert, state.clone()).await,
                        };
                        lock(&state).open_connections -= 1;
                        if let Err(e) = result {
                            tracing::debug!(error = %e, "fake IMAP connection ended");
                        }
                    });
                }
            }
        });
        Self { addr, state, task }
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn state(&self) -> MutexGuard<'_, ServerState> {
        lock(&self.state)
    }

    /// Returns logged commands starting from index `start`, without tags.
    pub fn commands_since(&self, start: usize) -> Vec<String> {
        self.state().log[start..]
            .iter()
            .map(|c| c.line.clone())
            .collect()
    }

    /// Polls every 5 ms until `ready` returns `true` for the server state, panicking after
    /// 10 seconds.
    pub async fn wait_until(&self, ready: impl Fn(&ServerState) -> bool) {
        let poll = async {
            while !ready(&self.state()) {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        };
        if tokio::time::timeout(std::time::Duration::from_secs(10), poll)
            .await
            .is_err()
        {
            panic!("the server never got into the state waited for");
        }
    }
}

struct Session {
    id: usize,
    tls: bool,
    mode: TlsMode,
    authenticated: bool,
    /// Selected mailbox name (stored by name because renames or deletes shift
    /// `ServerState::mailboxes` indices).
    selected: Option<String>,
    /// `true` when opened via `SELECT`, `false` via `EXAMINE`.
    writable: bool,
    condstore_enabled: bool,
    /// `true` after the connection has sent `ID`.
    identified: bool,
    /// Snapshot of the selected mailbox last reported to this connection.
    view: Option<View>,
}

impl Session {
    fn selected_index(&self, st: &ServerState) -> Option<usize> {
        st.find(self.selected.as_deref()?)
    }

    fn mailbox<'a>(&self, st: &'a ServerState) -> Option<&'a FakeMailbox> {
        self.selected_index(st).map(|i| &st.mailboxes[i])
    }
}

/// Tracks a session's last-known view of its selected mailbox.
///
/// Concurrent changes are reported per IMAP rules: new arrivals on any command, and
/// expunges or flag updates during `IDLE` and `NOOP`.
#[derive(Debug, Clone, PartialEq)]
struct View {
    uidvalidity: u32,
    /// `(uid, flags)` pairs in mailbox sequence order.
    messages: Vec<(u32, Vec<String>)>,
}

impl View {
    fn of(mb: &FakeMailbox) -> Self {
        Self {
            uidvalidity: mb.uidvalidity,
            messages: mb
                .messages
                .iter()
                .map(|m| (m.uid, m.flags.clone()))
                .collect(),
        }
    }

    /// Returns the highest UID known to this session, or `0` if empty.
    fn last_uid(&self) -> u32 {
        self.messages.last().map_or(0, |(uid, _)| *uid)
    }

    /// Emits untagged `EXPUNGE`, `EXISTS`, and flag `FETCH` responses to advance `self` to `now`.
    fn catch_up(&mut self, now: View) -> String {
        let mut out = String::new();
        for i in (0..self.messages.len()).rev() {
            let uid = self.messages[i].0;
            if !now.messages.iter().any(|(u, _)| *u == uid) {
                self.messages.remove(i);
                out += &format!("* {} EXPUNGE\r\n", i + 1);
            }
        }
        if now.messages.len() != self.messages.len() {
            out += &format!("* {} EXISTS\r\n", now.messages.len());
        }
        for (i, (uid, flags)) in now.messages.iter().enumerate() {
            let known = self.messages.iter().find(|(u, _)| u == uid);
            if known.is_some_and(|(_, f)| f != flags) {
                out += &format!(
                    "* {} FETCH (UID {uid} FLAGS ({}))\r\n",
                    i + 1,
                    flags.join(" ")
                );
            }
        }
        *self = now;
        out
    }
}

enum Next {
    Continue,
    Close,
    StartTls,
}

async fn serve(
    stream: Box<dyn Stream>,
    id: usize,
    tls: bool,
    mode: TlsMode,
    cert: Option<TestCert>,
    state: Arc<Mutex<ServerState>>,
) -> std::io::Result<()> {
    let mut io = BufReader::new(stream);
    let mut session = Session {
        id,
        tls,
        mode,
        authenticated: false,
        selected: None,
        writable: false,
        condstore_enabled: false,
        identified: false,
        view: None,
    };
    let preauth = {
        let mut st = lock(&state);
        if st.faults.refuse_connections > 0 {
            st.faults.refuse_connections -= 1;
            return Ok(());
        }
        st.faults.preauth
    };
    if preauth {
        session.authenticated = true;
        io.get_mut()
            .write_all(b"* PREAUTH fake IMAP ready\r\n")
            .await?;
    } else {
        let greeting = match &lock(&state).faults {
            f if f.qq_mail => "QQMail XMIMAP4Server ready",
            f if f.coremail => "Coremail System IMap Server Ready(fake)",
            _ => "fake IMAP ready",
        };
        io.get_mut()
            .write_all(format!("* OK {greeting}\r\n").as_bytes())
            .await?;
    }
    loop {
        let (refuse, qq_mail, idle_timeout, non_sync_up_to) = {
            let faults = &lock(&state).faults;
            let non_sync_up_to = match (faults.literal_plus, faults.literal_minus) {
                (true, _) => Some(usize::MAX),
                (false, true) => Some(4096),
                (false, false) => None,
            };
            (
                faults.reject_append_literal,
                faults.qq_mail,
                faults.idle_timeout,
                non_sync_up_to,
            )
        };
        let command = read_command(&mut io, refuse, qq_mail, non_sync_up_to);
        // Treat an idle read timeout as EOF and close the connection.
        let command = match idle_timeout {
            Some(t) => tokio::time::timeout(t, command).await.unwrap_or(Ok(None)),
            None => command.await,
        };
        let Some(Read {
            line,
            literals,
            synchronized,
        }) = command?
        else {
            return Ok(());
        };
        lock(&state).synchronized_literals += synchronized;
        match handle(&mut io, &mut session, &state, &line, literals).await? {
            Next::Continue => {}
            Next::Close => return Ok(()),
            Next::StartTls => {
                let cert = cert.as_ref().expect("STARTTLS needs a certificate");
                // Dropping BufReader discards any pipelined plaintext commands before the TLS handshake.
                let tls = cert.acceptor().accept(io.into_inner()).await?;
                io = BufReader::new(Box::new(tls));
                session.tls = true;
            }
        }
    }
}

fn capabilities(state: &ServerState, session: &Session) -> String {
    let append_limit = state
        .faults
        .append_limit
        .map(|l| format!("APPENDLIMIT={l}"));
    let mut caps = vec![if state.faults.imap4rev2_only {
        "IMAP4rev2"
    } else {
        "IMAP4rev1"
    }];
    if session.mode == TlsMode::StartTls && !session.tls {
        caps.extend(["STARTTLS", "LOGINDISABLED"]);
    }
    if state.faults.auth_plain {
        caps.push("AUTH=PLAIN");
    }
    if state.faults.auth_xoauth2 {
        caps.push("AUTH=XOAUTH2");
    }
    if state.faults.condstore {
        caps.push("CONDSTORE");
    }
    if state.faults.uidplus {
        caps.push("UIDPLUS");
    }
    if state.faults.move_command {
        caps.push("MOVE");
    }
    if state.faults.idle {
        caps.push("IDLE");
    }
    if state.faults.id {
        caps.push("ID");
    }
    if state.gmail {
        caps.push("X-GM-EXT-1");
    }
    if state.faults.preview.is_some() {
        caps.push("PREVIEW");
    }
    if state.faults.literal_plus {
        caps.push("LITERAL+");
    } else if state.faults.literal_minus {
        caps.push("LITERAL-");
    }
    caps.extend(append_limit.as_deref());
    let message_limit = state
        .faults
        .message_limit
        .filter(|_| !state.faults.hide_message_limit && !state.gmail)
        .map(|n| format!("MESSAGELIMIT={n}"));
    caps.extend(message_limit.as_deref());
    caps.join(" ")
}

async fn handle(
    io: &mut BufReader<Box<dyn Stream>>,
    session: &mut Session,
    state: &Arc<Mutex<ServerState>>,
    raw: &[u8],
    literals: Vec<Vec<u8>>,
) -> std::io::Result<Next> {
    let line = String::from_utf8_lossy(raw).into_owned();
    let (tag, rest) = line.split_once(' ').unwrap_or((&line, ""));
    let (dropped, silenced) = {
        let st = lock(state);
        (st.dropped_through, st.silenced_through)
    };
    if session.id <= dropped {
        return Ok(Next::Close);
    }
    if session.id <= silenced {
        return silent(io).await;
    }
    if rebuilt(&lock(state), session) {
        io.get_mut().write_all(REBUILT.as_bytes()).await?;
        io.get_mut().flush().await?;
        return Ok(Next::Close);
    }
    let gate = {
        let mut st = lock(state);
        st.log.push(LoggedCommand {
            tls: session.tls,
            line: rest.to_owned(),
        });
        st.refresh_labels();
        st.faults
            .gate
            .as_ref()
            .filter(|(prefix, _)| rest.starts_with(prefix.as_str()))
            .map(|(_, gate)| gate.clone())
    };
    if let Some(gate) = gate {
        gate.acquire().await.expect("gate open").forget();
    }
    let toks = tokenize(rest);
    let word = |i: usize| {
        toks.get(i)
            .map(|t| t.text().to_ascii_uppercase())
            .unwrap_or_default()
    };
    let mut out = String::new();
    let mut fetched: Option<Vec<u8>> = None;
    let mut next = Next::Continue;

    let command = word(0);
    let (command, args) = if command == "UID" {
        (format!("UID {}", word(1)), &toks[2.min(toks.len())..])
    } else {
        (command, &toks[1.min(toks.len())..])
    };

    match command.as_str() {
        "CAPABILITY" => {
            let caps = capabilities(&lock(state), session);
            out += &format!("* CAPABILITY {caps}\r\n{tag} OK CAPABILITY completed\r\n");
        }
        "NOOP" => {
            let st = lock(state);
            match (&st.faults.noop_refusal, &st.faults.bye_on_noop) {
                (Some(text), _) => out += &format!("{tag} NO {text}\r\n"),
                (None, Some(text)) => {
                    out += &format!("* BYE {text}\r\n");
                    next = Next::Close;
                }
                (None, None) => {
                    if st.faults.garble_noop {
                        out += GARBLED;
                    }
                    if let (Some(mb), Some(view)) = (session.mailbox(&st), &mut session.view) {
                        out += &view.catch_up(View::of(mb));
                    }
                    out += &format!("{tag} OK NOOP completed\r\n");
                }
            }
        }
        "LOGOUT" => {
            out += &format!("* BYE logging out\r\n{tag} OK LOGOUT completed\r\n");
            next = Next::Close;
        }
        "STARTTLS" if session.mode == TlsMode::StartTls && !session.tls => {
            out += &format!("{tag} OK Begin TLS negotiation now\r\n");
            if lock(state).faults.inject_after_starttls {
                out += "* CAPABILITY IMAP4rev1 X-INJECTED AUTH=PLAIN\r\n";
            }
            next = Next::StartTls;
        }
        // `ID` is allowed in any state (RFC 2971 §3.1).
        "ID" if lock(state).faults.id => {
            let st = lock(state);
            if let Some(text) = &st.faults.id_refusal {
                out += &format!("{tag} NO {text}\r\n");
            } else {
                session.identified = true;
                out += &format!("* ID (\"name\" \"catmail-testkit\")\r\n{tag} OK ID completed\r\n");
            }
        }
        "LOGIN" | "AUTHENTICATE" if session.authenticated => {
            out += &format!("{tag} BAD Already authenticated\r\n");
        }
        "LOGIN" => {
            let st = lock(state);
            if session.mode == TlsMode::StartTls && !session.tls {
                out += &format!("{tag} NO [PRIVACYREQUIRED] LOGIN disabled before STARTTLS\r\n");
            } else if let Some(text) = &st.faults.login_refusal {
                out += &format!("{tag} NO {text}\r\n");
            } else if !st.faults.reject_login
                && args.first().map(Tok::text).as_deref() == Some(st.username.as_str())
                && args.get(1).map(Tok::text).as_deref() == Some(st.password.as_str())
            {
                session.authenticated = true;
                let caps = capabilities(&st, session);
                out += &format!("{tag} OK [CAPABILITY {caps}] Logged in\r\n");
            } else {
                out += &format!("{tag} NO [AUTHENTICATIONFAILED] Invalid credentials\r\n");
            }
        }
        "AUTHENTICATE"
            if word(1) == "PLAIN" || (word(1) == "XOAUTH2" && lock(state).faults.auth_xoauth2) =>
        {
            let mechanism = word(1);
            io.get_mut().write_all(b"+ \r\n").await?;
            let mut response = String::new();
            io.read_line(&mut response).await?;
            let response = sasl::decode(&response);
            let (refusal, challenge) = {
                let st = lock(state);
                let refusal = if let Some(text) = &st.faults.login_refusal {
                    Some(text.clone())
                } else if st.faults.reject_login
                    || !sasl::accepts(&mechanism, &response, &st.username, &st.password)
                {
                    Some("[AUTHENTICATIONFAILED] Invalid credentials".to_owned())
                } else {
                    None
                };
                (
                    refusal,
                    mechanism == "XOAUTH2" && st.faults.xoauth2_challenge,
                )
            };
            match refusal {
                None => {
                    session.authenticated = true;
                    out += &format!("{tag} OK Logged in\r\n");
                }
                Some(text) if challenge => {
                    let reason = sasl::xoauth2_refusal();
                    io.get_mut()
                        .write_all(format!("+ {reason}\r\n").as_bytes())
                        .await?;
                    let mut answer = String::new();
                    io.read_line(&mut answer).await?;
                    out += &if answer.trim_end().is_empty() {
                        format!("{tag} NO {text}\r\n")
                    } else {
                        format!("{tag} BAD Invalid SASL argument\r\n")
                    };
                }
                Some(text) => out += &format!("{tag} NO {text}\r\n"),
            }
        }
        _ if !session.authenticated => out += &format!("{tag} NO Not authenticated\r\n"),
        "IDLE" if lock(state).faults.idle_refusal.is_some() => {
            let text = lock(state).faults.idle_refusal.clone().unwrap_or_default();
            out += &format!("{tag} NO {text}\r\n");
        }
        "IDLE" if lock(state).faults.idle => return idle(io, session, state, tag).await,
        "LIST" => {
            let st = lock(state);
            for mb in &st.mailboxes {
                let attrs = mb.attributes.join(" ");
                out += &format!(
                    "* LIST ({attrs}) \"{}\" {}\r\n",
                    mb.delimiter,
                    quote(&mb.name)
                );
            }
            out += &format!("{tag} OK LIST completed\r\n");
        }
        // Require `ID` before opening any mailbox when `require_id` is enabled.
        "EXAMINE" | "SELECT" if lock(state).faults.require_id && !session.identified => {
            out += &format!(
                "{tag} NO {command} Unsafe Login. Please contact kefu@188.com for help\r\n"
            );
        }
        "EXAMINE" | "SELECT"
            if lock(state).faults.refuse_open.as_deref()
                == args.first().map(Tok::text).as_deref() =>
        {
            out += &format!("{tag} NO [UNAVAILABLE] {command} failed\r\n");
        }
        "EXAMINE" | "SELECT" => {
            let st = lock(state);
            let name = args.first().map(Tok::text).unwrap_or_default();
            match st.find(&name) {
                Some(i) if !st.mailboxes[i].has_attribute("\\Noselect") => {
                    let mb = &st.mailboxes[i];
                    session.selected = Some(mb.name.clone());
                    session.view = Some(View::of(mb));
                    session.writable = command == "SELECT";
                    session.condstore_enabled = st.faults.condstore
                        && args
                            .get(1)
                            .is_some_and(|t| t.text().eq_ignore_ascii_case("CONDSTORE"));
                    out += "* FLAGS (\\Answered \\Flagged \\Deleted \\Seen \\Draft)\r\n";
                    out += &format!("* {} EXISTS\r\n* 0 RECENT\r\n", mb.messages.len());
                    out += &format!("* OK [UIDVALIDITY {}] UIDs valid\r\n", mb.uidvalidity);
                    if !st.faults.no_uidnext {
                        out += &format!("* OK [UIDNEXT {}] Predicted next UID\r\n", mb.uidnext);
                    }
                    if st.faults.condstore {
                        out += &format!("* OK [HIGHESTMODSEQ {}] Highest\r\n", mb.highest_modseq);
                    }
                    let access = if session.writable {
                        "READ-WRITE"
                    } else {
                        "READ-ONLY"
                    };
                    out += &format!("{tag} OK [{access}] {command} completed\r\n");
                }
                _ => {
                    session.selected = None;
                    session.view = None;
                    out += &format!("{tag} NO Mailbox doesn't exist: {name}\r\n");
                }
            }
        }
        "APPEND" => {
            let st = &mut *lock(state);
            let name = args.first().map(Tok::text).unwrap_or_default();
            let flags: Vec<String> = match args.get(1) {
                Some(Tok::List(flags)) => flags.iter().map(Tok::text).collect(),
                _ => Vec::new(),
            };
            match (st.find(&name), literals.last()) {
                (Some(_), Some(_)) if st.faults.reject_appends > 0 => {
                    st.faults.reject_appends -= 1;
                    out += &format!("{tag} NO [OVERQUOTA] Quota exceeded\r\n");
                }
                (Some(i), Some(raw)) => {
                    let flags: Vec<&str> = flags.iter().map(String::as_str).collect();
                    let label = st.mailboxes[i].label().filter(|_| st.gmail);
                    let uid = if let Some(label) = label {
                        // Store in All Mail with the target label attached.
                        let all_mail = st.all_mail();
                        let uid = all_mail.append(raw, &flags);
                        all_mail.message_mut(uid).labels.push(label);
                        st.refresh_labels();
                        let msgid = st.all_mail().message_mut(uid).gm_msgid;
                        st.mailboxes[i]
                            .messages
                            .iter()
                            .find(|m| m.gm_msgid == msgid)
                            .expect("labelled")
                            .uid
                    } else {
                        st.mailboxes[i].append(raw, &flags)
                    };
                    if std::mem::take(&mut st.faults.drop_after_append) {
                        return Ok(Next::Close);
                    }
                    if std::mem::take(&mut st.faults.garble_append) {
                        out += GARBLED;
                    }
                    let code = if st.faults.uidplus {
                        format!("[APPENDUID {} {uid}] ", st.mailboxes[i].uidvalidity)
                    } else {
                        String::new()
                    };
                    out += &format!("{tag} OK {code}APPEND completed\r\n");
                }
                (None, _) => out += &format!("{tag} NO [TRYCREATE] No such mailbox\r\n"),
                (_, None) => out += &format!("{tag} BAD Missing message\r\n"),
            }
        }
        "CREATE" | "RENAME" | "DELETE" => {
            let st = &mut *lock(state);
            let name = |i: usize| args.get(i).map(Tok::text).unwrap_or_default();
            let done = match command.as_str() {
                "CREATE" => st.create(&name(0)),
                "RENAME" => st.rename(&name(0), &name(1)),
                _ => st.delete(&name(0)),
            };
            match done {
                Ok(()) if std::mem::take(&mut st.faults.drop_after_mailbox_change) => {
                    return Ok(Next::Close);
                }
                Ok(()) => out += &format!("{tag} OK {command} completed\r\n"),
                Err(text) => out += &format!("{tag} NO {text}\r\n"),
            }
        }
        "SUBSCRIBE" | "UNSUBSCRIBE" => {
            let st = &mut *lock(state);
            let name = args.first().map(Tok::text).unwrap_or_default();
            if command == "SUBSCRIBE" {
                st.subscriptions.insert(name);
            } else {
                st.subscriptions.remove(&name);
            }
            out += &format!("{tag} OK {command} completed\r\n");
        }
        "STATUS" => {
            let st = lock(state);
            let name = args.first().map(Tok::text).unwrap_or_default();
            match st.find(&name) {
                Some(i) => {
                    let mb = &st.mailboxes[i];
                    let items = if st.faults.bare_status {
                        String::new()
                    } else {
                        format!("UIDVALIDITY {} UIDNEXT {}", mb.uidvalidity, mb.uidnext)
                    };
                    out += &format!(
                        "* STATUS {} ({items})\r\n{tag} OK STATUS completed\r\n",
                        quote(&mb.name)
                    );
                }
                None => out += &format!("{tag} NO Mailbox doesn't exist: {name}\r\n"),
            }
        }
        "UID SEARCH" => {
            let st = lock(state);
            let mut i = 0;
            let mut charset = None;
            if args
                .first()
                .is_some_and(|t| t.text().eq_ignore_ascii_case("CHARSET"))
            {
                charset = args.get(1).map(Tok::text);
                i = 2;
            }
            // Any `None` element indicates an unrecognized search key.
            let keys: Option<Vec<SearchKey>> =
                std::iter::from_fn(|| (i < args.len()).then(|| search_key(args, &mut i, st.gmail)))
                    .collect();
            let known = charset.as_deref().is_none_or(|c| {
                !st.faults.refuse_search_charset
                    && (c.eq_ignore_ascii_case("UTF-8") || c.eq_ignore_ascii_case("US-ASCII"))
            });
            if !known {
                out += &format!("{tag} NO [BADCHARSET (US-ASCII)] Unsupported charset\r\n");
            } else if let Some(keys) = keys.filter(|keys| !keys.is_empty()) {
                match session.mailbox(&st) {
                    Some(mb) => {
                        // Resolve `*` once for all UID keys in this search.
                        let max_uid = mb.messages.iter().map(|m| m.uid).max().unwrap_or(0);
                        let f = &st.faults;
                        let ignored = keys.iter().any(|k| {
                            f.search_ignores_text
                                && k.has(|k| {
                                    matches!(
                                        k,
                                        SearchKey::Header(..)
                                            | SearchKey::Text(_)
                                            | SearchKey::Body(_)
                                            | SearchKey::GmRaw(_)
                                    )
                                })
                                || f.qq_mail && k.has(|k| matches!(k, SearchKey::Text(_)))
                        });
                        // Count messages matching the UID filter keys for `message_limit`.
                        let scanned = mb
                            .messages
                            .iter()
                            .filter(|m| {
                                keys.iter().all(|key| {
                                    !matches!(key, SearchKey::Uid(_)) || key.matches(m, max_uid)
                                })
                            })
                            .map(|m| m.uid);
                        let (first, code) = message_limit(f, st.gmail, scanned);
                        let uids: Vec<String> = mb
                            .messages
                            .iter()
                            .filter(|m| m.uid >= first && !f.search_hides.contains(&m.uid))
                            .filter(|m| ignored || keys.iter().all(|key| key.matches(m, max_uid)))
                            .map(|m| m.uid)
                            .chain(f.search_adds.iter().copied())
                            .map(|uid| uid.to_string())
                            .collect();
                        if !(uids.is_empty() && f.silent_empty_search) {
                            out += &format!("* SEARCH {}\r\n", uids.join(" "))
                                .replace("SEARCH \r", "SEARCH\r");
                        }
                        out += &format!("{tag} OK {code}SEARCH completed\r\n");
                    }
                    None => out += &format!("{tag} BAD No mailbox selected\r\n"),
                }
            } else {
                out += &format!("{tag} BAD Unknown search key\r\n");
            }
        }
        "UID STORE" | "UID COPY" | "UID MOVE" | "UID EXPUNGE" | "EXPUNGE" => {
            let st = &mut *lock(state);
            if command == "UID COPY"
                && let Some((mailbox, raw)) = st.faults.deliver_before_copy.take()
            {
                st.mailbox_mut(&mailbox).append(&raw, &[]);
            }
            let refusal = st.faults.refuse_changes.clone();
            match session.selected_index(st) {
                None => out += &format!("{tag} BAD No mailbox selected\r\n"),
                Some(_) if !session.writable => {
                    out += &format!("{tag} NO [READ-ONLY] Mailbox is read-only\r\n");
                }
                Some(_)
                    if (refusal.is_some() || st.faults.refuse_next_changes > 0)
                        && !command.ends_with("EXPUNGE") =>
                {
                    let refusal = refusal.unwrap_or_else(|| {
                        st.faults.refuse_next_changes -= 1;
                        "[CANNOT] Refused".into()
                    });
                    out += &format!("{tag} NO {refusal}\r\n");
                }
                Some(_) if std::mem::take(&mut st.faults.drop_before_change) => {
                    return Ok(Next::Close);
                }
                Some(i) => {
                    out += &if st.gmail {
                        gmail_change(st, i, &command, args, tag)
                    } else {
                        change(st, i, &command, args, tag)
                    };
                    // Reflect this command's changes in `session.view` so `new_messages` does not re-emit them.
                    session.view = Some(View::of(&st.mailboxes[i]));
                    if std::mem::take(&mut st.faults.drop_after_change)
                        || (command.ends_with("EXPUNGE")
                            && std::mem::take(&mut st.faults.drop_after_expunge))
                    {
                        return Ok(Next::Close);
                    }
                }
            }
        }
        // Sequence-number `FETCH` uses `session.view` (because expunges may not be flushed) and supports only `UID`.
        "FETCH" => match &session.view {
            Some(view)
                if fetch_items(args)
                    .iter()
                    .all(|i| i.eq_ignore_ascii_case("UID")) =>
            {
                let set = args.first().map(Tok::text).unwrap_or_default();
                for (i, (uid, _)) in view.messages.iter().enumerate() {
                    let seq = i as u32 + 1;
                    if set_contains(&set, seq, || view.messages.len() as u32) {
                        out += &format!("* {seq} FETCH (UID {uid})\r\n");
                    }
                }
                out += &format!("{tag} OK FETCH completed\r\n");
            }
            Some(_) => out += &format!("{tag} BAD Only UID by sequence number\r\n"),
            None => out += &format!("{tag} BAD No mailbox selected\r\n"),
        },
        "UID FETCH" => {
            let items = fetch_items(args);
            if header_item(&items).is_some() {
                let hang = {
                    let st = &mut *lock(state);
                    let f = &mut st.faults;
                    count_fetch(
                        &mut st.header_fetches,
                        &mut f.drop_on_fetch,
                        f.hang_on_fetch,
                    )
                };
                match hang {
                    None => return Ok(Next::Close),
                    Some(true) => std::future::pending::<()>().await,
                    Some(false) => {}
                }
                let gate = lock(state).faults.fetch_gate.clone();
                if let Some(gate) = gate {
                    gate.acquire().await.expect("gate open").forget();
                }
            }
            if items.iter().any(|i| body_section(i).is_some()) {
                let hang = {
                    let st = &mut *lock(state);
                    let f = &mut st.faults;
                    count_fetch(
                        &mut st.body_fetches,
                        &mut f.drop_on_body_fetch,
                        f.hang_on_body_fetch,
                    )
                };
                match hang {
                    None => return Ok(Next::Close),
                    Some(true) => std::future::pending::<()>().await,
                    Some(false) => {}
                }
                let gate = lock(state).faults.body_fetch_gate.clone();
                if let Some(gate) = gate {
                    gate.acquire().await.expect("gate open").forget();
                }
            }
            let refusal = if items.iter().any(|i| body_section(i).is_some()) {
                let set = args.first().map(Tok::text).unwrap_or_default();
                let faults = &lock(state).faults;
                if faults
                    .refuse_body_fetch
                    .iter()
                    .any(|&uid| set_contains(&set, uid, || u32::MAX))
                {
                    Some("[SERVERBUG] Message can't be read".to_string())
                } else if faults.refuse_several_sections
                    && items.iter().filter(|i| body_section(i).is_some()).count() > 1
                {
                    Some("Too many sections".to_string())
                } else {
                    faults.body_fetch_refusal.clone()
                }
            } else if lock(state).faults.preview == Some(Previews::Refused)
                && items.iter().any(|i| i.eq_ignore_ascii_case("PREVIEW"))
                && !items.iter().any(|i| i.eq_ignore_ascii_case("LAZY"))
            {
                Some("[UNAVAILABLE] No previews now".to_string())
            } else {
                None
            };
            if let Some(text) = refusal {
                out += &format!("{tag} NO {text}\r\n");
                io.get_mut().write_all(out.as_bytes()).await?;
                io.get_mut().flush().await?;
                return Ok(next);
            }
            let empty = {
                let faults = &mut lock(state).faults;
                let empty = faults.empty_body_fetches > 0
                    && items.iter().any(|i| body_section(i).is_some());
                faults.empty_body_fetches -= usize::from(empty);
                empty
            };
            let st = lock(state);
            match session.mailbox(&st) {
                Some(_) if empty => out += &format!("{tag} OK FETCH completed\r\n"),
                // Header literals may contain non-UTF-8 bytes, so build `FETCH` responses as raw bytes.
                Some(mb) => {
                    let gmail = st.gmail;
                    // Restrict `FETCH` to UIDs already known to `session.view`; newer arrivals are announced via `EXISTS`.
                    let known = session.view.as_ref().map_or(0, View::last_uid);
                    fetched = Some(fetch(
                        mb,
                        known,
                        args,
                        session.condstore_enabled,
                        gmail,
                        &st.faults,
                        tag,
                    ))
                }
                None => out += &format!("{tag} BAD No mailbox selected\r\n"),
            }
        }
        _ => out += &format!("{tag} BAD Unknown command\r\n"),
    }
    let mut out = fetched.unwrap_or_else(|| out.into_bytes());
    if !matches!(command.as_str(), "EXAMINE" | "SELECT" | "LOGOUT" | "NOOP") {
        let arrived = new_messages(session, &lock(state));
        insert_before_last_line(&mut out, arrived.as_bytes());
    }
    let out = garble(&mut lock(state), out);
    io.get_mut().write_all(&out).await?;
    io.get_mut().flush().await?;
    Ok(next)
}

/// Returns `true` if `name` is a descendant of `parent` using `delimiter`.
fn under(name: &str, parent: &str, delimiter: char) -> bool {
    name.strip_prefix(parent)
        .is_some_and(|rest| rest.starts_with(delimiter))
}

/// Emits `* n EXISTS` if new messages arrived in the selected mailbox since the last update.
///
/// Expunges and flag updates wait for `IDLE` or `NOOP`, because IMAP forbids announcing
/// expunges during `FETCH`, `STORE`, or `SEARCH`.
fn new_messages(session: &mut Session, st: &ServerState) -> String {
    let (Some(mb), Some(view)) = (session.mailbox(st), &mut session.view) else {
        return String::new();
    };
    let new: Vec<_> = mb
        .messages
        .iter()
        .filter(|m| m.uid > view.last_uid())
        .map(|m| (m.uid, m.flags.clone()))
        .collect();
    if new.is_empty() || mb.uidvalidity != view.uidvalidity {
        return String::new();
    }
    view.messages.extend(new);
    format!("* {} EXISTS\r\n", view.messages.len())
}

/// Inserts `lines` immediately before the final tagged response line in `out`.
fn insert_before_last_line(out: &mut Vec<u8>, lines: &[u8]) {
    if lines.is_empty() {
        return;
    }
    let body = &out[..out.len().saturating_sub(2)];
    let at = body
        .windows(2)
        .rposition(|w| w == b"\r\n")
        .map_or(0, |i| i + 2);
    out.splice(at..at, lines.iter().copied());
}

/// Untagged `BYE` sent before closing a connection whose selected mailbox was rebuilt.
const REBUILT: &str = "* BYE UIDVALIDITY changed\r\n";

/// Returns `true` if the selected mailbox was rebuilt (`UIDVALIDITY` changed), renamed,
/// or deleted since this session opened it.
fn rebuilt(st: &ServerState, session: &Session) -> bool {
    match (&session.selected, &session.view) {
        (Some(_), Some(view)) => session
            .mailbox(st)
            .is_none_or(|mb| mb.uidvalidity != view.uidvalidity),
        _ => false,
    }
}

/// Runs `IDLE` until `DONE`, streaming mailbox changes as they happen.
///
/// Closes the connection with `* BYE` on `UIDVALIDITY` changes, or silently when
/// [`ServerState::drop_open_connections`] triggers.
async fn idle(
    io: &mut BufReader<Box<dyn Stream>>,
    session: &mut Session,
    state: &Arc<Mutex<ServerState>>,
    tag: &str,
) -> std::io::Result<Next> {
    io.get_mut().write_all(b"+ idling\r\n").await?;
    io.get_mut().flush().await?;
    let faults = lock(state).faults.clone();
    if faults.drop_on_idle {
        return Ok(Next::Close);
    }
    if let Some(text) = &faults.bye_on_idle {
        io.get_mut()
            .write_all(format!("* BYE {text}\r\n").as_bytes())
            .await?;
        io.get_mut().flush().await?;
        return Ok(Next::Close);
    }
    if faults.end_idle_early {
        let answer = format!("{tag} OK IDLE terminated\r\n");
        io.get_mut().write_all(answer.as_bytes()).await?;
        io.get_mut().flush().await?;
        return Ok(Next::Continue);
    }
    if faults.garble_idle {
        io.get_mut().write_all(GARBLED.as_bytes()).await?;
        io.get_mut().flush().await?;
    }
    loop {
        if session.id <= lock(state).silenced_through {
            return silent(io).await;
        }
        let (out, next) = {
            let mut st = lock(state);
            st.refresh_labels();
            if session.id <= st.dropped_through {
                return Ok(Next::Close);
            }
            if rebuilt(&st, session) {
                (REBUILT.to_owned(), Next::Close)
            } else {
                match (session.mailbox(&st), &mut session.view) {
                    (Some(mb), Some(view)) => (view.catch_up(View::of(mb)), Next::Continue),
                    _ => (String::new(), Next::Continue),
                }
            }
        };
        if !out.is_empty() {
            io.get_mut().write_all(out.as_bytes()).await?;
            io.get_mut().flush().await?;
        }
        if let Next::Close = next {
            return Ok(next);
        }
        // `fill_buf` preserves buffered bytes if the sleep branch wins `select!`.
        tokio::select! {
            ready = io.fill_buf() => {
                if ready?.is_empty() {
                    return Ok(Next::Close);
                }
                let mut line = String::new();
                io.read_line(&mut line).await?;
                let answer = if line.trim_end().eq_ignore_ascii_case("DONE") {
                    format!("{tag} OK IDLE terminated\r\n")
                } else {
                    format!("{tag} BAD Expected DONE\r\n")
                };
                io.get_mut().write_all(answer.as_bytes()).await?;
                io.get_mut().flush().await?;
                return Ok(Next::Continue);
            }
            () = tokio::time::sleep(std::time::Duration::from_millis(10)) => {}
        }
    }
}

/// Drains incoming bytes until the client closes the connection without sending replies.
async fn silent(io: &mut BufReader<Box<dyn Stream>>) -> std::io::Result<Next> {
    loop {
        let read = io.fill_buf().await?.len();
        if read == 0 {
            return Ok(Next::Close);
        }
        io.consume(read);
    }
}

/// Executes `STORE`, `COPY`, `MOVE`, and `EXPUNGE` on the non-Gmail mailbox at `selected`.
fn change(st: &mut ServerState, selected: usize, command: &str, args: &[Tok], tag: &str) -> String {
    let set = args.first().map(Tok::text).unwrap_or_default();
    // `UID EXPUNGE` counts only `\Deleted` messages toward `message_limit`.
    let deleted_only = command == "UID EXPUNGE";
    let mut uids: Vec<u32> = {
        let mb = &st.mailboxes[selected];
        let in_set = uid_set(&set, mb);
        mb.messages
            .iter()
            .filter(|m| !deleted_only || has(&m.flags, "\\Deleted"))
            .map(|m| m.uid)
            .filter(|&uid| in_set(uid))
            .collect()
    };
    let (first, code) = match command {
        "EXPUNGE" => (0, String::new()),
        _ => message_limit(&st.faults, st.gmail, uids.iter().copied()),
    };
    if command == "UID COPY" {
        // Reject the entire `UID COPY` if it exceeds `message_limit`.
        if !code.is_empty() {
            return format!("{tag} NO {code}Too many messages to copy\r\n");
        }
        match &mut st.faults.refuse_copies_after {
            Some(0) => return format!("{tag} NO [OVERQUOTA] Quota exceeded\r\n"),
            Some(n) => *n -= 1,
            None => {}
        }
    }
    uids.retain(|&uid| uid >= first);
    let ok = format!("{tag} OK {code}");
    let mut out = String::new();
    match command {
        "UID STORE" => {
            let (item, flags) = store_args(args);
            let mb = &mut st.mailboxes[selected];
            for &uid in &uids {
                if item.starts_with("FLAGS") {
                    let keep: Vec<&str> = flags.iter().map(String::as_str).collect();
                    mb.set_flags(uid, &keep);
                } else {
                    for flag in &flags {
                        mb.change_flag(uid, flag, item.starts_with('+'));
                    }
                }
                if !item.ends_with(".SILENT") {
                    let seq = mb.messages.iter().position(|m| m.uid == uid).unwrap() + 1;
                    let msg = mb.message_mut(uid);
                    out += &format!(
                        "* {seq} FETCH (UID {uid} FLAGS ({}))\r\n",
                        msg.flags.join(" ")
                    );
                }
            }
            out += &format!("{ok}STORE completed\r\n");
        }
        "UID COPY" | "UID MOVE" => {
            let name = args.get(1).map(Tok::text).unwrap_or_default();
            let Some(target) = st.find(&name) else {
                return format!("{tag} NO [TRYCREATE] No such mailbox\r\n");
            };
            let copies: Vec<FakeMessage> = st.mailboxes[selected]
                .messages
                .iter()
                .filter(|m| uids.contains(&m.uid))
                .cloned()
                .collect();
            let mut pairs = Vec::new();
            for copy in copies {
                let flags: Vec<&str> = copy.flags.iter().map(String::as_str).collect();
                pairs.push((copy.uid, st.mailboxes[target].append(&copy.raw, &flags)));
            }
            let code = copyuid_code(st, target, &pairs);
            if command == "UID MOVE" {
                // RFC 6851: emit untagged `COPYUID` before the `EXPUNGE` lines.
                if !code.is_empty() {
                    out += &format!("* OK {code}Moved\r\n");
                }
                let mb = &mut st.mailboxes[selected];
                for &uid in &uids {
                    mb.change_flag(uid, "\\Deleted", true);
                }
                out += &mb.expunge_deleted(Some(&uids));
                out += &format!("{ok}MOVE completed\r\n");
            } else {
                out += &format!("{tag} OK {code}COPY completed\r\n");
            }
        }
        "UID EXPUNGE" => {
            out += &st.mailboxes[selected].expunge_deleted(Some(&uids));
            out += &format!("{ok}EXPUNGE completed\r\n");
        }
        _ => {
            out += &st.mailboxes[selected].expunge_deleted(None);
            out += &format!("{tag} OK EXPUNGE completed\r\n");
        }
    }
    out
}

/// Parses `(item, values)` from `UID STORE <set> <item> <values>` with `item` uppercased.
fn store_args(args: &[Tok]) -> (String, Vec<String>) {
    let item = args
        .get(1)
        .map(Tok::text)
        .unwrap_or_default()
        .to_ascii_uppercase();
    let values = match args.get(2) {
        Some(Tok::List(values)) => values.iter().map(Tok::text).collect(),
        Some(other) => vec![other.text()],
        None => Vec::new(),
    };
    (item, values)
}

/// Formats `[COPYUID <uidvalidity> <src> <dst>] ` for `pairs`, honoring `forged_copyuid` and `uidplus`.
fn copyuid_code(st: &ServerState, target: usize, pairs: &[(u32, u32)]) -> String {
    let list = |uids: Vec<u32>| {
        uids.iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",")
    };
    if let Some(forged) = &st.faults.forged_copyuid {
        format!("[COPYUID {forged}] ")
    } else if st.faults.uidplus && !pairs.is_empty() {
        format!(
            "[COPYUID {} {} {}] ",
            st.mailboxes[target].uidvalidity,
            list(pairs.iter().map(|p| p.0).collect()),
            list(pairs.iter().map(|p| p.1).collect())
        )
    } else {
        String::new()
    }
}

/// Gmail counterpart of [`change`], translating mailbox operations into location and label updates.
fn gmail_change(
    st: &mut ServerState,
    selected: usize,
    command: &str,
    args: &[Tok],
    tag: &str,
) -> String {
    let set = args.first().map(Tok::text).unwrap_or_default();
    let before: Vec<(u32, u64)> = st.mailboxes[selected]
        .messages
        .iter()
        .map(|m| (m.uid, m.gm_msgid))
        .collect();
    let chosen: Vec<(u32, u64)> = {
        let mb = &st.mailboxes[selected];
        let in_set = uid_set(&set, mb);
        before
            .iter()
            .copied()
            .filter(|&(uid, _)| in_set(uid))
            .collect()
    };
    let in_label = st.mailboxes[selected].label();
    let starred = st.mailboxes[selected].has_attribute("\\Flagged");
    let mut out = String::new();
    let answer = match command {
        "UID STORE" => {
            let (item, mut values) = store_args(args);
            let on = item.starts_with('+');
            let labels = item
                .trim_start_matches(['+', '-'])
                .starts_with("X-GM-LABELS");
            // Auto-expunge: setting `\Deleted` in a label mailbox immediately removes the label,
            // or expunges the message if the selected mailbox is Drafts.
            let deletes =
                on && !labels && has(&values, "\\Deleted") && !st.mailboxes[selected].is_location();
            let drafts = st.mailboxes[selected].has_attribute("\\Drafts");
            // All Mail takes no `\Deleted`: the answer is `OK`, and the flag isn't set.
            if !labels && Some(selected) == st.all_mail_index() {
                values.retain(|flag| !flag.eq_ignore_ascii_case("\\Deleted"));
            }
            for &(_, msgid) in &chosen {
                if labels {
                    for label in &values {
                        st.change_label(msgid, label, on);
                    }
                    continue;
                }
                let Some((i, at)) = st.locate(msgid) else {
                    continue;
                };
                let mb = &mut st.mailboxes[i];
                let uid = mb.messages[at].uid;
                if item.starts_with("FLAGS") {
                    let flags: Vec<&str> = values.iter().map(String::as_str).collect();
                    mb.set_flags(uid, &flags);
                } else {
                    for flag in &values {
                        if !(deletes && flag.eq_ignore_ascii_case("\\Deleted")) {
                            mb.change_flag(uid, flag, on);
                        }
                    }
                }
                if deletes && drafts {
                    st.mailboxes[i].expunge(uid);
                } else if deletes && starred {
                    st.mailboxes[i].change_flag(uid, "\\Flagged", false);
                } else if deletes && let Some(label) = &in_label {
                    st.change_label(msgid, label, false);
                }
            }
            st.refresh_labels();
            if !item.ends_with(".SILENT") {
                let mb = &st.mailboxes[selected];
                for (seq, msg) in mb.messages.iter().enumerate() {
                    if chosen.iter().any(|&(uid, _)| uid == msg.uid) {
                        out += &format!(
                            "* {} FETCH (UID {} FLAGS ({}))\r\n",
                            seq + 1,
                            msg.uid,
                            msg.flags.join(" ")
                        );
                    }
                }
            }
            format!("{tag} OK STORE completed\r\n")
        }
        "UID COPY" | "UID MOVE" => {
            let name = args.get(1).map(Tok::text).unwrap_or_default();
            let Some(target) = st.find(&name) else {
                return format!("{tag} NO [TRYCREATE] No such mailbox\r\n");
            };
            let moving = command == "UID MOVE";
            let all = st.all_mail_index();
            for &(_, msgid) in &chosen {
                if st.mailboxes[target].is_location() {
                    // Moving from a label mailbox to All Mail archives the message by removing that label.
                    if Some(target) == all
                        && moving
                        && st.locate(msgid).map(|l| l.0) == all
                        && let Some(label) = &in_label
                    {
                        st.change_label(msgid, label, false);
                    }
                    st.relocate(msgid, target);
                    continue;
                }
                // Adding a label to a message in Trash or Spam moves it to All Mail first.
                if let Some(all) = all
                    && st.locate(msgid).is_some_and(|(i, _)| i != all)
                {
                    st.relocate(msgid, all);
                }
                if let Some(label) = st.mailboxes[target].label() {
                    st.change_label(msgid, &label, true);
                } else if st.mailboxes[target].has_attribute("\\Flagged") {
                    st.change_label(msgid, "\\Starred", true);
                }
                if moving && let Some(label) = &in_label {
                    st.change_label(msgid, label, false);
                }
            }
            st.refresh_labels();
            let target_uid = |msgid: u64| {
                st.mailboxes[target]
                    .messages
                    .iter()
                    .find(|m| m.gm_msgid == msgid)
                    .map(|m| m.uid)
            };
            let pairs: Vec<(u32, u32)> = chosen
                .iter()
                .filter_map(|&(uid, msgid)| Some((uid, target_uid(msgid)?)))
                .collect();
            let code = copyuid_code(st, target, &pairs);
            if moving {
                if !code.is_empty() {
                    out += &format!("* OK {code}Moved\r\n");
                }
                format!("{tag} OK MOVE completed\r\n")
            } else {
                format!("{tag} OK {code}COPY completed\r\n")
            }
        }
        // Only location mailboxes retain `\Deleted` messages; label mailboxes auto-expunge them.
        "UID EXPUNGE" => {
            let uids: Vec<u32> = chosen.iter().map(|&(uid, _)| uid).collect();
            st.mailboxes[selected].expunge_deleted(Some(&uids));
            st.refresh_labels();
            format!("{tag} OK EXPUNGE completed\r\n")
        }
        _ => {
            st.mailboxes[selected].expunge_deleted(None);
            st.refresh_labels();
            format!("{tag} OK EXPUNGE completed\r\n")
        }
    };
    // Emit `EXPUNGE` lines for messages that left `selected`, from highest sequence number down.
    let after = &st.mailboxes[selected].messages;
    let mut expunged = String::new();
    for (i, (uid, _)) in before.iter().enumerate().rev() {
        if !after.iter().any(|m| m.uid == *uid) {
            expunged += &format!("* {} EXPUNGE\r\n", i + 1);
        }
    }
    out + &expunged + &answer
}

/// Formats `X-GM-LABELS` for `msg` in `mb`.
///
/// Quotes system labels, maps `\Flagged` to `"\Starred"`, and omits `mb`'s own label.
fn gmail_labels(mb: &FakeMailbox, msg: &FakeMessage) -> String {
    let own = mb.label();
    let mut labels: Vec<String> = msg
        .labels
        .iter()
        .filter(|l| own.as_ref().is_none_or(|own| !own.eq_ignore_ascii_case(l)))
        .map(|l| {
            if l.starts_with('\\') || l.bytes().any(|b| b" ()\"".contains(&b)) {
                quote(l)
            } else {
                l.clone()
            }
        })
        .collect();
    if has(&msg.flags, "\\Flagged") && !mb.has_attribute("\\Flagged") {
        labels.push(quote("\\Starred"));
    }
    labels.join(" ")
}

/// Builds a `UID FETCH` response for messages up to `known` (the highest UID known to the session).
fn fetch(
    mb: &FakeMailbox,
    known: u32,
    args: &[Tok],
    condstore: bool,
    gmail: bool,
    faults: &Faults,
    tag: &str,
) -> Vec<u8> {
    let set = args.first().map(Tok::text).unwrap_or_default();
    let items = fetch_items(args);
    let changed_since: Option<u64> = match args.get(2) {
        Some(Tok::List(m))
            if m.first()
                .is_some_and(|t| t.text().eq_ignore_ascii_case("CHANGEDSINCE")) =>
        {
            m.get(1).and_then(|t| t.text().parse().ok())
        }
        _ => None,
    };
    let in_set = uid_set(&set, mb);
    // Collect candidate UIDs within `known` and `set` for `message_limit`.
    let fetched = mb
        .messages
        .iter()
        .map(|m| m.uid)
        .filter(|&uid| uid <= known && in_set(uid));
    let (first, code) = message_limit(faults, gmail, fetched);
    let upper: Vec<String> = items.iter().map(|i| i.to_ascii_uppercase()).collect();
    let wants = |name: &str| upper.iter().any(|i| i == name);
    let header_item = header_item(&items);

    let mut responses = Vec::new();
    for (i, msg) in mb.messages.iter().enumerate() {
        if msg.uid > known
            || msg.uid < first
            || !in_set(msg.uid)
            || changed_since.is_some_and(|since| msg.modseq <= since)
        {
            continue;
        }
        let mut parts: Vec<Vec<u8>> = vec![format!("UID {}", msg.uid).into_bytes()];
        if wants("FLAGS") && faults.broken_flags.contains(&msg.uid) {
            parts.push(b"FLAGS NIL".to_vec());
        } else if wants("FLAGS") {
            parts.push(format!("FLAGS ({})", msg.flags.join(" ")).into_bytes());
        }
        if condstore && (wants("MODSEQ") || changed_since.is_some()) {
            parts.push(format!("MODSEQ ({})", msg.modseq).into_bytes());
        }
        if gmail && wants("X-GM-MSGID") {
            parts.push(format!("X-GM-MSGID {}", msg.gm_msgid).into_bytes());
        }
        if gmail && wants("X-GM-THRID") {
            parts.push(format!("X-GM-THRID {}", msg.gm_thrid).into_bytes());
        }
        if gmail && wants("X-GM-LABELS") {
            parts.push(format!("X-GM-LABELS ({})", gmail_labels(mb, msg)).into_bytes());
        }
        if faults.split_fetch && parts.len() > 1 && (header_item.is_some() || wants("INTERNALDATE"))
        {
            responses.push(fetch_response(i + 1, &parts));
            parts.truncate(1);
        }
        if wants("INTERNALDATE") && faults.no_internal_date.contains(&msg.uid) {
            parts.push(b"INTERNALDATE NIL".to_vec());
        } else if wants("INTERNALDATE") {
            parts.push(format!("INTERNALDATE \"{}\"", msg.internal_date).into_bytes());
        }
        if wants("RFC822.SIZE") {
            let size = msg.raw.len() + usize::from(faults.inexact_sizes);
            parts.push(format!("RFC822.SIZE {size}").into_bytes());
        }
        if let Some(previews) = faults.preview
            && wants("PREVIEW")
        {
            let mut part = b"PREVIEW ".to_vec();
            if wants("LAZY") && previews != Previews::AtHand {
                part.extend(b"NIL");
            } else {
                part.extend(literal(preview(&msg.raw).as_bytes()));
            }
            parts.push(part);
        }
        if wants("BODYSTRUCTURE") {
            let mut part = b"BODYSTRUCTURE ".to_vec();
            if faults.broken_bodystructure.contains(&msg.uid) {
                part.extend(b"(\"TEXT\")");
            } else {
                part.extend(mime::body_structure(&msg.raw));
            }
            parts.push(part);
        }
        for spec in items.iter().filter_map(|i| body_section(i)) {
            let mut part = format!("BODY[{spec}] ").into_bytes();
            match mime::section(&msg.raw, spec) {
                Some(_) if faults.nil_sections && !spec.is_empty() => part.extend(b"NIL"),
                Some(_) if faults.nil_parts.contains(&spec) => part.extend(b"NIL"),
                Some(data) => part.extend(literal(&data)),
                None => part.extend(b"NIL"),
            }
            parts.push(part);
        }
        if let Some(item) = header_item {
            let spec = &item["BODY.PEEK".len()..];
            let fields: Vec<String> = spec
                .trim_start_matches("[HEADER.FIELDS")
                .trim_matches(|c| c == ' ' || c == '(' || c == ')' || c == ']')
                .split_whitespace()
                .map(str::to_ascii_lowercase)
                .collect();
            let headers = filter_headers(&msg.raw, &fields);
            let mut part = format!("BODY{spec} ").into_bytes();
            part.extend(literal(&headers));
            parts.push(part);
        }
        responses.push(fetch_response(i + 1, &parts));
    }
    if faults.reverse_fetch {
        responses.reverse();
    }
    let mut out = Vec::new();
    for response in responses {
        if faults.unsolicited {
            out.extend_from_slice(b"* 1 FETCH (FLAGS (\\Seen))\r\n");
        }
        out.extend_from_slice(&response);
        if faults.duplicate_fetch {
            out.extend_from_slice(&response);
        }
    }
    if faults.unsolicited {
        out.extend_from_slice(format!("* {} EXISTS\r\n", mb.messages.len()).as_bytes());
    }
    out.extend_from_slice(format!("{tag} OK {code}FETCH completed\r\n").as_bytes());
    out
}

/// Computes `(first_uid, response_code)` for [`Faults::message_limit`] on non-Gmail accounts.
///
/// Inspects at most `n + 1` UIDs from highest to lowest. If more than `n` exist, returns
/// the `n`-th highest UID as `first_uid` and `[MESSAGELIMIT <n> <LastUID>] ` (or a fault
/// variant). Returns `(0, "")` when all UIDs fit within the limit.
fn message_limit(
    faults: &Faults,
    gmail: bool,
    uids: impl DoubleEndedIterator<Item = u32>,
) -> (u32, String) {
    let Some(n) = faults.message_limit.filter(|&n| n > 0 && !gmail) else {
        return (0, String::new());
    };
    let highest: Vec<u32> = uids.rev().take(n as usize + 1).collect();
    if highest.len() <= n as usize {
        return (0, String::new());
    }
    let last = highest[n as usize - 1];
    let code = if faults.message_limit_zero {
        "[MESSAGELIMIT 0 0] ".to_owned()
    } else if faults.message_limit_without_uid {
        format!("[MESSAGELIMIT {n}] ")
    } else {
        format!("[MESSAGELIMIT {n} {last}] ")
    };
    (last, code)
}

/// Generates the `PREVIEW` text for `raw`: the first 200 characters of part `1` with collapsed whitespace.
fn preview(raw: &[u8]) -> String {
    let text = mime::section(raw, "1").unwrap_or_default();
    let words = String::from_utf8_lossy(&text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    words.chars().take(200).collect()
}

fn fetch_response(seq: usize, items: &[Vec<u8>]) -> Vec<u8> {
    let mut out = format!("* {seq} FETCH (").into_bytes();
    out.extend(items.join(&b' '));
    out.extend(b")\r\n");
    out
}

/// Increments `count` and returns `None` to drop the connection once at `drop_on`, or `Some(hang)`.
fn count_fetch(count: &mut usize, drop_on: &mut Option<usize>, hang: bool) -> Option<bool> {
    *count += 1;
    if *drop_on == Some(*count) {
        *drop_on = None;
        return None;
    }
    Some(hang)
}

/// Extracts the section spec from `BODY.PEEK[<spec>]`, returning `None` for non-body or header items.
fn body_section(item: &str) -> Option<&str> {
    const PREFIX: &str = "BODY.PEEK[";
    let spec = item
        .get(..PREFIX.len())?
        .eq_ignore_ascii_case(PREFIX)
        .then(|| &item[PREFIX.len()..])?
        .strip_suffix(']')?;
    let part = spec.strip_suffix(".MIME").unwrap_or(spec);
    part.bytes()
        .all(|b| b.is_ascii_digit() || b == b'.')
        .then_some(spec)
}

/// Extracts the requested item list from `UID FETCH <set> (<items>) [modifiers]`.
fn fetch_items(args: &[Tok]) -> Vec<String> {
    match args.get(1) {
        Some(Tok::List(items)) => items.iter().map(Tok::text).collect(),
        Some(other) => vec![other.text()],
        None => Vec::new(),
    }
}

/// Returns the `BODY.PEEK[HEADER.FIELDS ...]` item if `items` requests message headers.
fn header_item(items: &[String]) -> Option<&String> {
    items.iter().find(|i| {
        i.to_ascii_uppercase()
            .starts_with("BODY.PEEK[HEADER.FIELDS")
    })
}

/// A response the client can't read: one of a kind it reads that doesn't follow the syntax.
/// A kind it doesn't know would say nothing to it and be passed over.
const GARBLED: &str = "* 1 FETCH (((\r\n";

/// Breaks an untagged response while leaving what kind it is: `* 3 EXISTS` becomes
/// `* 3 EXISTS (((`, and `* LIST () "/" a` becomes `* LIST (((`.
fn garbled(line: &[u8]) -> Vec<u8> {
    let mut words = line.split(|&b| b == b' ');
    let star = words.next().unwrap_or_default();
    let second = words.next().unwrap_or_default();
    let mut kept = [star, second].join(&b' ');
    if second.iter().all(u8::is_ascii_digit) {
        kept.push(b' ');
        kept.extend(words.next().unwrap_or_default());
    }
    kept.truncate(kept.trim_ascii_end().len());
    kept.extend(b" (((\r\n");
    kept
}

/// Applies [`Faults::garble`] and [`Faults::omit`] to an outgoing response.
fn garble(state: &mut ServerState, out: Vec<u8>) -> Vec<u8> {
    let out = replace_line(&mut state.faults.garble, out, garbled);
    replace_line(&mut state.faults.omit, out, |_| Vec::new())
}

/// Replaces the first line matching `pattern` with what `with` makes of it, and clears
/// `pattern` after firing.
fn replace_line(
    pattern: &mut Option<String>,
    out: Vec<u8>,
    with: impl Fn(&[u8]) -> Vec<u8>,
) -> Vec<u8> {
    let Some(p) = pattern.as_deref() else {
        return out;
    };
    let mut result = Vec::with_capacity(out.len());
    let mut done = false;
    for line in out.split_inclusive(|&b| b == b'\n') {
        if !done && line.windows(p.len()).any(|w| w == p.as_bytes()) {
            result.extend(with(line));
            done = true;
        } else {
            result.extend_from_slice(line);
        }
    }
    if done {
        *pattern = None;
    }
    result
}

/// Returns a closure testing whether a UID belongs to `set` (such as `1:3,7,9:*`).
///
/// Resolves `*` to the mailbox's highest UID once per command so large mailboxes do not
/// scan all messages on every check.
fn uid_set<'a>(set: &'a str, mb: &'a FakeMailbox) -> impl Fn(u32) -> bool + 'a {
    let max_uid = std::cell::OnceCell::new();
    move |uid| {
        set_contains(set, uid, || {
            *max_uid.get_or_init(|| mb.messages.iter().map(|m| m.uid).max().unwrap_or(0))
        })
    }
}

/// Returns `true` if `set` contains `n`, resolving `*` using `star`.
fn set_contains(set: &str, n: u32, star: impl Fn() -> u32) -> bool {
    let bound = |s: &str| {
        if s == "*" {
            star()
        } else {
            s.parse().unwrap_or(0)
        }
    };
    set.split(',').any(|part| match part.split_once(':') {
        Some((a, b)) => {
            let (a, b) = (bound(a), bound(b));
            (a.min(b)..=a.max(b)).contains(&n)
        }
        None => bound(part) == n,
    })
}

/// Returns the byte offset immediately after the header's terminating CRLF (or `raw.len()` if none).
fn header_end(raw: &[u8]) -> usize {
    raw.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map_or(raw.len(), |p| p + 2)
}

/// Extracts header lines (including folded continuations) matching `fields`, plus the trailing blank line.
fn filter_headers(raw: &[u8], fields: &[String]) -> Vec<u8> {
    let end = header_end(raw);
    let mut out = Vec::new();
    let mut keep = false;
    for line in raw[..end].split_inclusive(|&b| b == b'\n') {
        if !line.starts_with(b" ") && !line.starts_with(b"\t") {
            let name = line.split(|&b| b == b':').next().unwrap_or_default();
            keep = fields.contains(&String::from_utf8_lossy(name).trim().to_ascii_lowercase());
        }
        if keep {
            out.extend_from_slice(line);
        }
    }
    out.extend_from_slice(b"\r\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_header_fields() {
        let raw = b"From: a\r\nX-Spam: yes\r\n continued\r\nSubject: hi\r\n there\r\n\r\nbody";
        assert_eq!(
            filter_headers(raw, &["subject".into(), "from".into()]),
            b"From: a\r\nSubject: hi\r\n there\r\n\r\n"
        );
    }
}
