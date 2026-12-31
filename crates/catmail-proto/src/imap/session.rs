use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::ops::RangeInclusive;
use std::time::{Duration, Instant};

use catmail_types::{
    Address, FlagState, Flags, FolderRole, GmailLabel, PartPath, Security, ServerConfig,
};
use secrecy::ExposeSecret;

use super::command::{Command, Literals};
use super::connection::{Connection, Response};
use super::parse::{Code, Item, Line, Listed, Section, Status};
use super::{
    Capabilities, ChangedFlags, Error, FetchedMessage, Items, ListedMailbox, MailboxStatus, Result,
    UidStatus, utf7,
};
use crate::Credentials;
use crate::credentials::Login;
use crate::mime::{Headers, MimeNode, SUMMARY_HEADER_FIELDS, parse_headers, preview_snippet};
use crate::{TlsConfig, net};

mod text_search;

pub use text_search::{TextSearch, needs_charset};

/// Client name sent in the IMAP `ID` command (RFC 2971) during [`Session::login`].
const CLIENT_NAME: &str = "catmail";
const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// An IMAP connection, from greeting to logout.
///
/// Reading never changes server state: mailboxes are opened with `EXAMINE`, and bodies
/// are fetched with `BODY.PEEK`, which leaves `\Seen` untouched. Writes require a
/// mailbox opened with [`select`](Self::select) (for flags, moves, and deletions) or
/// [`append`](Self::append).
pub struct Session {
    conn: Connection,
    caps: Capabilities,
    /// Set from a `PREAUTH` greeting or after [`login`](Self::login).
    authenticated: bool,
    selected: Option<Opened>,
    opened: Instant,
    /// Text-search strategy chosen from the server greeting, unless the server is Gmail.
    greeted: TextSearch,
    /// Whether the server actually filters by the search string (confirmed when a probe
    /// for nonexistent text returns no matches). `None` until probed.
    heeds_text: Option<bool>,
    /// Whether the server leaves the `SEARCH` response out when nothing matches (see
    /// [`silent_when_none`](Self::silent_when_none)). `None` until a search came back
    /// without one.
    silent_when_none: Option<bool>,
}

struct Opened {
    /// Mailbox name as the server spells it.
    name: String,
    /// Mailbox status reported when opening it.
    status: MailboxStatus,
    /// `true` if opened with `SELECT` rather than `EXAMINE`.
    writable: bool,
}

/// Destination UIDs produced by a `COPY` or `MOVE` command (`COPYUID`, RFC 4315).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyUid {
    /// `UIDVALIDITY` of the target mailbox.
    pub uidvalidity: u32,
    /// Pairs of `(source_uid, destination_uid)`.
    pub uids: Vec<(u32, u32)>,
}

impl Session {
    /// Connects and secures the connection according to `server.security`.
    ///
    /// With `STARTTLS`, a server that does not advertise it fails with an error; the
    /// connection never silently downgrades.
    pub async fn connect(
        server: &ServerConfig,
        tls: &TlsConfig,
        timeout: Duration,
    ) -> Result<Self> {
        let opened = Instant::now();
        let (stream, server_name) = net::connect(server, tls, timeout).await?;
        let mut conn = Connection::new(stream, timeout);
        let greeting = conn.greeting().await?;
        // Before STARTTLS, the greeting may be tampered with; this only affects text-search selection.
        let greeted = TextSearch::of_greeting(&greeting.text);
        let mut caps = match greeting.code {
            Some(Code::Capability(caps)) => caps.into_iter().collect(),
            _ => Capabilities::default(),
        };
        let authenticated = match greeting.status {
            Status::Ok => false,
            // Already authenticated, so STARTTLS is no longer allowed.
            Status::PreAuth if server.security == Security::StartTls => {
                return Err(Error::Unsupported("STARTTLS (server sent PREAUTH)"));
            }
            Status::PreAuth => true,
            Status::Bye | Status::No | Status::Bad => {
                return Err(Error::Rejected(greeting.text));
            }
        };

        if server.security == Security::StartTls {
            if caps.is_empty() {
                caps = request_capabilities(&mut conn).await?;
            }
            if !caps.has("STARTTLS") {
                return Err(Error::Unsupported("STARTTLS"));
            }
            conn.execute(Command::new("STARTTLS")).await?;
            let tls_stream = net::start_tls(conn.into_stream(), &server_name, tls, timeout).await?;
            // The TLS stream does not send a new greeting.
            conn = Connection::new(Box::new(tls_stream), timeout);
            // Discard any capabilities learned before STARTTLS in case they were tampered with.
            caps = Capabilities::default();
        }
        if caps.is_empty() {
            caps = request_capabilities(&mut conn).await?;
        }
        let mut session = Self {
            conn,
            caps: Capabilities::default(),
            authenticated,
            selected: None,
            opened,
            greeted,
            heeds_text: None,
            silent_when_none: None,
        };
        session.set_capabilities(caps);
        Ok(session)
    }

    /// Returns the instant when [`connect`](Self::connect) started.
    pub fn opened(&self) -> Instant {
        self.opened
    }

    pub fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    fn set_capabilities(&mut self, caps: Capabilities) {
        self.conn.set_literals(if caps.has("LITERAL+") {
            Literals::NonSynchronizing
        } else if caps.has("LITERAL-") {
            Literals::NonSynchronizingUpTo4k
        } else {
            Literals::Synchronizing
        });
        self.caps = caps;
    }

    /// Authenticates (unless the server already sent a `PREAUTH` greeting), then
    /// identifies the client with `ID`.
    pub async fn login(&mut self, credentials: &Credentials) -> Result<()> {
        if !self.authenticated {
            self.authenticate(credentials).await?;
        }
        self.identify().await
    }

    async fn authenticate(&mut self, credentials: &Credentials) -> Result<()> {
        let login = credentials
            .login(|mechanism| self.caps.has(&format!("AUTH={mechanism}")))
            .map_err(Error::Unsupported)?;
        let response = match login {
            Login::Sasl(sasl) => self.conn.authenticate(sasl).await?,
            Login::Password(..) if self.caps.has("LOGINDISABLED") => {
                return Err(Error::Unsupported("a password login mechanism"));
            }
            Login::Password(username, password) => {
                let command = Command::new("LOGIN")
                    .astring(username.as_bytes())
                    .and_then(|c| c.astring(password.expose_secret().as_bytes()))
                    .map_err(|_| Error::AuthFailed("username or password contains a NUL".into()))?;
                self.conn.execute(command).await.map_err(|e| match e {
                    Error::Command { text, .. } => Error::AuthFailed(text),
                    other => other,
                })?
            }
        };
        // Capabilities usually change after login, and servers often include them in the tagged OK.
        let caps = match capabilities_in(&response) {
            Some(caps) => caps,
            None => request_capabilities(&mut self.conn).await?,
        };
        self.set_capabilities(caps);
        self.authenticated = true;
        Ok(())
    }

    /// Sends `ID` (RFC 2971) if the server supports it.
    ///
    /// NetEase (163, 126, yeah.net) refuses to open any mailbox unless the client identifies
    /// itself (`NO Unsafe Login`). Sends only the client name and version—nothing about the
    /// host system—and ignores `NO`, `BAD`, or unparseable replies.
    async fn identify(&mut self) -> Result<()> {
        if !self.caps.has("ID") {
            return Ok(());
        }
        let fields = ["name", CLIENT_NAME, "version", CLIENT_VERSION];
        let command = Command::new("ID").list(fields, |c, field| c.string(field.as_bytes()))?;
        match self.conn.execute_lossy(command).await {
            Ok(_) => Ok(()),
            Err(Error::Command { text, .. }) => {
                tracing::debug!(%text, "server refused ID");
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    /// Lists every mailbox.
    ///
    /// Returns [`Error::Incomplete`] if `INBOX` is missing from the listing even though the
    /// account has an `INBOX`, preventing a truncated listing from looking like deleted folders.
    pub async fn list(&mut self) -> Result<Vec<ListedMailbox>> {
        let response = self
            .conn
            .execute(Command::new("LIST").raw("\"\" \"*\""))
            .await?;
        let mut mailboxes = Vec::new();
        for data in response.data {
            let Line::List(list) = data else {
                continue;
            };
            // INBOX is case-insensitive; all other names keep the server's exact spelling.
            let selectable = selectable(&list);
            let inferiors = !list.has("\\Noinferiors");
            let special_use = list.attributes.iter().find_map(|a| special_use(a));
            let raw_name = if list.name.eq_ignore_ascii_case("INBOX") {
                "INBOX".to_owned()
            } else {
                list.name
            };
            mailboxes.push(ListedMailbox {
                name: utf7::decode(&raw_name).unwrap_or_else(|| raw_name.clone()),
                raw_name,
                delimiter: list.delimiter,
                selectable,
                inferiors,
                special_use,
            });
        }
        if !mailboxes.iter().any(|m| m.raw_name == "INBOX") && self.has_inbox().await? {
            return Err(Error::Incomplete("LIST"));
        }
        Ok(mailboxes)
    }

    /// Checks read-only whether `INBOX` exists, leaving no mailbox selected.
    ///
    /// Per RFC 3501 §6.3.8, `LIST` always includes `INBOX` unless the user has none, in which
    /// case `EXAMINE INBOX` fails.
    async fn has_inbox(&mut self) -> Result<bool> {
        self.deselect();
        match self
            .conn
            .execute(Command::new("EXAMINE").raw("INBOX"))
            .await
        {
            Ok(_) => Ok(true),
            Err(Error::Command { .. }) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Opens `raw_name` read-only with `EXAMINE`, enabling `MODSEQ` reporting if `CONDSTORE` is supported.
    pub async fn examine(&mut self, raw_name: &str) -> Result<MailboxStatus> {
        self.open(raw_name, false).await
    }

    /// Opens `raw_name` read-write with `SELECT` for [`uid_store`](Self::uid_store),
    /// [`uid_move`](Self::uid_move), and [`uid_delete`](Self::uid_delete).
    ///
    /// Unlike `EXAMINE`, `SELECT` may clear `\Recent`, which this client does not rely on.
    pub async fn select(&mut self, raw_name: &str) -> Result<MailboxStatus> {
        self.open(raw_name, true).await
    }

    async fn open(&mut self, raw_name: &str, writable: bool) -> Result<MailboxStatus> {
        self.deselect();
        let command = if writable { "SELECT" } else { "EXAMINE" };
        let mut body = Command::new(command).astring(raw_name.as_bytes())?;
        if self.condstore() {
            body = body.raw("(CONDSTORE)");
        }
        let response = self.conn.execute(body).await?;

        let (mut uidvalidity, mut uidnext, mut highest_modseq, mut no_modseq) =
            (None, None, None, false);
        for code in &response.codes {
            match code {
                Code::UidValidity(v) => uidvalidity = Some(*v),
                Code::UidNext(n) => uidnext = Some(*n),
                Code::HighestModSeq(m) => highest_modseq = Some(*m),
                Code::Other(name) if name == "NOMODSEQ" => no_modseq = true,
                _ => {}
            }
        }
        // EXISTS tells us whether messages were expunged; defaulting to 0 would wipe the folder.
        let exists = response
            .data
            .iter()
            .filter_map(|d| match d {
                Line::Exists(n) => Some(*n),
                _ => None,
            })
            .next_back();
        // The server opened the mailbox, so this isn't a refusal: part of its answer is missing.
        let status = MailboxStatus {
            uidvalidity: uidvalidity.ok_or(Error::Incomplete(command))?,
            uidnext,
            exists: exists.ok_or(Error::Incomplete(command))?,
            highest_modseq: highest_modseq.filter(|_| self.condstore() && !no_modseq),
        };
        self.selected = Some(Opened {
            name: raw_name.to_owned(),
            status,
            writable,
        });
        self.conn.mailbox_opened(status.exists);
        Ok(status)
    }

    /// Returns the `UIDVALIDITY` observed when [`examine`](Self::examine) opened `raw_name`,
    /// if `raw_name` is still open read-only and `uid` is below its initial `UIDNEXT`.
    ///
    /// Returns `None` if `UIDNEXT` was absent. A message that arrived after `EXAMINE` cannot be
    /// fetched on this connection until the server reports it (Gmail returns no data for it).
    /// `UIDVALIDITY` stays valid while the mailbox remains open (RFC 3501 §2.3.1.1; servers that
    /// rebuild it drop the session, as Dovecot does), so callers do not need to re-`EXAMINE`.
    /// Other opening metadata may be stale, so it is omitted.
    pub fn examined(&self, raw_name: &str, uid: u32) -> Option<u32> {
        self.read_only()
            .filter(|o| o.name == raw_name)
            .filter(|o| o.status.uidnext.is_some_and(|next| uid < next))
            .map(|o| o.status.uidvalidity)
    }

    /// Returns the raw name and `UIDVALIDITY` of the mailbox currently open read-only.
    ///
    /// `UIDVALIDITY` holds as long as the mailbox stays open (see [`examined`](Self::examined)).
    /// Messages that arrived after opening are visible once the server reports `EXISTS`, which
    /// it can send in response to any command. Returns `None` if the server last reported the
    /// mailbox as empty: we send no commands for an empty mailbox, so the server never reports
    /// mail that arrives later.
    pub fn examined_mailbox(&self) -> Option<(&str, u32)> {
        self.read_only()
            .filter(|_| self.conn.exists() > 0)
            .map(|o| (o.name.as_str(), o.status.uidvalidity))
    }

    fn read_only(&self) -> Option<&Opened> {
        self.selected.as_ref().filter(|o| !o.writable)
    }

    /// Sends `NOOP` to keep an idle connection alive and verify it still responds.
    ///
    /// Ignores mailbox change notifications in the response; use [`poll`](Self::poll) to
    /// inspect the selected mailbox.
    pub async fn noop(&mut self) -> Result<()> {
        // Only the tagged answer matters.
        self.conn.execute_lossy(Command::new("NOOP")).await?;
        Ok(())
    }

    /// Polls the selected mailbox for changes using `NOOP` (RFC 3501 §6.1.2), the non-`IDLE`
    /// counterpart to [`idle`](Self::idle).
    ///
    /// Returns `Some(ChangedFlags)` if the server reported any change (in this response or an
    /// earlier one) since the mailbox was opened, or `None` if nothing changed. Fails if no
    /// mailbox is selected.
    pub async fn poll(&mut self) -> Result<Option<ChangedFlags>> {
        self.selected_status()?;
        let changed = self.conn.noop().await?;
        self.changes(changed).await
    }

    /// Returns whether the server supports `IDLE` (RFC 2177) for [`idle`](Self::idle).
    pub fn can_idle(&self) -> bool {
        self.caps.has("IDLE")
    }

    /// Waits on the selected mailbox for a server change (`IDLE`; see
    /// [`can_idle`](Self::can_idle)), until `stop` resolves, or until `max` elapses.
    ///
    /// Returns `Some(ChangedFlags)` if the server reported new mail, expunges, or flag changes,
    /// including changes already reported during earlier commands since the mailbox was opened.
    /// Including prior notices ensures one-shot server updates are not missed. Changes made by
    /// this session count too.
    pub async fn idle(
        &mut self,
        stop: impl Future<Output = ()>,
        max: Duration,
    ) -> Result<Option<ChangedFlags>> {
        if !self.can_idle() {
            return Err(Error::Unsupported("IDLE"));
        }
        self.selected_status()?;
        let changed = self.conn.mailbox_changed() || self.conn.idle(stop, max).await?;
        self.changes(changed).await
    }

    /// Converts connection change flags into the return value for [`idle`](Self::idle) or
    /// [`poll`](Self::poll).
    ///
    /// Only flag updates received inside `idle` or `poll` are treated as external changes;
    /// `FETCH` responses outside them usually answer our own commands. Always returns
    /// [`ChangedFlags::Unknown`] when `CONDSTORE` is active, because changes are tracked via
    /// `MODSEQ` instead.
    async fn changes(&mut self, changed: bool) -> Result<Option<ChangedFlags>> {
        // Always drain tracked sequences so future updates start from a clean slate.
        let seqs = self.conn.take_changed_flags();
        if !changed {
            return Ok(None);
        }
        Ok(Some(self.changed_flags(seqs).await?))
    }

    /// Resolves sequence numbers from unsolicited `FETCH (FLAGS)` updates (`seqs`) to UIDs.
    ///
    /// Runs immediately before the next `EXPUNGE` or command can invalidate those sequence
    /// numbers; `FETCH` by sequence number does not trigger `EXPUNGE` (RFC 3501 §7.4.1).
    async fn changed_flags(&mut self, seqs: Option<Vec<u32>>) -> Result<ChangedFlags> {
        let seqs = match seqs {
            Some(seqs) if seqs.is_empty() => return Ok(ChangedFlags::default()),
            Some(seqs) if !self.modseq_enabled() => seqs,
            _ => return Ok(ChangedFlags::Unknown),
        };
        let Some(set) = uid_set(&seqs) else {
            return Ok(ChangedFlags::Unknown);
        };
        let fetch = Command::new("FETCH").raw(&set).raw("(UID)");
        match self.conn.execute(fetch).await {
            Ok(response) => Ok(ChangedFlags::Uids(
                group_fetches(response, |_| true).into_keys().collect(),
            )),
            Err(e) if !e.is_fatal() => {
                tracing::debug!(error = %e, "can't tell whose flags changed");
                Ok(ChangedFlags::Unknown)
            }
            Err(e) => Err(e),
        }
    }

    /// Sets `add` flags and clears `remove` flags on `uids` in the selected mailbox, leaving
    /// all other flags untouched. Missing UIDs are skipped, as IMAP specifies.
    pub async fn uid_store(&mut self, uids: &[u32], add: Flags, remove: Flags) -> Result<()> {
        for (kind, flags) in [("+FLAGS.SILENT", add), ("-FLAGS.SILENT", remove)] {
            if flags.is_empty() {
                continue;
            }
            let flags = format!("({})", system_flags(flags));
            self.change_uids(uids, false, |set| {
                Ok(Command::new("UID STORE").raw(set).raw(kind).raw(&flags))
            })
            .await?;
        }
        Ok(())
    }

    /// Returns whether the server advertises Gmail extensions (`X-GM-EXT-1`), enabling
    /// [`Items::Gmail`], [`uid_store_labels`](Self::uid_store_labels), and
    /// [`uid_search_gm_msgid`](Self::uid_search_gm_msgid).
    pub fn is_gmail(&self) -> bool {
        self.caps.has("X-GM-EXT-1")
    }

    fn require_gmail(&self) -> Result<()> {
        if !self.is_gmail() {
            return Err(Error::Unsupported("X-GM-EXT-1"));
        }
        Ok(())
    }

    /// Adds `add` and removes `remove` Gmail labels on `uids` in the selected mailbox, leaving
    /// other labels (including those hidden from IMAP) untouched.
    ///
    /// To toggle the Starred state, set or clear `\Flagged` with [`uid_store`](Self::uid_store).
    pub async fn uid_store_labels(
        &mut self,
        uids: &[u32],
        add: &[GmailLabel],
        remove: &[GmailLabel],
    ) -> Result<()> {
        self.require_gmail()?;
        for (kind, labels) in [("+X-GM-LABELS", add), ("-X-GM-LABELS", remove)] {
            if labels.is_empty() {
                continue;
            }
            self.change_uids(uids, false, |set| {
                Command::new("UID STORE")
                    .raw(set)
                    .raw(kind)
                    .list(labels, |command, label| match label {
                        GmailLabel::System(role) => system_label(*role)
                            .map(|name| command.raw(name))
                            .ok_or_else(|| {
                                Error::InvalidInput(format!("no Gmail label for {}", role.as_str()))
                            }),
                        GmailLabel::User { remote_name, .. } => {
                            command.astring(remote_name.as_bytes())
                        }
                    })
            })
            .await?;
        }
        Ok(())
    }

    /// Returns whether the server supports `MOVE` (RFC 6851) for [`uid_move`](Self::uid_move).
    pub fn can_move(&self) -> bool {
        self.caps.has("MOVE")
    }

    /// Fetches `UIDVALIDITY` and `UIDNEXT` for `raw_name` via `STATUS` without opening it.
    ///
    /// Do not call on the currently selected mailbox. Fields omitted by the server are `None`,
    /// and the caller must handle missing values. A lost `STATUS` line gives the same result
    /// as a server that names neither field (NetEase), so `None` doesn't mean the mailbox has
    /// no such value.
    pub async fn status(&mut self, raw_name: &str) -> Result<UidStatus> {
        let command = Command::new("STATUS")
            .astring(raw_name.as_bytes())?
            .raw("(UIDVALIDITY UIDNEXT)");
        let response = self.conn.execute(command).await?;
        let mut found = UidStatus::default();
        for data in &response.data {
            let Line::MailboxStatus {
                uidvalidity,
                uidnext,
            } = data
            else {
                continue;
            };
            found.uidvalidity = uidvalidity.or(found.uidvalidity);
            found.uidnext = uidnext.or(found.uidnext);
        }
        Ok(found)
    }

    /// Moves `uids` from the selected mailbox to `to` using `UID MOVE` (RFC 6851; see
    /// [`can_move`](Self::can_move)).
    ///
    /// Returns destination UID mappings if the server provides `COPYUID` (`UIDPLUS`). Missing
    /// UIDs are skipped, making `uid_move` safe to retry.
    pub async fn uid_move(&mut self, uids: &[u32], to: &str) -> Result<Option<CopyUid>> {
        if !self.can_move() {
            return Err(Error::Unsupported("MOVE"));
        }
        self.copy_or_move(uids, to, "UID MOVE").await
    }

    /// Copies `uids` from the selected mailbox to `to` (paired with [`uid_delete`](Self::uid_delete)
    /// to emulate a move when `MOVE` is unsupported).
    ///
    /// Unlike `MOVE`, retrying a copy after a lost response creates duplicate messages. Returns
    /// destination UID mappings if the server provides `COPYUID` (`UIDPLUS`).
    pub async fn uid_copy(&mut self, uids: &[u32], to: &str) -> Result<Option<CopyUid>> {
        self.copy_or_move(uids, to, "UID COPY").await
    }

    async fn copy_or_move(
        &mut self,
        uids: &[u32],
        to: &str,
        command: &'static str,
    ) -> Result<Option<CopyUid>> {
        let copy = command == "UID COPY";
        let answers = self
            .change_uids(uids, copy, |set| {
                Command::new(command).raw(set).astring(to.as_bytes())
            })
            .await?;
        Ok(copy_uids(&answers, uids.len()))
    }

    /// Permanently deletes `uids` from the selected mailbox by setting `\Deleted` and expunging.
    ///
    /// Uses `UID EXPUNGE` when `UIDPLUS` is supported. Servers without `UIDPLUS` only offer
    /// plain `EXPUNGE`, which removes every message marked `\Deleted` in the mailbox. If none
    /// of `uids` still exist (e.g., on a retried delete), skips expunging so other messages
    /// marked `\Deleted` are not removed.
    pub async fn uid_delete(&mut self, uids: &[u32]) -> Result<()> {
        if uids.iter().all(|&uid| uid == 0) {
            return Ok(());
        }
        // Search explicitly rather than trusting STORE responses: servers may not echo a flag
        // that was already set, which is unsafe to rely on before plain EXPUNGE.
        if !self.caps.has("UIDPLUS") && self.uid_search_uids(uids).await?.is_empty() {
            return Ok(());
        }
        self.uid_store(uids, Flags::DELETED, Flags::empty()).await?;
        if self.caps.has("UIDPLUS") {
            self.change_uids(uids, false, |set| Ok(Command::new("UID EXPUNGE").raw(set)))
                .await?;
        } else {
            // Plain EXPUNGE ignores message limits (RFC 9738 §3.1).
            self.change(Command::new("EXPUNGE")).await?;
        }
        Ok(())
    }

    /// Runs a mutating command across `uids` in the selected mailbox (see [`change`](Self::change)),
    /// building each batch with `command`, and returns all responses.
    ///
    /// If the server enforces a per-command message limit (RFC 9738), batches are sent from the
    /// highest UID down:
    /// - Initial batch size comes from the advertised limit (`MESSAGELIMIT=<n>`, or
    ///   `SAVELIMIT=<n>` for `COPY`).
    /// - If the server rejects a batch as too large (`NO [MESSAGELIMIT <n>]`), retries with
    ///   smaller batches because nothing was applied.
    /// - If the server processes only a prefix from the highest UID down (`OK [MESSAGELIMIT <n>
    ///   <LastUID>]`), continues with UIDs below `<LastUID>`. Fails with [`Error::Truncated`]
    ///   if the server omits `<LastUID>` or makes no downward progress.
    ///
    /// Nonexistent UIDs still count toward the server limit, so a batch never exceeds it. If a
    /// later batch fails after earlier batches succeeded, those earlier changes persist; for
    /// `COPY`, which is atomic per command, returns [`Error::Truncated`] so callers do not
    /// assume nothing was copied.
    async fn change_uids(
        &mut self,
        uids: &[u32],
        copy: bool,
        command: impl Fn(&str) -> Result<Command>,
    ) -> Result<Vec<Response>> {
        let mut rest = uids.to_vec();
        rest.sort_unstable();
        rest.dedup();
        rest.retain(|&uid| uid != 0);
        let mut size = self
            .caps
            .message_limit(copy)
            .map_or(rest.len(), |limit| limit as usize);
        let mut answers = Vec::new();
        while !rest.is_empty() {
            let start = rest.len().saturating_sub(size);
            let part = &rest[start..];
            let set = uid_set(part).expect("a part has a UID");
            let body = command(&set)?;
            let name = body.name;
            let response = match self.change(body).await {
                Ok(response) => response,
                Err(Error::MessageLimit { limit, .. }) if (limit as usize) < part.len() => {
                    size = limit as usize;
                    continue;
                }
                // A rejected COPY copies nothing, but earlier batches already succeeded; do not
                // let the caller treat the whole operation as failed.
                Err(e) if copy && !answers.is_empty() && !e.is_fatal() => {
                    tracing::debug!(error = %e, "COPY refused after some parts were copied");
                    return Err(Error::Truncated(name));
                }
                Err(e) => return Err(e),
            };
            // Remaining UIDs in this batch that the server did not process.
            let kept = match response.message_limit() {
                None => 0,
                Some(Some(last)) if part.last().is_some_and(|&highest| last <= highest) => {
                    part.partition_point(|&uid| uid < last)
                }
                Some(_) => return Err(Error::Truncated(name)),
            };
            answers.push(response);
            rest.truncate(start + kept);
        }
        Ok(answers)
    }

    /// Executes a command that modifies the selected mailbox.
    ///
    /// Only the tagged status and `COPYUID` matter, so unparseable untagged responses (such as
    /// unsolicited `FETCH` items) are ignored instead of failing a command that already succeeded.
    async fn change(&mut self, command: Command) -> Result<Response> {
        if !self.selected.as_ref().is_some_and(|o| o.writable) {
            return Err(Error::Protocol(format!(
                "{} needs a mailbox opened with SELECT",
                command.name
            )));
        }
        self.conn.execute_lossy(command).await
    }

    /// Appends `message` to `raw_name` with `flags`.
    ///
    /// Returns `(UIDVALIDITY, UID)` if the server sends `APPENDUID` (`UIDPLUS`). If the server
    /// rejects the command before accepting the literal, the command still ends cleanly with a
    /// normal error.
    pub async fn append(
        &mut self,
        raw_name: &str,
        flags: Flags,
        message: &[u8],
    ) -> Result<Option<(u32, u32)>> {
        let mut command = Command::new("APPEND").astring(raw_name.as_bytes())?;
        if !flags.is_empty() {
            command = command.raw(&format!("({})", system_flags(flags)));
        }
        let command = command.literal(message)?;
        let response = self.conn.execute(command).await?;
        Ok(response.codes.iter().find_map(|code| match code {
            Code::AppendUid { uidvalidity, uids } => {
                expand(uids).next().map(|uid| (*uidvalidity, uid))
            }
            _ => None,
        }))
    }

    /// Returns ascending UIDs in the selected mailbox matching `message_id` (without brackets).
    pub async fn uid_search_message_id(&mut self, message_id: &str) -> Result<Vec<u32>> {
        let search = Command::new("UID SEARCH")
            .raw("HEADER Message-ID")
            .string(format!("<{message_id}>").as_bytes())
            .map_err(|_| Error::Protocol(format!("invalid Message-ID `{message_id}`")))?;
        self.uid_search(search).await
    }

    /// Returns UIDs in the selected mailbox matching `X-GM-MSGID` (at most one), on Gmail.
    pub async fn uid_search_gm_msgid(&mut self, msgid: u64) -> Result<Vec<u32>> {
        self.require_gmail()?;
        let search = Command::new("UID SEARCH").raw(&format!("X-GM-MSGID {msgid}"));
        self.uid_search(search).await
    }

    /// Returns all UIDs in the selected mailbox in ascending order.
    ///
    /// Fails with [`Error::Incomplete`] unless the server names as many messages as it says
    /// the mailbox has when the search ends: the caller takes every message that is missing
    /// here for expunged. A message that arrives or goes meanwhile can fail it too, and the
    /// caller asks again later.
    pub async fn uid_search_all(&mut self) -> Result<Vec<u32>> {
        let uids = self
            .uid_search(Command::new("UID SEARCH").raw("ALL"))
            .await?;
        if uids.len() != self.selected_exists()? as usize {
            return Err(INCOMPLETE_SEARCH);
        }
        Ok(uids)
    }

    /// Returns ascending UIDs `>= first` in the selected mailbox.
    ///
    /// Filters out the highest UID when it is below `first`, because `UID <first>:*` still
    /// matches `*` in IMAP.
    pub async fn uid_search_from(&mut self, first: u32) -> Result<Vec<u32>> {
        if first == 0 {
            return self.uid_search_all().await;
        }
        let search = Command::new("UID SEARCH").raw(&format!("UID {first}:*"));
        let mut uids = self.uid_search(search).await?;
        uids.retain(|&uid| uid >= first);
        Ok(uids)
    }

    /// Returns the highest UID in the selected mailbox, or `None` if the mailbox is empty.
    ///
    /// Gives a lower bound for `UIDNEXT` when a server does not advertise it. Fails with
    /// [`Error::Incomplete`] unless a mailbox that has messages answers with exactly one.
    pub async fn last_uid(&mut self) -> Result<Option<u32>> {
        let uids = self
            .uid_search(Command::new("UID SEARCH").raw("UID *"))
            .await?;
        match (uids.as_slice(), self.selected_exists()?) {
            ([], 0) => Ok(None),
            (&[uid], 1..) => Ok(Some(uid)),
            _ => Err(INCOMPLETE_SEARCH),
        }
    }

    /// Returns the subset of `uids` that exist in the selected mailbox, in ascending order.
    ///
    /// Fails with [`Error::Incomplete`] if the server names a message that wasn't asked
    /// about.
    pub async fn uid_search_uids(&mut self, uids: &[u32]) -> Result<Vec<u32>> {
        let Some(set) = uid_set(uids) else {
            return Ok(Vec::new());
        };
        let search = Command::new("UID SEARCH").raw("UID").raw(&set);
        let found = self.uid_search(search).await?;
        let wanted: HashSet<u32> = uids.iter().copied().collect();
        if found.iter().any(|uid| !wanted.contains(uid)) {
            return Err(INCOMPLETE_SEARCH);
        }
        Ok(found)
    }

    /// Executes `UID SEARCH` and paginates downward if the server stops at a message limit
    /// (RFC 9738).
    ///
    /// When a limited server searches from the highest UID down and reports where it stopped,
    /// repeats the search for UIDs below that point until the whole range completes. Fails with
    /// [`Error::Truncated`] if the server omits the stop UID or makes no downward progress,
    /// because missing UIDs would look like deleted messages.
    ///
    /// Every command must be answered with a `SEARCH` response, which is how a server says
    /// that nothing matches (RFC 3501 §6.4.4, §7.2.5): [`Error::Incomplete`] where one is
    /// missing, since `OK` alone doesn't tell "nothing found" from a lost answer, unless
    /// the server is one that says it with `OK` alone (see
    /// [`silent_when_none`](Self::silent_when_none)).
    async fn uid_search(&mut self, search: Command) -> Result<Vec<u32>> {
        if self.selected_exists()? == 0 {
            return Ok(Vec::new());
        }
        // Search keys are ANDed, so narrowing the search adds a UID range key below the stop point.
        let every_uid = 1..=u32::MAX;
        let response = self
            .execute_below(
                search.clone(),
                std::slice::from_ref(&every_uid),
                Answer::Search,
                |set| search.clone().raw("UID").raw(set),
            )
            .await?;
        let mut uids: Vec<u32> = response
            .data
            .into_iter()
            .filter_map(|d| match d {
                Line::Search(uids) => Some(uids),
                _ => None,
            })
            .flatten()
            .filter(|&uid| uid != 0)
            .collect();
        uids.sort_unstable();
        uids.dedup();
        Ok(uids)
    }

    /// Returns `From` addresses for the latest `count` messages in an examined mailbox with
    /// `exists` messages, newest first.
    ///
    /// Fetches UIDs by sequence range, then peeks only `HEADER.FIELDS (FROM)` so nothing else is
    /// read or marked `\Seen`. Skips messages without a `From` header or with unparseable data.
    pub async fn latest_senders(&mut self, exists: u32, count: u32) -> Result<Vec<Address>> {
        if exists == 0 || count == 0 {
            return Ok(Vec::new());
        }
        let first = exists.saturating_sub(count - 1).max(1);
        let numbered = Command::new("FETCH")
            .raw(&format!("{first}:{exists}"))
            .raw("(UID)");
        let uids: Vec<u32> = group_fetches(self.conn.execute(numbered).await?, |_| true)
            .into_keys()
            .collect();
        let asked = format!("UID {}", Section::peek_header_fields(&["FROM"]));
        let from = self
            .uid_fetch_all(&uid_ranges(&uids), Answer::Lossy, |set| {
                uid_fetch(set, &asked)
            })
            .await?;
        let wanted: HashSet<u32> = uids.into_iter().collect();
        let mut senders: Vec<(u32, Vec<Address>)> =
            group_fetches(from, |uid| wanted.contains(&uid))
                .into_iter()
                .map(|(uid, items)| {
                    let from = items.into_iter().find_map(|item| match item {
                        Item::Body { section, data } if section == Section::header() => {
                            Some(parse_headers(data.as_deref().unwrap_or_default(), &[]).from)
                        }
                        _ => None,
                    });
                    (uid, from.unwrap_or_default())
                })
                .collect();
        senders.sort_by_key(|(uid, _)| std::cmp::Reverse(*uid));
        Ok(senders.into_iter().flat_map(|(_, from)| from).collect())
    }

    /// Fetches flags, dates, sizes, summary headers, attachment presence, and optional
    /// [`Items`] for `uids`.
    ///
    /// Callers batch large UID lists. Missing UIDs and unparseable responses are omitted, and
    /// responses for unrequested UIDs are ignored.
    pub async fn fetch_summaries(
        &mut self,
        uids: &[u32],
        items: Items,
    ) -> Result<Vec<FetchedMessage>> {
        let (mut fetched, skipped) = self.fetch_summaries_once(uids, true, items).await?;
        // If the parser rejects an optional item (such as BODYSTRUCTURE), the whole response or
        // that item is dropped. Retry missing UIDs without optional items so those messages can
        // still be stored and the folder sync can finish; attachment presence and preview then
        // wait until the full body is downloaded.
        if skipped > 0 {
            let got: HashSet<u32> = fetched.iter().map(|m| m.state.uid).collect();
            let missing: Vec<u32> = uids.iter().copied().filter(|u| !got.contains(u)).collect();
            fetched.extend(self.fetch_summaries_once(&missing, false, items).await?.0);
        }
        Ok(fetched)
    }

    /// Fetches summaries and counts how many responses or `BODYSTRUCTURE` items failed to parse.
    ///
    /// When `optional` is `true`, also requests `BODYSTRUCTURE` and `PREVIEW (LAZY)`, which are
    /// helpful metadata but may be rejected by the parser.
    async fn fetch_summaries_once(
        &mut self,
        uids: &[u32],
        optional: bool,
        items: Items,
    ) -> Result<(Vec<FetchedMessage>, usize)> {
        let ranges = uid_ranges(uids);
        if ranges.is_empty() {
            return Ok((Vec::new(), 0));
        }
        let mut asked = format!(
            "UID FLAGS INTERNALDATE RFC822.SIZE {}",
            Section::peek_header_fields(SUMMARY_HEADER_FIELDS)
        );
        if optional {
            asked.push_str(" BODYSTRUCTURE");
        }
        // Request PREVIEW (LAZY) so the server only returns previews it already has cached,
        // instead of scanning messages on the fly (Dovecot computes none until asked without
        // LAZY). Remaining previews are fetched later with `fetch_previews`.
        if optional && self.supports_preview() {
            asked.push_str(" PREVIEW (LAZY)");
        }
        if self.modseq_enabled() {
            asked.push_str(" MODSEQ");
        }
        if items == Items::Gmail {
            asked.push_str(" X-GM-MSGID X-GM-THRID X-GM-LABELS");
        }
        // Lossy fetch: unparseable responses are skipped so the caller sees which UIDs are missing.
        let response = self
            .uid_fetch_all(&ranges, Answer::Lossy, |set| uid_fetch(set, &asked))
            .await?;

        let mut skipped = response.skipped;
        let wanted: HashSet<u32> = uids.iter().copied().collect();
        let fetched = merge_fetches(response, |uid| wanted.contains(&uid))
            .into_iter()
            .filter_map(|(uid, m)| {
                // We always ask for BODYSTRUCTURE when `optional` is true, so `None` means
                // that the parser couldn't read it and left it out.
                let has_attachments = match m.has_attachments {
                    Some(has) => has,
                    None if optional => {
                        skipped += 1;
                        return None;
                    }
                    None => false,
                };
                // Skip messages missing FLAGS, summary headers, or required Gmail items so we do
                // not store incomplete state; INTERNALDATE and RFC822.SIZE are optional.
                let state = m.state(uid, items)?;
                let (gm_msgid, gm_thrid) = match items {
                    Items::Standard => (None, None),
                    Items::Gmail => (Some(m.gm_msgid?), Some(m.gm_thrid?)),
                };
                Some(FetchedMessage {
                    state,
                    internal_date: m.internal_date,
                    size: m.size,
                    headers: *m.headers?,
                    has_attachments,
                    gm_msgid,
                    gm_thrid,
                    preview: m.preview.map(|p| preview_snippet(&p)),
                })
            })
            .collect();
        Ok((fetched, skipped))
    }

    /// Returns whether the server supports `PREVIEW` (RFC 8970).
    pub fn supports_preview(&self) -> bool {
        self.caps.has("PREVIEW")
    }

    /// Fetches text preview snippets for `uids` (RFC 8970 `PREVIEW`; see
    /// [`FetchedMessage::preview`]), computing them on demand where none are cached.
    ///
    /// Maps each UID to `None` when the server cannot generate a preview, and omits missing
    /// UIDs or unparseable responses. Requires [`supports_preview`](Self::supports_preview).
    pub async fn fetch_previews(&mut self, uids: &[u32]) -> Result<BTreeMap<u32, Option<String>>> {
        let ranges = uid_ranges(uids);
        if ranges.is_empty() {
            return Ok(BTreeMap::new());
        }
        let response = self
            .uid_fetch_all(&ranges, Answer::Lossy, |set| uid_fetch(set, "PREVIEW"))
            .await?;
        let wanted: HashSet<u32> = uids.iter().copied().collect();
        Ok(merge_fetches(response, |uid| wanted.contains(&uid))
            .into_iter()
            .filter_map(|(uid, m)| Some((uid, preview_snippet(&m.preview?))))
            .collect())
    }

    /// Fetches current flags for `uids` (or only those changed since `changed_since` when
    /// `CONDSTORE` is enabled).
    ///
    /// With [`Items::Gmail`], also fetches Gmail labels (a label change alone increments `MODSEQ`).
    pub async fn fetch_flags(
        &mut self,
        uids: &[RangeInclusive<u32>],
        changed_since: Option<u64>,
        items: Items,
    ) -> Result<Vec<FlagState>> {
        let uids = merge_ranges(uids.iter().cloned());
        if uids.is_empty() || self.selected_exists()? == 0 {
            return Ok(Vec::new());
        }
        let modseq = self.modseq_enabled();
        let mut asked = String::from("UID FLAGS");
        if modseq {
            asked.push_str(" MODSEQ");
        }
        if items == Items::Gmail {
            asked.push_str(" X-GM-LABELS");
        }
        let since = changed_since.filter(|&s| modseq && s > 0);
        let command = |set: &str| {
            let command = uid_fetch(set, &asked);
            match since {
                Some(since) => command.raw(&format!("(CHANGEDSINCE {since})")),
                None => command,
            }
        };
        // Strict fetch: a dropped line or omitted message would permanently hide a flag change
        // once the caller saves the new HIGHESTMODSEQ.
        let response = self.uid_fetch_all(&uids, Answer::Whole, command).await?;

        // Some servers clamp a range past the highest UID and return the highest UID, like `n:*`.
        let wanted = |uid| {
            let i = uids.partition_point(|r| *r.end() < uid);
            uids.get(i).is_some_and(|r| r.contains(&uid))
        };
        // Require FLAGS (and labels for Gmail) on every returned message; otherwise a parse
        // failure would silently lose a flag change once the caller saves HIGHESTMODSEQ.
        merge_fetches(response, wanted)
            .into_iter()
            .map(|(uid, m)| m.state(uid, items).ok_or(INCOMPLETE_FETCH))
            .collect()
    }

    /// Fetches `RFC822.SIZE` for `uids` in the selected mailbox, omitting missing UIDs.
    pub async fn fetch_sizes(&mut self, uids: &[u32]) -> Result<HashMap<u32, u32>> {
        let ranges = uid_ranges(uids);
        if ranges.is_empty() {
            return Ok(HashMap::new());
        }
        let response = self
            .uid_fetch_all(&ranges, Answer::Whole, |set| {
                uid_fetch(set, "UID RFC822.SIZE")
            })
            .await?;
        let wanted: HashSet<u32> = uids.iter().copied().collect();
        merge_fetches(response, |uid| wanted.contains(&uid))
            .into_iter()
            .map(|(uid, m)| Ok((uid, m.size.ok_or(INCOMPLETE_FETCH)?)))
            .collect()
    }

    /// Fetches the complete raw message for `uid`, or `None` if the mailbox has no such UID.
    pub async fn fetch_raw(&mut self, uid: u32) -> Result<Option<Vec<u8>>> {
        let whole = Section::default();
        let items = self.fetch_one(uid, &whole.peek()).await?;
        let data = requested(items, |item| match item {
            Item::Body { section, data } if section == whole => Some(data),
            _ => None,
        })?;
        // No second buffer for the message: the response's has no other owner by now, and
        // the vector takes it over.
        Ok(data.flatten().map(Vec::from))
    }

    /// Fetches the MIME structure for `uid`, or `None` if the mailbox has no such UID.
    pub async fn fetch_structure(&mut self, uid: u32) -> Result<Option<MimeNode>> {
        let items = self.fetch_one(uid, "BODYSTRUCTURE").await?;
        requested(items, |item| match item {
            Item::Structure(structure) => Some(*structure),
            _ => None,
        })
    }

    /// Fetches the transfer-encoded parts `sections` (e.g. `1.2`) of `uid`, or `None` if no
    /// such message exists.
    ///
    /// Omits sections that return no data. If `sections` is empty, sends no command and returns
    /// an empty map.
    pub async fn fetch_sections(
        &mut self,
        uid: u32,
        sections: &[PartPath],
    ) -> Result<Option<HashMap<PartPath, Vec<u8>>>> {
        // IMAP FETCH requires a non-empty item list.
        if sections.is_empty() {
            return Ok(Some(HashMap::new()));
        }
        let items = sections
            .iter()
            .map(|part| Section::of(part.clone()).peek())
            .collect::<Vec<_>>()
            .join(" ");
        let Some(fetched) = self.fetch_one(uid, &items).await? else {
            return Ok(None);
        };
        let mut answered = HashMap::new();
        for item in fetched {
            if let Item::Body {
                section: Section { part, kind: None },
                data,
            } = item
            {
                answered.insert(part, data);
            }
        }
        let mut found = HashMap::new();
        for part in sections {
            // Every requested section must appear in the response (even as NIL); otherwise parsing failed.
            let data = answered.get(part).ok_or(INCOMPLETE_FETCH)?;
            if let Some(data) = data {
                // Copied: the parts share the response's buffer, and one of them would take
                // all of it over.
                found.insert(part.clone(), data.to_vec());
            }
        }
        Ok(Some(found))
    }

    /// Runs a `UID FETCH` across `ranges` (normalized by [`merge_ranges`]), building commands
    /// with `command` (see [`execute_below`](Self::execute_below)).
    async fn uid_fetch_all(
        &mut self,
        ranges: &[RangeInclusive<u32>],
        answer: Answer,
        command: impl Fn(&str) -> Command,
    ) -> Result<Response> {
        match sequence_set(ranges) {
            Some(set) => {
                self.execute_below(command(&set), ranges, answer, command)
                    .await
            }
            None => Ok(Response::default()),
        }
    }

    /// Runs `first` across `ranges` and merges all responses.
    ///
    /// Each response is checked against `answer` before it is merged, so that one lost page
    /// can't hide among the others. If a limited server stops partway (RFC 9738), it
    /// processes from the highest UID down and reports where it stopped; `next` builds the
    /// follow-up command for UIDs below that limit until all ranges finish. Fails with [`Error::Truncated`] if the
    /// server omits the stop UID or makes no downward progress.
    async fn execute_below(
        &mut self,
        first: Command,
        ranges: &[RangeInclusive<u32>],
        answer: Answer,
        next: impl Fn(&str) -> Command,
    ) -> Result<Response> {
        let mut command = first;
        let mut ranges = Cow::Borrowed(ranges);
        let mut whole = Response::default();
        loop {
            let name = command.name;
            let response = self.conn.execute_lossy(command).await?;
            if !matches!(answer, Answer::Lossy) && response.skipped > 0 {
                return Err(Error::Incomplete(name));
            }
            if matches!(answer, Answer::Search)
                && !searched(&response)
                && !self.silent_when_none().await?
            {
                return Err(Error::Incomplete(name));
            }
            let limited = response.message_limit();
            whole.merge(response);
            match limited {
                None => return Ok(whole),
                Some(Some(last)) if ranges.last().is_some_and(|r| last <= *r.end()) => {
                    ranges = Cow::Owned(below(&ranges, last));
                }
                Some(_) => return Err(Error::Truncated(name)),
            }
            match sequence_set(&ranges) {
                Some(set) => command = next(&set),
                None => return Ok(whole),
            }
        }
    }

    /// Returns whether the server answers a search that finds nothing with `OK` alone,
    /// without the `SEARCH` response it should send. iCloud's does.
    ///
    /// Asked once a search has come back without one, by searching for a UID no message
    /// has. A `SEARCH` response to that shows the server sends them, so the other answer
    /// was lost; none shows that this is how the server says "nothing". The connection
    /// remembers which. Only whether the response comes counts, not what it names: 163
    /// takes this UID for `*` and names its highest message.
    async fn silent_when_none(&mut self) -> Result<bool> {
        if let Some(silent) = self.silent_when_none {
            return Ok(silent);
        }
        let control = Command::new("UID SEARCH").raw(&format!("UID {}", u32::MAX));
        let silent = !searched(&self.conn.execute(control).await?);
        self.silent_when_none = Some(silent);
        Ok(silent)
    }

    /// Fetches items for one message and merges them across `FETCH` responses.
    ///
    /// Returns `None` if the server sent no data for `uid`. Fails strictly if any body part fails
    /// to parse.
    async fn fetch_one(&mut self, uid: u32, items: &str) -> Result<Option<Vec<Item>>> {
        if uid == 0 {
            return Err(Error::Protocol("UID 0".into()));
        }
        let fetch = uid_fetch(&uid.to_string(), &format!("UID {items}"));
        let response = self.conn.execute(fetch).await?;
        Ok(group_fetches(response, |u| u == uid).remove(&uid))
    }

    /// Creates mailbox `raw_name` (wire format; see [`utf7`]) and subscribes to it for clients
    /// that filter by subscriptions. The server creates any missing parent levels.
    pub async fn create(&mut self, raw_name: &str) -> Result<()> {
        self.conn
            .execute(Command::new("CREATE").astring(raw_name.as_bytes())?)
            .await?;
        self.subscribe(raw_name, true).await
    }

    /// Renames `from` to `to` along with its child mailboxes (RFC 3501 §6.3.5), updating
    /// subscriptions to match.
    pub async fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        self.leave(from).await?;
        let command = Command::new("RENAME")
            .astring(from.as_bytes())?
            .astring(to.as_bytes())?;
        self.conn.execute(command).await?;
        self.subscribe(from, false).await?;
        self.subscribe(to, true).await
    }

    /// Deletes mailbox `raw_name`, its messages, and its subscription.
    ///
    /// If child mailboxes exist, leaves the mailbox as a `\Noselect` container, or fails if it is
    /// already `\Noselect` (RFC 3501 §6.3.4).
    pub async fn delete(&mut self, raw_name: &str) -> Result<()> {
        self.leave(raw_name).await?;
        self.conn
            .execute(Command::new("DELETE").astring(raw_name.as_bytes())?)
            .await?;
        self.subscribe(raw_name, false).await
    }

    /// Sends `SUBSCRIBE` or `UNSUBSCRIBE` as a courtesy to other clients; ignores command errors
    /// if the server refuses.
    async fn subscribe(&mut self, raw_name: &str, on: bool) -> Result<()> {
        let command = if on { "SUBSCRIBE" } else { "UNSUBSCRIBE" };
        match self
            .conn
            .execute(Command::new(command).astring(raw_name.as_bytes())?)
            .await
        {
            Ok(_) => Ok(()),
            Err(Error::Command { text, .. }) => {
                tracing::debug!(%text, "{command} refused");
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    /// Switches away from the selected mailbox to `INBOX` if it matches or lies under
    /// `raw_name` before renaming or deleting it.
    ///
    /// Not all servers allow renaming or deleting the currently open mailbox, or report what
    /// happened to it afterward. Uses `EXAMINE`, because `CLOSE` would expunge `\Deleted` mail.
    async fn leave(&mut self, raw_name: &str) -> Result<()> {
        if self
            .selected
            .as_ref()
            .is_some_and(|o| o.name.starts_with(raw_name))
        {
            self.has_inbox().await?;
        }
        Ok(())
    }

    /// Sends `LOGOUT` to close the session cleanly, ignoring errors.
    pub async fn logout(mut self) {
        match self.conn.execute(Command::new("LOGOUT")).await {
            // Server sends BYE in response to LOGOUT.
            Ok(_) | Err(Error::Bye(_)) => {}
            Err(e) => tracing::debug!(error = %e, "LOGOUT failed"),
        }
    }

    /// Clears the tracked selected mailbox before opening another; if opening fails, the server
    /// leaves no mailbox selected either.
    fn deselect(&mut self) {
        self.selected = None;
    }

    fn condstore(&self) -> bool {
        self.caps.has("CONDSTORE") || self.caps.has("QRESYNC")
    }

    fn modseq_enabled(&self) -> bool {
        self.selected
            .as_ref()
            .is_some_and(|o| o.status.highest_modseq.is_some())
    }

    fn selected_status(&self) -> Result<MailboxStatus> {
        self.selected
            .as_ref()
            .map(|o| o.status)
            .ok_or_else(|| Error::Protocol("no mailbox selected".into()))
    }

    /// Returns the server's last reported `EXISTS` count for the selected mailbox: searches
    /// skip empty mailboxes, and hold their answers against it.
    fn selected_exists(&self) -> Result<u32> {
        self.selected_status()?;
        Ok(self.conn.exists())
    }
}

/// What one response of a command run by [`Session::execute_below`] must be to count.
#[derive(Clone, Copy)]
enum Answer {
    /// Whatever could be read of it.
    Lossy,
    /// Every line of it read.
    Whole,
    /// Every line of it read, a `SEARCH` response among them.
    Search,
}

fn below(ranges: &[RangeInclusive<u32>], uid: u32) -> Vec<RangeInclusive<u32>> {
    ranges
        .iter()
        .filter(|r| *r.start() < uid)
        .map(|r| *r.start()..=(*r.end()).min(uid - 1))
        .collect()
}

/// Formats `flags` as a space-separated list such as `\Seen \Flagged`.
fn system_flags(flags: Flags) -> String {
    SYSTEM_FLAGS
        .into_iter()
        .filter(|(bit, _)| flags.contains(*bit))
        .map(|(_, flag)| flag)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Expands a server UID set into individual UIDs in server order.
///
/// Ranges iterate upwards, whichever end the server wrote first.
fn expand(set: &[RangeInclusive<u32>]) -> impl Iterator<Item = u32> + '_ {
    set.iter().cloned().flatten()
}

/// Merges `COPYUID` responses across batches of one `COPY` or `MOVE` (see
/// [`Session::change_uids`]).
///
/// Returns `None` if any batch lacked `COPYUID`, target `UIDVALIDITY` values differ, or the
/// total mapped UIDs exceed `requested`.
fn copy_uids(answers: &[Response], requested: usize) -> Option<CopyUid> {
    let mut parts = answers.iter().map(|a| copy_uid(a, requested));
    let mut whole = parts.next()??;
    for part in parts {
        let part = part?;
        if part.uidvalidity != whole.uidvalidity {
            return None;
        }
        whole.uids.extend(part.uids);
    }
    (whole.uids.len() <= requested).then_some(whole)
}

/// Extracts `COPYUID` from a `COPY` or `MOVE` response (`MOVE` sends it untagged).
///
/// Returns `None` if absent, if source and destination set counts differ, or if mapped UIDs
/// exceed `requested`.
fn copy_uid(response: &Response, requested: usize) -> Option<CopyUid> {
    response.codes.iter().find_map(|code| {
        let Code::CopyUid {
            uidvalidity,
            source,
            destination,
        } = code
        else {
            return None;
        };
        // Endpoints come from the server: count without expanding so `1:4294967295` does not
        // allocate gigabytes. Copied UIDs cannot exceed `requested`.
        let count = |set: &[RangeInclusive<u32>]| {
            set.iter()
                .map(|r| u64::from(r.end() - r.start()) + 1)
                .sum::<u64>()
        };
        let n = count(source);
        // RFC 4315: source and destination UID sets list UIDs in matching order.
        (n == count(destination) && n <= requested as u64).then(|| CopyUid {
            uidvalidity: *uidvalidity,
            uids: expand(source).zip(expand(destination)).collect(),
        })
    })
}

/// Sentinel error used when a search's answer doesn't hold up against what is known of the
/// mailbox.
const INCOMPLETE_SEARCH: Error = Error::Incomplete("UID SEARCH");

/// Returns whether `response` has a `SEARCH` response in it, whatever it names.
fn searched(response: &Response) -> bool {
    let search = |line: &Line| matches!(line, Line::Search(_));
    response.data.iter().any(search)
}

/// Sentinel error used when an `OK` `FETCH` response omits a requested item.
///
/// The parser leaves out an item it can't read, so a missing item signals a parse failure.
const INCOMPLETE_FETCH: Error = Error::Incomplete("UID FETCH");

/// Extracts the requested item `pick` from a single-message fetch (see [`Session::fetch_one`]).
///
/// Returns `Ok(None)` if no response arrived for the message, or `Err(INCOMPLETE_FETCH)` if the
/// expected item is missing.
fn requested<T>(
    items: Option<Vec<Item>>,
    pick: impl FnMut(Item) -> Option<T>,
) -> Result<Option<T>> {
    match items {
        None => Ok(None),
        Some(items) => items
            .into_iter()
            .find_map(pick)
            .map(Some)
            .ok_or(INCOMPLETE_FETCH),
    }
}

/// Builds a `UID FETCH <set> (<items>)` command.
fn uid_fetch(set: &str, items: &str) -> Command {
    Command::new("UID FETCH")
        .raw(set)
        .raw(&format!("({items})"))
}

async fn request_capabilities(conn: &mut Connection) -> Result<Capabilities> {
    let response = conn.execute(Command::new("CAPABILITY")).await?;
    capabilities_in(&response).ok_or_else(|| Error::Protocol("no CAPABILITY response".into()))
}

fn capabilities_in(response: &Response) -> Option<Capabilities> {
    let from_data = response.data.iter().find_map(|d| match d {
        Line::Capability(caps) => Some(caps),
        _ => None,
    });
    let from_code = || {
        response.codes.iter().find_map(|c| match c {
            Code::Capability(caps) => Some(caps),
            _ => None,
        })
    };
    from_data
        .or_else(from_code)
        .map(|caps| caps.iter().collect())
}

/// Combined `FETCH` attributes for one UID.
///
/// A server may split a message's attributes across multiple responses (RFC 9051 §7.5.2) or
/// repeat them; later values overwrite earlier ones.
#[derive(Default)]
struct MergedFetch {
    flags: Option<(Flags, Vec<String>)>,
    modseq: Option<u64>,
    internal_date: Option<i64>,
    size: Option<u32>,
    /// Boxed because flag-only fetches cover the whole mailbox and leave this `None`.
    headers: Option<Box<Headers>>,
    /// Derived from `BODYSTRUCTURE`, if returned.
    has_attachments: Option<bool>,
    gm_msgid: Option<u64>,
    gm_thrid: Option<u64>,
    labels: Option<Vec<GmailLabel>>,
    /// Also `None` when the server returns `PREVIEW NIL` (no cached preview yet).
    preview: Option<String>,
}

impl MergedFetch {
    /// Returns `None` if the server omitted `FLAGS`, or omitted `X-GM-LABELS` for [`Items::Gmail`].
    fn state(&self, uid: u32, items: Items) -> Option<FlagState> {
        let (flags, keywords) = self.flags.clone()?;
        let labels = match items {
            Items::Standard => None,
            Items::Gmail => Some(self.labels.clone()?),
        };
        Some(FlagState {
            uid,
            flags,
            keywords,
            modseq: self.modseq,
            labels,
        })
    }
}

/// Merges `FETCH` responses by UID for UIDs matched by `wanted`.
///
/// Responses without a UID are unsolicited updates for other messages and are ignored.
fn merge_fetches(response: Response, wanted: impl Fn(u32) -> bool) -> BTreeMap<u32, MergedFetch> {
    group_fetches(response, wanted)
        .into_iter()
        .map(|(uid, items)| {
            let mut m = MergedFetch::default();
            // Parse headers after BODYSTRUCTURE so text charsets are available as hints.
            let mut headers = None;
            let mut structure = None;
            let header = Section::header();
            for item in items {
                match item {
                    Item::Flags(flags) => m.flags = Some(convert_flags(&flags)),
                    Item::ModSeq(v) => m.modseq = Some(v),
                    Item::InternalDate(d) => m.internal_date = internal_date(&d),
                    Item::Size(n) => m.size = Some(n),
                    Item::Structure(node) => structure = Some(*node),
                    Item::Body { section, data } if section == header => headers = Some(data),
                    // Not asked for.
                    Item::Body { .. } => {}
                    Item::GmailMsgId(id) => m.gm_msgid = Some(id),
                    Item::GmailThrId(id) => m.gm_thrid = Some(id),
                    Item::GmailLabels(labels) => {
                        m.labels = Some(labels.iter().filter_map(|l| gmail_label(l)).collect());
                    }
                    Item::Preview(preview) => m.preview = preview,
                    Item::Uid(_) => {}
                }
            }
            m.has_attachments = structure.as_ref().map(MimeNode::has_attachments);
            if let Some(data) = headers {
                let raw = data.as_deref().unwrap_or_default();
                // Only non-UTF-8 headers need charset hints.
                let hints = match &structure {
                    Some(structure) if std::str::from_utf8(raw).is_err() => {
                        structure.text_charsets()
                    }
                    _ => Vec::new(),
                };
                m.headers = Some(Box::new(parse_headers(raw, &hints)));
            }
            (uid, m)
        })
        .collect()
}

/// Groups `FETCH` attributes by UID for UIDs matched by `wanted`, preserving response order.
///
/// A server may split a message's attributes across multiple responses (RFC 9051 §7.5.2) or
/// repeat them, so later values follow earlier ones. Responses without a UID are unsolicited
/// updates for other messages and are ignored.
fn group_fetches(response: Response, wanted: impl Fn(u32) -> bool) -> BTreeMap<u32, Vec<Item>> {
    let mut grouped: BTreeMap<u32, Vec<Item>> = BTreeMap::new();
    for data in response.data {
        let Line::Fetch { items, .. } = data else {
            continue;
        };
        let Some(uid) = items.iter().find_map(|item| match item {
            Item::Uid(uid) => Some(*uid),
            _ => None,
        }) else {
            continue;
        };
        if wanted(uid) {
            grouped.entry(uid).or_default().extend(items);
        }
    }
    grouped
}

/// Returns `false` for `\Noselect` or `\NonExistent` hierarchy nodes.
fn selectable(list: &Listed) -> bool {
    !list.has("\\Noselect") && !list.has("\\NonExistent")
}

/// The `SPECIAL-USE` attributes (RFC 6154, plus `\Important` from RFC 8457) and their roles.
const SPECIAL_USE: [(&str, FolderRole); 8] = [
    ("\\All", FolderRole::All),
    ("\\Archive", FolderRole::Archive),
    ("\\Drafts", FolderRole::Drafts),
    ("\\Flagged", FolderRole::Flagged),
    ("\\Junk", FolderRole::Junk),
    ("\\Sent", FolderRole::Sent),
    ("\\Trash", FolderRole::Trash),
    ("\\Important", FolderRole::Important),
];

/// Maps a `SPECIAL-USE` attribute to a [`FolderRole`].
fn special_use(attribute: &str) -> Option<FolderRole> {
    SPECIAL_USE
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(attribute))
        .map(|(_, role)| *role)
}

/// Maps mailbox roles to Gmail system label names in `X-GM-LABELS`.
const SYSTEM_LABELS: [(FolderRole, &str); 4] = [
    (FolderRole::Inbox, "\\Inbox"),
    (FolderRole::Sent, "\\Sent"),
    (FolderRole::Drafts, "\\Draft"),
    (FolderRole::Important, "\\Important"),
];

fn system_label(role: FolderRole) -> Option<&'static str> {
    SYSTEM_LABELS
        .iter()
        .find(|(r, _)| *r == role)
        .map(|(_, name)| *name)
}

/// Converts a Gmail `X-GM-LABELS` entry to a [`GmailLabel`].
///
/// System labels start with a backslash (sent as quoted strings such as `"\\Inbox"`), while
/// user labels use the mailbox name. Ignores `\Starred` (represented by `\Flagged`) and
/// system labels without a mailbox role.
fn gmail_label(label: &str) -> Option<GmailLabel> {
    if !label.starts_with('\\') {
        let name = utf7::decode(label).unwrap_or_else(|| label.to_owned());
        return Some(GmailLabel::user(label, name));
    }
    let found = SYSTEM_LABELS
        .iter()
        .find(|(_, name)| name.eq_ignore_ascii_case(label))
        .map(|(role, _)| GmailLabel::System(*role));
    if found.is_none() && !label.eq_ignore_ascii_case("\\Starred") {
        tracing::debug!(label, "unknown Gmail system label");
    }
    found
}

const SYSTEM_FLAGS: [(Flags, &str); 5] = [
    (Flags::SEEN, "\\Seen"),
    (Flags::FLAGGED, "\\Flagged"),
    (Flags::ANSWERED, "\\Answered"),
    (Flags::DRAFT, "\\Draft"),
    (Flags::DELETED, "\\Deleted"),
];

fn convert_flags<S: AsRef<str>>(flags: &[S]) -> (Flags, Vec<String>) {
    let mut out = Flags::empty();
    let mut keywords = Vec::new();
    for flag in flags {
        let flag = flag.as_ref();
        // \Recent is per-session and meaningless to persist.
        if flag.eq_ignore_ascii_case("\\Recent") {
            continue;
        }
        match SYSTEM_FLAGS
            .iter()
            .find(|(_, f)| f.eq_ignore_ascii_case(flag))
        {
            Some((bit, _)) => out.insert(*bit),
            None => keywords.push(flag.to_owned()),
        }
    }
    keywords.sort();
    keywords.dedup();
    (out, keywords)
}

/// Parses `INTERNALDATE` (`17-Jul-1996 02:44:25 -0700`) into Unix seconds.
///
/// Accepts space-padded (` 2-Jul`), zero-padded (`02-Jul`), and bare (`2-Jul`, sent by QQ
/// Mail in violation of RFC 3501) day numbers.
fn internal_date(value: &str) -> Option<i64> {
    let time = jiff::fmt::strtime::parse("%d-%b-%Y %H:%M:%S %z", value).ok()?;
    Some(time.to_timestamp().ok()?.as_second())
}

/// Formats UIDs as a compact IMAP sequence set, such as `[1, 2, 3, 7]` -> `1:3,7`.
fn uid_set(uids: &[u32]) -> Option<String> {
    sequence_set(&uid_ranges(uids))
}

/// Normalizes UIDs into sorted, merged ranges, such as `[1, 2, 3, 7]` -> `1..=3, 7..=7`.
fn uid_ranges(uids: &[u32]) -> Vec<RangeInclusive<u32>> {
    merge_ranges(uids.iter().map(|&uid| uid..=uid))
}

/// Sorts `ranges`, merges overlapping or adjacent ranges, and drops `0` (invalid for UIDs and
/// sequence numbers).
fn merge_ranges(ranges: impl IntoIterator<Item = RangeInclusive<u32>>) -> Vec<RangeInclusive<u32>> {
    let mut ranges: Vec<_> = ranges
        .into_iter()
        .map(|r| (*r.start()).max(1)..=*r.end())
        .filter(|r| !r.is_empty())
        .collect();
    ranges.sort_unstable_by_key(|r| *r.start());
    let mut merged: Vec<RangeInclusive<u32>> = Vec::with_capacity(ranges.len());
    for r in ranges {
        match merged.last_mut() {
            Some(last) if *r.start() <= last.end().saturating_add(1) => {
                *last = *last.start()..=*last.end().max(r.end());
            }
            _ => merged.push(r),
        }
    }
    merged
}

/// Formats normalized ranges (from [`merge_ranges`]) as an IMAP sequence set, or `None` if empty.
fn sequence_set(ranges: &[RangeInclusive<u32>]) -> Option<String> {
    let set: Vec<String> = ranges
        .iter()
        .map(|r| {
            if r.start() == r.end() {
                r.start().to_string()
            } else {
                format!("{}:{}", r.start(), r.end())
            }
        })
        .collect();
    (!set.is_empty()).then(|| set.join(","))
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;

    use super::*;

    #[test]
    fn compresses_uid_sets() {
        assert_eq!(uid_set(&[]), None);
        assert_eq!(uid_set(&[0]), None);
        assert_eq!(uid_set(&[7, 1, 2, 3, 3]).as_deref(), Some("1:3,7"));
        assert_eq!(uid_set(&[1, 3, 5]).as_deref(), Some("1,3,5"));
    }

    #[test]
    fn merges_ranges() {
        let empty = RangeInclusive::new(6, 5);
        assert_eq!(
            merge_ranges([7..=9, 1..=1, 0..=0, 2..=3, 3..=4, empty, 11..=11]),
            [1..=4, 7..=9, 11..=11]
        );
        assert_eq!(merge_ranges([0..=2, 3..=3]), [RangeInclusive::new(1, 3)]);
    }

    #[test]
    fn reads_internaldate() {
        // 1996-07-17 09:44:25 UTC.
        assert_eq!(
            internal_date("17-Jul-1996 02:44:25 -0700"),
            Some(837_596_665)
        );
        let utc = internal_date("02-Oct-2026 00:13:27 +0000");
        assert_eq!(internal_date(" 2-Oct-2026 08:13:27 +0800"), utc);
        assert_eq!(internal_date("2-Oct-2026 08:13:27 +0800"), utc, "QQ Mail");
        assert_eq!(internal_date("02-oct-2026 08:13:27 +0800"), utc);
        assert_eq!(
            internal_date("29-Feb-2024 00:00:00 +0000"),
            Some(1_709_164_800)
        );
        for bad in [
            "",
            "2-Oct-2026",
            "32-Oct-2026 08:13:27 +0800",
            "30-Feb-2026 08:13:27 +0800",
            "2-Foo-2026 08:13:27 +0800",
            "2-Oct-2026 08:13:27 0800",
            "2-Oct-2026 08:13:27 +08",
            "2-Oct-2026 08:13:27 +0800 x",
        ] {
            assert_eq!(internal_date(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn flags_by_name_whatever_their_case() {
        let (flags, keywords) =
            convert_flags(&["\\SEEN", "\\flagged", "\\Recent", "$Junk", "$Junk"]);
        assert_eq!(flags, Flags::SEEN | Flags::FLAGGED);
        assert_eq!(keywords, ["$Junk"]);
    }

    #[test]
    fn list_attributes() {
        let attributes = |line: &[u8]| {
            let Some(Line::List(list)) = crate::imap::parse::parse(&Bytes::copy_from_slice(line))
            else {
                panic!("not a LIST");
            };
            let roles: Vec<_> = list
                .attributes
                .iter()
                .filter_map(|a| special_use(a))
                .collect();
            (selectable(&list), roles)
        };
        assert_eq!(
            attributes(b"* LIST (\\HasNoChildren \\All) \"/\" a\r\n"),
            (true, vec![FolderRole::All])
        );
        assert_eq!(
            attributes(b"* LIST (\\HasNoChildren \\important) \"/\" i\r\n"),
            (true, vec![FolderRole::Important])
        );
        assert_eq!(
            attributes(b"* LIST (\\Noselect) \"/\" b\r\n"),
            (false, vec![])
        );
        assert_eq!(
            attributes(b"* LIST (\\NonExistent \\Trash) \"/\" c\r\n"),
            (false, vec![FolderRole::Trash])
        );
    }

    #[test]
    fn a_summary_takes_its_header_from_the_header_section_only() {
        let subject = |line: &[u8]| {
            let line = crate::imap::parse::parse(&Bytes::copy_from_slice(line)).unwrap();
            let response = Response {
                data: vec![line],
                ..Response::default()
            };
            let merged = merge_fetches(response, |_| true).remove(&4).unwrap();
            merged.headers.map(|headers| headers.subject)
        };
        assert_eq!(
            subject(
                b"* 1 FETCH (UID 4 BODY[HEADER.FIELDS (SUBJECT)] {15}\r\nSubject: Hi\r\n\r\n \
                  BODY[1] {15}\r\nSubject: No\r\n\r\n)\r\n"
            ),
            Some(Some("Hi".into()))
        );
        assert_eq!(
            subject(b"* 1 FETCH (UID 4 BODY[] {15}\r\nSubject: No\r\n\r\n)\r\n"),
            None
        );
    }

    #[test]
    fn system_labels_are_those_of_the_shared_roles() {
        let roles = SYSTEM_LABELS.map(|(role, _)| role);
        assert_eq!(roles, GmailLabel::SYSTEM_ROLES);
    }

    #[test]
    fn gmail_labels_by_role_or_name() {
        let labels = |line: &[u8]| {
            let Some(Line::Fetch { items, .. }) =
                crate::imap::parse::parse(&Bytes::copy_from_slice(line))
            else {
                panic!("not a FETCH");
            };
            items
                .iter()
                .find_map(|i| match i {
                    Item::GmailLabels(labels) => Some(
                        labels
                            .iter()
                            .filter_map(|l| gmail_label(l))
                            .collect::<Vec<_>>(),
                    ),
                    _ => None,
                })
                .unwrap()
        };
        let user = GmailLabel::user;
        assert_eq!(
            labels(
                b"* 1 FETCH (UID 4 X-GM-LABELS (\"\\\\Inbox\" \"\\\\Important\" \"\\\\Starred\" \
                  \"\\\\Draft\" \"\\\\Muted\" Work &ZeVnLIqe- \"Two words\"))\r\n"
            ),
            [
                GmailLabel::System(FolderRole::Inbox),
                GmailLabel::System(FolderRole::Important),
                GmailLabel::System(FolderRole::Drafts),
                user("Work", "Work"),
                user("&ZeVnLIqe-", "日本語"),
                user("Two words", "Two words"),
            ]
        );
        assert_eq!(labels(b"* 1 FETCH (UID 4 X-GM-LABELS ())\r\n"), []);
    }
}
