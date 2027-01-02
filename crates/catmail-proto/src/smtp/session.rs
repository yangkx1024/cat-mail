use std::collections::HashMap;
use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use catmail_types::{Security, ServerConfig};
use secrecy::ExposeSecret;
use secrecy::zeroize::Zeroizing;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use super::{Error, Result};
use crate::credentials::Login;
use crate::mime::fits_in_angle_brackets;
use crate::net::{self, with_timeout};
use crate::{Credentials, Stream, TlsConfig};

/// Client domain literal sent in `EHLO`.
///
/// An IP literal is valid per RFC 5321 §4.1.3 and avoids leaking the local hostname or IP;
/// submission servers authenticate the user rather than checking `EHLO`.
const CLIENT_NAME: &str = "[127.0.0.1]";

/// Timeout waiting for the server reply after the terminating dot (RFC 5321 §4.5.3.2.6), since
/// servers often scan messages before accepting them. Timing out early would turn a successful
/// delivery into an unknown outcome.
const END_OF_DATA_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Maximum total bytes accepted across all lines of one reply; real replies are a few hundred bytes.
const MAX_REPLY: u64 = 64 * 1024;

/// How much of a reply line that isn't one is quoted in the error, which goes to the logs and
/// to the outbox entry shown to the user: a line may be as long as the whole reply.
const MAX_QUOTED: usize = 200;

/// Chunk size for incremental dot-stuffing and writing without copying the whole message.
const DATA_CHUNK: usize = 64 * 1024;

pub struct Session {
    io: BufReader<Box<dyn Stream>>,
    /// Upper-cased `EHLO` extension keywords mapped to their parameters.
    extensions: HashMap<String, String>,
    timeout: Duration,
}

struct Reply {
    code: u16,
    lines: Vec<String>,
}

impl Reply {
    /// Joins multi-line reply text onto one line for errors, `last_error`, and UI display.
    fn text(&self) -> String {
        self.lines.join(" ")
    }
}

impl Session {
    /// Connects, reads the greeting, and sends `EHLO`.
    ///
    /// Fails without silent downgrade if `STARTTLS` is configured but unsupported.
    pub async fn connect(
        server: &ServerConfig,
        tls: &TlsConfig,
        timeout: Duration,
    ) -> Result<Self> {
        let (stream, server_name) = net::connect(server, tls, timeout).await?;
        let mut session = Self::new(stream, timeout);

        let greeting = session.read_reply(timeout).await?;
        if greeting.code != 220 {
            return Err(reply_error("connection", greeting));
        }
        session.ehlo().await?;

        if server.security == Security::StartTls {
            if !session.has("STARTTLS") {
                return Err(Error::Unsupported("STARTTLS"));
            }
            session.command("STARTTLS", "STARTTLS", 220).await?;
            // Dropping `BufReader` discards unconsumed plaintext bytes so they cannot leak into TLS.
            let plain = session.io.into_inner();
            let tls_stream = net::start_tls(plain, &server_name, tls, timeout).await?;
            // Discard pre-STARTTLS extensions in case they were tampered with.
            session = Self::new(Box::new(tls_stream), timeout);
            session.ehlo().await?;
        }
        Ok(session)
    }

    fn new(stream: Box<dyn Stream>, timeout: Duration) -> Self {
        Self {
            io: BufReader::new(stream),
            extensions: HashMap::new(),
            timeout,
        }
    }

    /// Returns the server's maximum message size in bytes (`SIZE`, RFC 1870), if advertised and
    /// nonzero.
    pub fn max_size(&self) -> Option<u64> {
        self.extensions
            .get("SIZE")
            .and_then(|limit| limit.trim().parse().ok())
            .filter(|&limit| limit > 0)
    }

    /// Returns whether the server advertises `8BITMIME` (RFC 6152).
    ///
    /// When unsupported, messages should be 7-bit clean, though [`begin`](Self::begin) still
    /// allows 8-bit messages because most servers accept them anyway.
    pub fn eight_bit_mime(&self) -> bool {
        self.has("8BITMIME")
    }

    /// Authenticates using `AUTH PLAIN` or `AUTH LOGIN` for passwords, or `AUTH XOAUTH2` for
    /// bearer tokens.
    ///
    /// Skips authentication if the server omits `AUTH` (such as a local relay); `STARTTLS` cannot
    /// be stripped when configured because [`connect`](Self::connect) enforces it.
    pub async fn login(&mut self, credentials: &Credentials) -> Result<()> {
        let Some(mechanisms) = self.extensions.get("AUTH") else {
            tracing::debug!("server offers no AUTH; sending without logging in");
            return Ok(());
        };
        let mechanisms: Vec<String> = mechanisms
            .split_whitespace()
            .map(str::to_ascii_uppercase)
            .collect();
        let has = |m: &str| mechanisms.iter().any(|x| x == m);
        let reply = match credentials.login(has).map_err(Error::Unsupported)? {
            Login::Sasl(sasl) => {
                let initial = Zeroizing::new(BASE64_STANDARD.encode(&*sasl.initial));
                let mut reply = self
                    .send_parts(&["AUTH ", sasl.mechanism, " ", &initial])
                    .await?;
                // Empty 334 challenge: server expects the initial response on its own line (RFC 4954 allows both).
                if reply.code == 334 && reply.text().trim().is_empty() {
                    reply = self.send_line(&initial).await?;
                }
                // Second 334 challenge: server rejected the credentials; abort the exchange.
                if reply.code == 334 {
                    reply = self.send_line(sasl.after_refusal()).await?;
                }
                reply
            }
            Login::Password(..) if !has("LOGIN") => {
                return Err(Error::Unsupported("a password login mechanism"));
            }
            Login::Password(username, password) => {
                let mut reply = self.send_line("AUTH LOGIN").await?;
                for answer in [username, password.expose_secret()] {
                    if reply.code != 334 {
                        break;
                    }
                    let answer = Zeroizing::new(BASE64_STANDARD.encode(answer));
                    reply = self.send_line(&answer).await?;
                }
                reply
            }
        };
        match reply.code {
            235 => Ok(()),
            // 454 indicates a temporary failure (e.g., authentication backend unavailable).
            400..500 => Err(reply_error("AUTH", reply)),
            _ => Err(Error::AuthFailed(format!(
                "{} {}",
                reply.code,
                reply.text()
            ))),
        }
    }

    /// Starts an SMTP transaction (`MAIL FROM`, `RCPT TO` for every recipient, and `DATA`).
    ///
    /// If any recipient is rejected, resets the transaction and returns the error naming that
    /// address so no partial delivery occurs.
    pub async fn begin(&mut self, from: &str, recipients: &[String], message: &[u8]) -> Result<()> {
        if recipients.is_empty() {
            return Err(Error::InvalidAddress(String::new()));
        }
        for address in std::iter::once(from).chain(recipients.iter().map(String::as_str)) {
            if !is_envelope_address(address) {
                return Err(Error::InvalidAddress(address.to_owned()));
            }
        }
        if let Some(limit) = self.max_size()
            && message.len() as u64 > limit
        {
            return Err(Error::TooLarge {
                size: message.len(),
                limit,
            });
        }
        let mut mail_from = format!("MAIL FROM:<{from}>");
        if self.has("SIZE") {
            mail_from += &format!(" SIZE={}", message.len());
        }
        if !message.is_ascii() && self.has("8BITMIME") {
            mail_from += " BODY=8BITMIME";
        }
        self.command(&mail_from, "MAIL FROM", 250).await?;
        for rcpt in recipients {
            let reply = self.send_line(&format!("RCPT TO:<{rcpt}>")).await?;
            if !matches!(reply.code, 250 | 251) {
                self.reset().await;
                return Err(Error::Reply {
                    command: "RCPT TO",
                    code: reply.code,
                    text: format!("<{rcpt}>: {}", reply.text()),
                });
            }
        }
        if let Err(e) = self.command("DATA", "DATA", 354).await {
            if !e.is_fatal() {
                self.reset().await;
            }
            return Err(e);
        }
        Ok(())
    }

    /// Streams the message with CRLF line endings and dot-stuffing, omitting the terminating dot.
    ///
    /// Until [`end_message`](Self::end_message) sends the final dot, the server discards the
    /// message on any failure.
    pub async fn write_message(&mut self, message: &[u8]) -> Result<()> {
        let mut stuffer = DotStuffer::default();
        let mut out = Vec::with_capacity(DATA_CHUNK + DATA_CHUNK / 8);
        for chunk in message.chunks(DATA_CHUNK) {
            out.clear();
            stuffer.push(chunk, &mut out);
            self.write(&out).await?;
        }
        out.clear();
        stuffer.finish(&mut out);
        self.write(&out).await
    }

    /// Sends the terminating `.\r\n` and waits for the server's reply.
    ///
    /// Once called, the server may accept the message, so any missing reply (dropped connection or
    /// timeout) leaves delivery ambiguous.
    pub async fn end_message(&mut self) -> Result<()> {
        self.write(b".\r\n").await?;
        let reply = self.read_reply(END_OF_DATA_TIMEOUT).await?;
        match reply.code {
            // RFC 5321 specifies 250 here, but treat any 2xx success code as accepted.
            200..300 => Ok(()),
            400..600 => Err(reply_error("message", reply)),
            // Neither 2xx nor 4xx/5xx, so delivery status is ambiguous.
            code => Err(Error::Protocol(format!(
                "unexpected reply to the end of the message: {code} {}",
                reply.text()
            ))),
        }
    }

    /// Sends `QUIT` to end the session cleanly, ignoring errors.
    pub async fn quit(mut self) {
        if let Err(e) = self.send_line("QUIT").await {
            tracing::debug!(error = %e, "QUIT failed");
        }
    }

    /// Sends `RSET` to abort a rejected transaction so the connection stays reusable.
    async fn reset(&mut self) {
        if let Err(e) = self.send_line("RSET").await {
            tracing::debug!(error = %e, "RSET failed");
        }
    }

    async fn ehlo(&mut self) -> Result<()> {
        let reply = self.send_line(&format!("EHLO {CLIENT_NAME}")).await?;
        match reply.code {
            250 => {}
            // 4xx (such as 421 busy or rate-limited) is transient and worth retrying.
            400..500 => return Err(reply_error("EHLO", reply)),
            // Every submission server speaks ESMTP; without EHLO, AUTH is unavailable too.
            _ => return Err(Error::Unsupported("EHLO")),
        }
        // First line is the server greeting; remaining lines list extensions.
        self.extensions = reply
            .lines
            .iter()
            .skip(1)
            .map(|line| {
                let (keyword, params) = line.split_once(' ').unwrap_or((line, ""));
                (keyword.to_ascii_uppercase(), params.to_owned())
            })
            .collect();
        Ok(())
    }

    fn has(&self, extension: &str) -> bool {
        self.extensions.contains_key(extension)
    }

    /// Sends `line` and fails if the reply code does not match `expect`.
    async fn command(&mut self, line: &str, name: &'static str, expect: u16) -> Result<()> {
        let reply = self.send_line(line).await?;
        if reply.code == expect {
            Ok(())
        } else {
            Err(reply_error(name, reply))
        }
    }

    async fn send_line(&mut self, line: &str) -> Result<Reply> {
        self.send_parts(&[line]).await
    }

    /// Joins `parts` into one CRLF-terminated buffer and zeroes it on drop (may hold `AUTH`
    /// secrets).
    async fn send_parts(&mut self, parts: &[&str]) -> Result<Reply> {
        let len = parts.iter().map(|part| part.len()).sum::<usize>() + 2;
        let mut line = Zeroizing::new(String::with_capacity(len));
        for part in parts {
            line.push_str(part);
        }
        line.push_str("\r\n");
        self.write(line.as_bytes()).await?;
        self.read_reply(self.timeout).await
    }

    async fn write(&mut self, data: &[u8]) -> Result<()> {
        let stream = self.io.get_mut();
        with_timeout(self.timeout, async {
            stream.write_all(data).await?;
            stream.flush().await
        })
        .await?;
        Ok(())
    }

    /// Reads a single-line or multi-line SMTP reply (`250-first`, `250 last`).
    async fn read_reply(&mut self, timeout: Duration) -> Result<Reply> {
        let mut lines = Vec::new();
        let mut budget = MAX_REPLY;
        loop {
            let mut line = Vec::new();
            let n = with_timeout(
                timeout,
                (&mut self.io).take(budget).read_until(b'\n', &mut line),
            )
            .await?;
            if n == 0 {
                return Err(if budget == 0 {
                    Error::Protocol("reply too long".into())
                } else {
                    Error::Closed
                });
            }
            budget -= n as u64;
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\r', '\n']);
            let code = line
                .get(..3)
                .and_then(|c| c.parse::<u16>().ok())
                .filter(|c| (200..600).contains(c))
                .ok_or_else(|| malformed(line))?;
            let (more, rest) = match line.as_bytes().get(3) {
                Some(b'-') => (true, &line[4..]),
                Some(b' ') => (false, &line[4..]),
                None => (false, ""),
                Some(_) => return Err(malformed(line)),
            };
            lines.push(rest.to_owned());
            if !more {
                return Ok(Reply { code, lines });
            }
        }
    }
}

/// The error for a reply `line` that can't be read as one, quoting its start only.
fn malformed(line: &str) -> Error {
    if line.len() <= MAX_QUOTED {
        return Error::Protocol(format!("malformed reply `{line}`"));
    }
    let start = &line[..line.floor_char_boundary(MAX_QUOTED)];
    Error::Protocol(format!("malformed reply `{start}…`"))
}

fn reply_error(command: &'static str, reply: Reply) -> Error {
    Error::Reply {
        command,
        code: reply.code,
        text: reply.text(),
    }
}

/// Returns `true` if `address` is safe to embed in `MAIL FROM:<…>` / `RCPT TO:<…>` (valid
/// `local@domain` ASCII with no header- or command-breaking characters; non-ASCII addresses
/// require `SMTPUTF8`).
pub fn is_envelope_address(address: &str) -> bool {
    address
        .split_once('@')
        .is_some_and(|(local, domain)| !local.is_empty() && !domain.is_empty())
        && fits_in_angle_brackets(address)
}

/// Incrementally normalizes line endings to CRLF and applies SMTP dot-stuffing (RFC 5321 §4.5.2),
/// ensuring a trailing CRLF. Rewriting bare CR or LF to CRLF prevents a server from misreading an
/// early end-of-data marker.
struct DotStuffer {
    line_start: bool,
    /// True when the previous byte was CR (already emitted as CRLF) so a following LF is ignored.
    after_cr: bool,
    empty: bool,
}

impl Default for DotStuffer {
    fn default() -> Self {
        Self {
            line_start: true,
            after_cr: false,
            empty: true,
        }
    }
}

impl DotStuffer {
    fn push(&mut self, input: &[u8], out: &mut Vec<u8>) {
        for &b in input {
            if std::mem::take(&mut self.after_cr) && b == b'\n' {
                continue;
            }
            self.empty = false;
            match b {
                b'\r' | b'\n' => {
                    out.extend_from_slice(b"\r\n");
                    self.line_start = true;
                    self.after_cr = b == b'\r';
                }
                b => {
                    if self.line_start && b == b'.' {
                        out.push(b'.');
                    }
                    out.push(b);
                    self.line_start = false;
                }
            }
        }
    }

    fn finish(self, out: &mut Vec<u8>) {
        if !self.line_start || self.empty {
            out.extend_from_slice(b"\r\n");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dot_stuff(message: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut stuffer = DotStuffer::default();
        // Feed one byte at a time to exercise state carried across chunk boundaries.
        for b in message.chunks(1) {
            stuffer.push(b, &mut out);
        }
        stuffer.finish(&mut out);
        out
    }

    #[test]
    fn dot_stuffs_and_normalizes_line_endings() {
        assert_eq!(dot_stuff(b"a\r\n.b\r\n"), b"a\r\n..b\r\n");
        assert_eq!(dot_stuff(b".\r\nx"), b"..\r\nx\r\n");
        // Bare LF or CR must still be dot-stuffed so it cannot smuggle an end-of-data marker.
        assert_eq!(dot_stuff(b"a\n.\nb"), b"a\r\n..\r\nb\r\n");
        assert_eq!(dot_stuff(b"a\r.\rb"), b"a\r\n..\r\nb\r\n");
        assert_eq!(dot_stuff(b""), b"\r\n");
        assert_eq!(dot_stuff(b"x\r\n"), b"x\r\n");
    }

    /// What a session makes of `bytes` sent by the server as a reply.
    async fn reply(bytes: Vec<u8>) -> Result<Reply> {
        let (ours, mut theirs) = tokio::io::duplex(2 * MAX_REPLY as usize);
        theirs.write_all(&bytes).await.unwrap();
        drop(theirs);
        let mut session = Session::new(Box::new(ours), Duration::from_secs(10));
        session.read_reply(Duration::from_secs(10)).await
    }

    #[tokio::test]
    async fn replies_are_read_over_their_lines() {
        let read = reply(b"250-mail.example\r\n250-SIZE 100\r\n250 OK\r\n".to_vec())
            .await
            .unwrap();
        assert_eq!(
            (read.code, read.text().as_str()),
            (250, "mail.example SIZE 100 OK")
        );
        // A code alone, and text that isn't UTF-8.
        let read = reply(b"354\n".to_vec()).await.unwrap();
        assert_eq!((read.code, read.text().as_str()), (354, ""));
        let read = reply(b"550 no \xff here\r\n".to_vec()).await.unwrap();
        assert_eq!((read.code, read.text().as_str()), (550, "no \u{fffd} here"));
    }

    #[tokio::test]
    async fn a_reply_that_is_none_is_refused() {
        for bad in [
            &b"OK\r\n"[..],
            b"\r\n",
            b"25\r\n",
            b"2x0 OK\r\n",
            b"199 OK\r\n",
            b"600 OK\r\n",
            b"250OK\r\n",
            b"250\tOK\r\n",
            b"\xff\xff\xff OK\r\n",
            // A continuation line that isn't one.
            b"250-first\r\nsecond\r\n",
        ] {
            let err = reply(bad.to_vec()).await.map(|r| r.code).unwrap_err();
            assert!(
                matches!(&err, Error::Protocol(text) if text.contains("malformed")),
                "{bad:?}: {err}"
            );
        }
        // Cut off: nothing at all, and half-way through the lines.
        for cut in [&b""[..], b"250-first\r\n"] {
            let err = reply(cut.to_vec()).await.map(|r| r.code).unwrap_err();
            assert!(matches!(err, Error::Closed), "{cut:?}: {err}");
        }
    }

    #[tokio::test]
    async fn a_malformed_reply_is_quoted_by_its_start_only() {
        // As long as a reply may be, with a character that straddles the cut.
        let filler = "é".repeat(MAX_REPLY as usize / 2 - 8);
        for bad in [format!("x{filler}\r\n"), format!("250x{filler}\r\n")] {
            let err = reply(bad.into_bytes()).await.map(|r| r.code).unwrap_err();
            let Error::Protocol(text) = &err else {
                panic!("{err}");
            };
            assert!(text.len() < MAX_QUOTED + 40, "{} bytes", text.len());
            assert!(text.starts_with("malformed reply `"), "{text}");
            assert!(text.ends_with("éé…`"), "{text}");
        }
        // A short one is quoted whole.
        let err = reply(b"oops\r\n".to_vec())
            .await
            .map(|r| r.code)
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            Error::Protocol("malformed reply `oops`".into()).to_string()
        );
    }

    #[tokio::test]
    async fn a_reply_without_end_is_given_up() {
        // Lines that never end the reply, and one line that never ends.
        let lines = b"250-more\r\n".repeat(MAX_REPLY as usize / 10 + 1);
        let line = [&b"250-"[..], &vec![b'x'; MAX_REPLY as usize]].concat();
        for endless in [lines, line] {
            let err = reply(endless).await.map(|r| r.code).unwrap_err();
            assert!(
                matches!(&err, Error::Protocol(text) if text.contains("too long")),
                "{err}"
            );
        }
    }

    #[test]
    fn checks_addresses() {
        assert!(is_envelope_address("a@example.com"));
        assert!(is_envelope_address("a+tag@[192.0.2.1]"));
        for bad in [
            "",
            "no-at",
            "@example.com",
            "a@",
            "a@example.com>\r\nRCPT TO:<evil@x",
            "a b@example.com",
            "张三@example.com",
        ] {
            assert!(!is_envelope_address(bad), "{bad:?}");
        }
    }
}
