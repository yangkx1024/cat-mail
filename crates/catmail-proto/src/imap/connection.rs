//! Low-level IMAP connection driver: writes commands, frames complete server responses, and
//! parses them with `imap-proto`.

use std::future::Future;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use imap_proto::{Capability, MailboxDatum, Outcome, ResponseCode, Status};
use secrecy::zeroize::Zeroizing;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::command::{Command, Literals};
use super::framing::{Framer, MAX_RESPONSE};
use super::{Error, Result};
use crate::credentials::Sasl;

pub(crate) use crate::Stream;
use crate::net::with_timeout;

/// Non-status untagged server response (`EXISTS`, `FETCH`, `LIST`, etc.).
pub(crate) type Data = imap_proto::Response<'static>;

/// Maximum total bytes the server may send in response to one command, counting [`RESPONSE_COST`]
/// per response. Individual responses are bounded by [`MAX_RESPONSE`], and a command buffers its
/// entire reply until completion. Because our largest request is a single message, only a broken
/// or hostile server approaches this limit.
const MAX_ANSWER: usize = 256 * 1024 * 1024;

/// Per-response memory overhead added to [`MAX_ANSWER`] accounting: a parsed `Data` occupies 112
/// bytes even for a 12-byte `* 1 EXISTS`, so counting wire bytes alone would allow a flood of
/// tiny responses to exceed [`MAX_ANSWER`] several times over.
const RESPONSE_COST: usize = 128;

/// Chunk size written under a single I/O timeout, matching SMTP `DATA`.
const WRITE_PIECE: usize = 64 * 1024;

/// Maximum number of flag-changed sequence numbers tracked during `IDLE` or `NOOP`; beyond this,
/// the connection only remembers that flags changed.
const MAX_CHANGED_FLAGS: usize = 1000;

/// Parsed response code (`[UIDVALIDITY 7]`), or an upper-cased code name unknown to `imap-proto`
/// (`[NOMODSEQ]`).
#[derive(Debug)]
pub(crate) enum Code {
    Known(ResponseCode<'static>),
    Other(String),
}

impl Code {
    fn of(outcome: Outcome<'static>) -> Option<Self> {
        if let Some(code) = outcome.code {
            return Some(Self::Known(code));
        }
        // `imap-proto` leaves unrecognized `[CODE]` tokens inside the human-readable text.
        let code = outcome
            .information?
            .strip_prefix('[')?
            .split(']')
            .next()?
            .to_owned();
        let (name, args) = code.split_once(' ').unwrap_or((&code, ""));
        if name.eq_ignore_ascii_case("CAPABILITY") {
            return Some(Self::Known(ResponseCode::Capabilities(capabilities(args))));
        }
        (!name.is_empty()).then(|| Self::Other(name.to_ascii_uppercase()))
    }
}

/// Collected server responses for a command up to its tagged completion.
#[derive(Debug, Default)]
pub(crate) struct Response {
    pub data: Vec<Data>,
    /// Response codes from untagged status lines (`* OK [UIDVALIDITY 7]`) and the tagged `OK`.
    pub codes: Vec<Code>,
    /// Number of unparseable responses dropped; nonzero means `data` may be incomplete (returned
    /// only by [`Connection::execute_lossy`]).
    pub skipped: usize,
}

impl Response {
    /// Merges another paginated response for the same command into `self`, moving `other` directly
    /// when `self` is empty.
    pub fn merge(&mut self, other: Self) {
        if self.data.is_empty() && self.codes.is_empty() {
            *self = Self {
                skipped: self.skipped + other.skipped,
                ..other
            };
            return;
        }
        self.data.extend(other.data);
        self.codes.extend(other.codes);
        self.skipped += other.skipped;
    }

    /// Returns whether the server stopped at a per-command message limit (`[MESSAGELIMIT <limit>
    /// <LastUID>]`, RFC 9738, in the tagged `OK` or an untagged `NO`).
    ///
    /// Returns `Some(Some(last_uid))` when reported, or `Some(None)` if `last_uid` was omitted or
    /// `imap-proto` could not parse the code (e.g., `[MESSAGELIMIT 0 0]`, whose zero values violate
    /// the spec).
    pub fn message_limit(&self) -> Option<Option<u32>> {
        let mut limited = None;
        for code in &self.codes {
            match code {
                Code::Known(ResponseCode::MessageLimit {
                    last_uid: Some(last),
                    ..
                }) => return Some(Some(*last)),
                Code::Known(ResponseCode::MessageLimit { last_uid: None, .. }) => {
                    limited = Some(None);
                }
                Code::Other(name) if name == "MESSAGELIMIT" => limited = Some(None),
                _ => {}
            }
        }
        limited
    }
}

/// Disposition of a single parsed server response while executing a command.
enum Step {
    /// Server requested the next command continuation (`+`).
    Continue,
    /// Tagged completion line for the active command.
    Done(Status, Outcome<'static>),
    Other,
}

/// Controls how [`Connection::step`] processes untagged responses.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Standard command: buffers data in `Response::data`, assuming `FETCH` lines answer our own
    /// command.
    Command,
    /// `NOOP` poll: discards data and treats any `FETCH` or unparseable line as a mailbox change.
    Noop,
    /// `IDLE`: like `Noop`, using untimed reads between `+` and `DONE`.
    Idle,
}

impl Mode {
    fn watches(self) -> bool {
        matches!(self, Self::Noop | Self::Idle)
    }
}

pub(crate) struct Greeting {
    pub status: Status,
    pub code: Option<Code>,
    pub text: String,
}

pub(crate) struct Connection {
    stream: Box<dyn Stream>,
    framer: Framer,
    literals: Literals,
    last_tag: u32,
    buf: Box<[u8]>,
    timeout: Duration,
    /// Accounting bytes read for the active command against `max_answer` ([`MAX_ANSWER`] in
    /// production, overridden in tests).
    received: usize,
    max_answer: usize,
    /// Set when a command is sent and cleared when its tagged completion arrives. Remains set if a
    /// command aborts mid-flight (on read error, timeout, or dropped `select!` future) so stale
    /// responses cannot be mistaken for a later command's reply.
    out_of_step: bool,
    /// Unsolicited mailbox state observed since the mailbox opened: latest `EXISTS` adjusted for
    /// `EXPUNGE`, plus whether any change occurred (`EXISTS` change, `EXPUNGE`, `VANISHED`, or an
    /// unsolicited `FETCH` during `IDLE`/`NOOP`).
    exists: u32,
    changed: bool,
    /// Ascending sequence numbers from unsolicited `FETCH` responses, adjusted across `EXPUNGE`s;
    /// `None` if overflowed, invalidated by `VANISHED`, or obscured by an unparseable line.
    changed_flags: Option<Vec<u32>>,
}

impl Connection {
    pub fn new(stream: Box<dyn Stream>, timeout: Duration) -> Self {
        Self {
            stream,
            framer: Framer::default(),
            literals: Literals::default(),
            last_tag: 0,
            buf: vec![0; 64 * 1024].into_boxed_slice(),
            timeout,
            received: 0,
            max_answer: MAX_ANSWER,
            out_of_step: false,
            exists: 0,
            changed: false,
            changed_flags: Some(Vec::new()),
        }
    }

    /// Unwraps the underlying stream (for example, to upgrade to TLS). Drops the framer buffer so
    /// unconsumed plaintext bytes cannot leak into the TLS session.
    pub fn into_stream(self) -> Box<dyn Stream> {
        self.stream
    }

    pub fn set_literals(&mut self, literals: Literals) {
        self.literals = literals;
    }

    pub async fn greeting(&mut self) -> Result<Greeting> {
        let raw = self.next_response(false).await?;
        match parse(&raw) {
            Some(Data::Data { status, outcome }) => Ok(Greeting {
                status,
                text: text(&outcome),
                code: Code::of(outcome),
            }),
            _ => Err(Error::Protocol("unexpected greeting".into())),
        }
    }

    /// Sends `command` and collects its full response up to the tagged completion.
    ///
    /// Converts `NO` and `BAD` to [`Error::Command`]. Fails with [`Error::Incomplete`] if any
    /// response line fails to parse (since missing lines in `LIST`, `SEARCH`, `EXAMINE`, or flag
    /// fetches would look like deleted data), and fails with [`Error::Truncated`] if the server
    /// hits a message limit (see [`Response::message_limit`]). Commands that paginate use
    /// [`execute_lossy`](Self::execute_lossy) instead.
    pub async fn execute(&mut self, command: Command) -> Result<Response> {
        let name = command.name;
        let response = self.execute_lossy(command).await?;
        if response.skipped > 0 {
            return Err(Error::Incomplete(name));
        }
        if response.message_limit().is_some() {
            return Err(Error::Truncated(name));
        }
        Ok(response)
    }

    /// Sends `command` like [`execute`](Self::execute), but keeps partial results when individual
    /// lines fail to parse, recording the drop count in [`Response::skipped`].
    pub async fn execute_lossy(&mut self, command: Command) -> Result<Response> {
        self.run(command, Mode::Command).await
    }

    /// Sends `NOOP` and returns whether the server reported any mailbox change since opening.
    ///
    /// Because `NOOP` never sends `FETCH` commands, any `FETCH` or unparseable line in the reply
    /// counts as a change.
    pub async fn noop(&mut self) -> Result<bool> {
        self.run(Command::new("NOOP"), Mode::Noop).await?;
        Ok(self.changed)
    }

    async fn run(&mut self, command: Command, mode: Mode) -> Result<Response> {
        let tag = self.next_tag()?;
        let mut segments = command.encode(&tag, self.literals).into_iter();
        self.write(&segments.next().expect("a command has a first line"))
            .await?;
        let mut response = Response::default();
        loop {
            let raw = self.next_response(true).await?;
            match self.step(&raw, &tag, command.name, &mut response, mode)? {
                Step::Continue => match segments.next() {
                    Some(segment) => self.write(&segment).await?,
                    None => tracing::debug!(
                        command = command.name,
                        "ignoring unexpected continuation request"
                    ),
                },
                Step::Done(Status::Ok, outcome) => {
                    response.codes.extend(Code::of(outcome));
                    return Ok(response);
                }
                // Too many messages for the server: nothing was modified (RFC 9738 §3.1).
                Step::Done(
                    _,
                    Outcome {
                        code: Some(ResponseCode::MessageLimit { limit, .. }),
                        ..
                    },
                ) => {
                    return Err(Error::MessageLimit {
                        command: command.name,
                        limit,
                    });
                }
                Step::Done(
                    _,
                    outcome @ Outcome {
                        code: Some(ResponseCode::BadCharset(_)),
                        ..
                    },
                ) => {
                    return Err(Error::BadCharset {
                        command: command.name,
                        text: text(&outcome),
                    });
                }
                // Includes early rejections before all command segments are sent (e.g., APPEND
                // rejected before its literal); remaining segments are simply skipped.
                Step::Done(_, outcome) => {
                    return Err(Error::Command {
                        command: command.name,
                        text: text(&outcome),
                    });
                }
                Step::Other => {}
            }
        }
    }

    /// Runs `IDLE` (RFC 2177) until the server reports a change, `stop` resolves, or `max` elapses,
    /// then terminates with `DONE` and returns whether a change was reported.
    ///
    /// Reads during `IDLE` use only `max` rather than the command I/O timeout so quiet connections
    /// stay open.
    pub async fn idle(&mut self, stop: impl Future<Output = ()>, max: Duration) -> Result<bool> {
        let tag = self.next_tag()?;
        self.write(&[format!("{tag} IDLE\r\n")]).await?;
        // Use `sleep` rather than `Instant + max` to avoid overflow for large `max`.
        let mut timer = std::pin::pin!(tokio::time::sleep(max));
        let mut stop = std::pin::pin!(stop);
        // True between the server's `+` continuation and our `DONE`.
        let mut idling = false;
        // Never re-enter idling after sending `DONE`, because `stop` may already have completed and
        // must not be polled again.
        let mut done = false;
        // Discard IDLE responses after tracking mailbox changes.
        let mut ignored = Response::default();
        loop {
            let raw = if !idling {
                Some(self.next_response(false).await?)
            } else if self.changed {
                None
            } else {
                // `next_response_untimed` is cancel-safe, so buffered bytes are preserved if `stop` wins.
                tokio::select! {
                    raw = self.next_response_untimed() => Some(raw?),
                    () = &mut stop => None,
                    () = &mut timer => None,
                }
            };
            let Some(raw) = raw else {
                self.write(&[b"DONE\r\n"]).await?;
                idling = false;
                done = true;
                continue;
            };
            match self.step(&raw, &tag, "IDLE", &mut ignored, Mode::Idle)? {
                Step::Continue => idling = !done,
                // Handle servers that end IDLE early with a tagged OK before we send DONE.
                Step::Done(Status::Ok, _) => return Ok(self.changed),
                Step::Done(_, outcome) => {
                    return Err(Error::Command {
                        command: "IDLE",
                        text: text(&outcome),
                    });
                }
                Step::Other => {}
            }
        }
    }

    /// Runs `AUTHENTICATE` with `sasl`, sending `sasl.initial` to the first challenge and
    /// [`Sasl::after_refusal`] to any follow-up challenge. Rejections map to [`Error::AuthFailed`].
    pub async fn authenticate(&mut self, sasl: Sasl) -> Result<Response> {
        let tag = self.next_tag()?;
        self.write(&[format!("{tag} AUTHENTICATE {}\r\n", sasl.mechanism)])
            .await?;
        let mut initial = Some(&sasl.initial);
        // Unparseable untagged lines during AUTHENTICATE do not affect success.
        let mut response = Response::default();
        loop {
            let raw = self.next_response(true).await?;
            match self.step(&raw, &tag, "AUTHENTICATE", &mut response, Mode::Command)? {
                Step::Continue => {
                    // A second challenge means authentication failed; abort cleanly so the server
                    // sends the tagged NO.
                    let answer = match initial.take() {
                        Some(data) => Zeroizing::new(STANDARD.encode(&**data).into_bytes()),
                        None => Zeroizing::new(sasl.after_refusal().as_bytes().to_vec()),
                    };
                    self.write(&[&answer[..], &b"\r\n"[..]]).await?;
                }
                Step::Done(Status::Ok, outcome) => {
                    response.codes.extend(Code::of(outcome));
                    return Ok(response);
                }
                Step::Done(_, outcome) => return Err(Error::AuthFailed(text(&outcome))),
                Step::Other => {}
            }
        }
    }

    /// Dispatches one raw server response for `tag`, recording untagged data and status codes,
    /// counting skipped lines, and failing on `BYE`.
    fn step(
        &mut self,
        raw: &[u8],
        tag: &str,
        command: &'static str,
        response: &mut Response,
        mode: Mode,
    ) -> Result<Step> {
        let Some(data) = parse(raw) else {
            // Skip a single malformed response (such as a broken BODYSTRUCTURE) instead of killing
            // the session; mark the mailbox changed when watching so callers re-sync flags.
            tracing::warn!(
                command,
                bytes = raw.len(),
                "skipping malformed server response"
            );
            response.skipped += 1;
            if mode.watches() {
                self.changed = true;
                self.changed_flags = None;
            }
            return Ok(Step::Other);
        };
        match data {
            Data::Continue(_) => return Ok(Step::Continue),
            Data::Done {
                tag: done,
                status,
                outcome,
            } if done.0 == tag => {
                self.out_of_step = false;
                return Ok(Step::Done(status, outcome));
            }
            Data::Done { tag, .. } => {
                tracing::warn!(tag = %tag.0, "ignoring status for an unknown tag");
            }
            Data::Data { status, outcome } => {
                match status {
                    Status::Bye => return Err(Error::Bye(text(&outcome))),
                    Status::No | Status::Bad => {
                        tracing::warn!(command, ?status, text = %text(&outcome), "server warning");
                    }
                    Status::Ok | Status::PreAuth => {}
                }
                response.codes.extend(Code::of(outcome));
            }
            data => {
                self.track(&data, mode.watches());
                if mode == Mode::Command {
                    response.data.push(data);
                }
            }
        }
        Ok(Step::Other)
    }

    /// Allocates the next command tag and marks the connection in-flight (see `out_of_step`).
    ///
    /// Fails if a prior command aborted mid-response so the connection cannot be reused out of sync.
    fn next_tag(&mut self) -> Result<String> {
        if self.out_of_step {
            return Err(Error::Protocol(
                "connection unusable after a command was given up half-way".into(),
            ));
        }
        self.out_of_step = true;
        self.received = 0;
        self.last_tag += 1;
        Ok(format!("C{}", self.last_tag))
    }

    /// Resets mailbox change tracking when a mailbox opens with `exists` messages.
    pub fn mailbox_opened(&mut self, exists: u32) {
        self.exists = exists;
        self.changed = false;
        self.changed_flags = Some(Vec::new());
    }

    /// Returns the last reported `EXISTS` count for the selected mailbox.
    pub fn exists(&self) -> u32 {
        self.exists
    }

    /// Returns `true` if the server reported any change to the selected mailbox since opening.
    pub fn mailbox_changed(&self) -> bool {
        self.changed
    }

    /// Drains sequence numbers of messages with flag changes reported during `IDLE` or `NOOP`.
    ///
    /// Returns `None` if flags changed but individual sequence numbers could not be tracked.
    pub fn take_changed_flags(&mut self) -> Option<Vec<u32>> {
        self.changed_flags.replace(Vec::new())
    }

    fn track(&mut self, data: &Data, watch: bool) {
        match data {
            Data::MailboxData(MailboxDatum::Exists(n)) => {
                self.changed |= self.exists != *n;
                self.exists = *n;
            }
            Data::Expunge(seq) => {
                self.exists = self.exists.saturating_sub(1);
                self.changed = true;
                // Shift sequence numbers above the expunged message down by one.
                let seq = *seq;
                if let Some(changed) = &mut self.changed_flags {
                    let i = changed.partition_point(|&n| n < seq);
                    if changed.get(i) == Some(&seq) {
                        changed.remove(i);
                    }
                    changed[i..].iter_mut().for_each(|n| *n -= 1);
                }
            }
            Data::Vanished { .. } => {
                self.changed = true;
                // VANISHED reports UIDs rather than sequence numbers, invalidating sequence tracking.
                if self.changed_flags.as_ref().is_some_and(|c| !c.is_empty()) {
                    self.changed_flags = None;
                }
            }
            Data::Fetch(seq, _) if watch => {
                self.changed = true;
                if let Some(changed) = &mut self.changed_flags
                    && let Err(i) = changed.binary_search(seq)
                {
                    changed.insert(i, *seq);
                    if changed.len() > MAX_CHANGED_FLAGS {
                        self.changed_flags = None;
                    }
                }
            }
            _ => {}
        }
    }

    /// Reads the next complete response, enforcing [`MAX_ANSWER`] when `limited` is `true`.
    async fn next_response(&mut self, limited: bool) -> Result<Vec<u8>> {
        loop {
            if let Some(raw) = self.framer.next() {
                if limited {
                    self.received = self.received.saturating_add(RESPONSE_COST);
                    self.check_answer()?;
                }
                return Ok(raw);
            }
            match tokio::time::timeout(self.timeout, self.read()).await {
                Ok(result) => result?,
                Err(_) => return Err(Error::Timeout),
            }
            if limited {
                self.check_answer()?;
            }
        }
    }

    fn check_answer(&mut self) -> Result<()> {
        if self.received > self.max_answer {
            return Err(Error::Protocol(format!(
                "server sent more than {} MiB in answer to one command",
                self.max_answer / (1024 * 1024)
            )));
        }
        Ok(())
    }

    /// Reads the next complete response without an I/O timeout for `IDLE`. Cancel-safe.
    async fn next_response_untimed(&mut self) -> Result<Vec<u8>> {
        loop {
            if let Some(raw) = self.framer.next() {
                return Ok(raw);
            }
            self.read().await?;
        }
    }

    /// Writes `chunks` sequentially and flushes, applying `self.timeout` per [`WRITE_PIECE`] so
    /// slow links can append large messages without timing out while stalled links still fail.
    async fn write(&mut self, chunks: &[impl AsRef<[u8]>]) -> Result<()> {
        for chunk in chunks {
            for piece in chunk.as_ref().chunks(WRITE_PIECE) {
                with_timeout(self.timeout, self.stream.write_all(piece)).await?;
            }
        }
        with_timeout(self.timeout, self.stream.flush()).await?;
        Ok(())
    }

    /// Reads bytes from the server and feeds them to the framer. Cancel-safe because bytes are
    /// buffered into `self.framer` in the same step.
    async fn read(&mut self) -> Result<()> {
        let n = self.stream.read(&mut self.buf).await?;
        if n == 0 {
            return Err(Error::Closed);
        }
        self.received = self.received.saturating_add(n);
        if self.framer.push(&self.buf[..n]).is_err() {
            return Err(Error::Protocol(format!(
                "server sent a response over {} MiB",
                MAX_RESPONSE / (1024 * 1024)
            )));
        }
        Ok(())
    }
}

/// Parses `raw` if `imap-proto` consumes all bytes, falling back to [`capability_data`].
fn parse(raw: &[u8]) -> Option<Data> {
    let data = match imap_proto::Response::parse(raw) {
        Ok((&[], response)) => Some(response.into_owned()),
        _ => capability_data(raw),
    };
    #[cfg(any(test, feature = "parser-check"))]
    super::parse::check::agrees(raw, data.as_ref());
    data
}

/// Parses `* CAPABILITY …` when `imap-proto` rejects lists omitting `IMAP4rev1` (such as
/// IMAP4rev2-only servers, RFC 9051). See also `[CAPABILITY …]` in [`Code::of`].
fn capability_data(raw: &[u8]) -> Option<Data> {
    let line = std::str::from_utf8(raw).ok()?.strip_suffix("\r\n")?;
    let (star, rest) = line.split_at_checked(13)?;
    star.eq_ignore_ascii_case("* CAPABILITY ")
        .then(|| Data::Capabilities(capabilities(rest)))
}

/// Parses a space-separated capability list.
fn capabilities(list: &str) -> Vec<Capability<'static>> {
    list.split(' ')
        .filter(|c| !c.is_empty())
        .map(|c| match c.split_at_checked(5) {
            _ if c.eq_ignore_ascii_case("IMAP4rev1") => Capability::Imap4rev1,
            Some((auth, mechanism)) if auth.eq_ignore_ascii_case("AUTH=") => {
                Capability::Auth(mechanism.to_owned().into())
            }
            _ => Capability::Atom(c.to_owned().into()),
        })
        .collect()
}

fn text(outcome: &Outcome<'_>) -> String {
    outcome
        .information
        .as_deref()
        .unwrap_or_default()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncBufReadExt, BufReader};

    use super::*;

    #[tokio::test]
    async fn an_answer_over_the_limit_is_given_up() {
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let server = tokio::spawn(async move {
            let mut theirs = BufReader::new(theirs);
            let mut command = String::new();
            theirs.read_line(&mut command).await.unwrap();
            assert_eq!(command, "C1 NOOP\r\n");
            // 12 KiB of untagged responses, each well-formed and small.
            let flood = b"* 1 EXISTS\r\n".repeat(1024);
            _ = theirs.get_mut().write_all(&flood).await;
            _ = theirs.get_mut().write_all(b"C1 OK done\r\n").await;
        });
        let mut conn = Connection::new(Box::new(ours), Duration::from_secs(10));
        conn.max_answer = 4096;

        let err = conn.execute(Command::new("NOOP")).await.unwrap_err();
        assert!(
            matches!(&err, Error::Protocol(text) if text.contains("more than")),
            "{err}"
        );
        // Remaining unread responses must not be read by the next command.
        let err = conn.execute(Command::new("NOOP")).await.unwrap_err();
        assert!(
            matches!(&err, Error::Protocol(text) if text.contains("half-way")),
            "{err}"
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn many_small_responses_count_for_more_than_their_bytes() {
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let server = tokio::spawn(async move {
            let mut theirs = BufReader::new(theirs);
            let mut command = String::new();
            theirs.read_line(&mut command).await.unwrap();
            // 12 KiB on the wire, stored as parsed responses many times larger.
            let flood = b"* 1 EXISTS\r\n".repeat(1024);
            _ = theirs.get_mut().write_all(&flood).await;
            _ = theirs.get_mut().write_all(b"C1 OK done\r\n").await;
        });
        let mut conn = Connection::new(Box::new(ours), Duration::from_secs(10));
        conn.max_answer = 64 * 1024;

        let err = conn.execute(Command::new("NOOP")).await.unwrap_err();
        assert!(
            matches!(&err, Error::Protocol(text) if text.contains("more than")),
            "{err}"
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_command_dropped_half_way_leaves_the_connection_unusable() {
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let (asked, answer) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let mut theirs = BufReader::new(theirs);
            let mut command = String::new();
            theirs.read_line(&mut command).await.unwrap();
            assert_eq!(command, "C1 NOOP\r\n");
            // Server answers only after the caller cancels.
            answer.await.unwrap();
            let late = b"* 3 EXISTS\r\nC1 OK done\r\n";
            _ = theirs.get_mut().write_all(late).await;
        });
        let mut conn = Connection::new(Box::new(ours), Duration::from_secs(10));

        let gave_up = tokio::time::timeout(
            Duration::from_millis(50),
            conn.execute(Command::new("NOOP")),
        )
        .await;
        assert!(gave_up.is_err());
        asked.send(()).unwrap();
        let err = conn.execute(Command::new("NOOP")).await.unwrap_err();
        assert!(
            matches!(&err, Error::Protocol(text) if text.contains("half-way")),
            "{err}"
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_refused_command_leaves_the_connection_in_step() {
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let server = tokio::spawn(async move {
            let mut theirs = BufReader::new(theirs);
            for answer in ["C1 NO not now\r\n", "C2 OK done\r\n"] {
                let mut command = String::new();
                theirs.read_line(&mut command).await.unwrap();
                theirs.get_mut().write_all(answer.as_bytes()).await.unwrap();
            }
        });
        let mut conn = Connection::new(Box::new(ours), Duration::from_secs(10));

        let err = conn.execute(Command::new("NOOP")).await.unwrap_err();
        assert!(matches!(err, Error::Command { .. }), "{err}");
        conn.execute(Command::new("NOOP")).await.unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn changed_flags_follow_expunges() {
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let server = tokio::spawn(async move {
            let mut theirs = BufReader::new(theirs);
            let mut command = String::new();
            theirs.read_line(&mut command).await.unwrap();
            assert_eq!(command, "C1 IDLE\r\n");
            let reports = "+ idling\r\n* 3 FETCH (FLAGS (\\Seen))\r\n* 4 FETCH (FLAGS ())\r\n\
                           * 1 EXPUNGE\r\n* 2 EXPUNGE\r\n";
            theirs
                .get_mut()
                .write_all(reports.as_bytes())
                .await
                .unwrap();
            command.clear();
            theirs.read_line(&mut command).await.unwrap();
            assert_eq!(command, "DONE\r\n");
            theirs.get_mut().write_all(b"C1 OK done\r\n").await.unwrap();
        });
        let mut conn = Connection::new(Box::new(ours), Duration::from_secs(10));
        conn.mailbox_opened(5);

        assert!(
            conn.idle(std::future::pending(), Duration::from_secs(10))
                .await
                .unwrap()
        );
        // Sequence 3 shifted to 2 and was expunged; sequence 4 shifted to 3 and then 2.
        assert_eq!(conn.take_changed_flags(), Some(vec![2]));
        assert_eq!(conn.take_changed_flags(), Some(Vec::new()));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_continuation_after_done_does_not_idle_again() {
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let (idling, stop) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let mut theirs = BufReader::new(theirs);
            let mut command = String::new();
            theirs.read_line(&mut command).await.unwrap();
            assert_eq!(command, "C1 IDLE\r\n");
            theirs.get_mut().write_all(b"+ idling\r\n").await.unwrap();
            idling.send(()).unwrap();
            command.clear();
            theirs.read_line(&mut command).await.unwrap();
            assert_eq!(command, "DONE\r\n");
            let answer = b"+ still idling\r\nC1 OK done\r\n";
            theirs.get_mut().write_all(answer).await.unwrap();
        });
        let mut conn = Connection::new(Box::new(ours), Duration::from_secs(10));
        conn.mailbox_opened(5);

        // An `async` block panics if polled after completion.
        let stop = async { _ = stop.await };
        assert!(!conn.idle(stop, Duration::from_secs(10)).await.unwrap());
        server.await.unwrap();
    }

    // On a paused clock: a busy CI runner oversleeps the server's 50 ms naps past the timeout.
    #[tokio::test(start_paused = true)]
    async fn a_slow_write_is_not_a_stalled_one() {
        // 16 KiB every 50 ms: each 64 KiB piece takes 200 ms, while the full transfer takes 1.6 s.
        let (ours, mut theirs) = tokio::io::duplex(16 * 1024);
        let size = 512 * 1024;
        let server = tokio::spawn(async move {
            let mut buf = vec![0; 16 * 1024];
            let mut read = 0;
            while read < size {
                tokio::time::sleep(Duration::from_millis(50)).await;
                read += theirs.read(&mut buf).await.unwrap();
            }
        });
        let mut conn = Connection::new(Box::new(ours), Duration::from_millis(500));

        conn.write(&[vec![b'a'; size]]).await.unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn the_limit_is_per_command() {
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let server = tokio::spawn(async move {
            let mut theirs = BufReader::new(theirs);
            for tag in ["C1", "C2", "C3"] {
                let mut command = String::new();
                theirs.read_line(&mut command).await.unwrap();
                let answer = format!("{}{tag} OK done\r\n", "* 1 EXISTS\r\n".repeat(200));
                theirs.get_mut().write_all(answer.as_bytes()).await.unwrap();
            }
        });
        let mut conn = Connection::new(Box::new(ours), Duration::from_secs(10));
        // Large enough for one reply, smaller than two combined.
        conn.max_answer = 300 * (12 + RESPONSE_COST);
        for _ in 0..3 {
            let response = conn.execute(Command::new("NOOP")).await.unwrap();
            assert_eq!(response.data.len(), 200);
        }
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_greeting_s_text_leaves_its_code_out() {
        let (ours, mut theirs) = tokio::io::duplex(64 * 1024);
        let greeting = "* OK [CAPABILITY IMAP4 IMAP4rev1 ID AUTH=PLAIN NAMESPACE] \
                        QQMail XMIMAP4Server ready\r\n";
        theirs.write_all(greeting.as_bytes()).await.unwrap();
        let mut conn = Connection::new(Box::new(ours), Duration::from_secs(10));
        let greeting = conn.greeting().await.unwrap();
        assert_eq!(greeting.text, "QQMail XMIMAP4Server ready");
        assert!(matches!(
            greeting.code,
            Some(Code::Known(ResponseCode::Capabilities(_)))
        ));
    }

    #[tokio::test]
    async fn an_unknown_code_is_kept_by_name() {
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let server = tokio::spawn(async move {
            let mut theirs = BufReader::new(theirs);
            let mut command = String::new();
            theirs.read_line(&mut command).await.unwrap();
            let answer =
                "* OK [NOMODSEQ] Sorry\r\n* OK [UIDNEXT 4] x\r\nC1 OK [READ-ONLY] done\r\n";
            theirs.get_mut().write_all(answer.as_bytes()).await.unwrap();
        });
        let mut conn = Connection::new(Box::new(ours), Duration::from_secs(10));
        let response = conn.execute(Command::new("NOOP")).await.unwrap();
        let codes: Vec<String> = response.codes.iter().map(|c| format!("{c:?}")).collect();
        assert_eq!(
            codes,
            [
                r#"Other("NOMODSEQ")"#,
                "Known(UidNext(4))",
                "Known(ReadOnly)"
            ]
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn noop_tracks_changes_flags_and_malformed_lines() {
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let server = tokio::spawn(async move {
            let mut theirs = BufReader::new(theirs);
            let answers = [
                // Unchanged EXISTS count (sent by NetEase on flag updates).
                "* 5 EXISTS\r\nC1 OK done\r\n",
                "* 3 FETCH (FLAGS (\\Seen))\r\n* 1 EXPUNGE\r\nC2 OK done\r\n",
                "* GARBLED (((\r\nC3 OK done\r\n",
            ];
            for answer in answers {
                let mut command = String::new();
                theirs.read_line(&mut command).await.unwrap();
                theirs.get_mut().write_all(answer.as_bytes()).await.unwrap();
            }
        });
        let mut conn = Connection::new(Box::new(ours), Duration::from_secs(10));
        conn.mailbox_opened(5);

        assert!(!conn.noop().await.unwrap());
        assert_eq!(conn.take_changed_flags(), Some(Vec::new()));

        assert!(conn.noop().await.unwrap());
        // Sequence 3 shifted to 2 after `* 1 EXPUNGE`.
        assert_eq!(conn.take_changed_flags(), Some(vec![2]));

        conn.mailbox_opened(4);
        assert!(conn.noop().await.unwrap());
        assert_eq!(conn.take_changed_flags(), None);
        server.await.unwrap();
    }
}
