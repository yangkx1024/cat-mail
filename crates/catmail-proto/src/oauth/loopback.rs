//! Minimal HTTP loopback listener on `127.0.0.1` (RFC 8252 §7.3) for OAuth redirects. Reads
//! one HTTP request line and replies with a static status page, avoiding a full HTTP server
//! dependency.

use std::time::Duration;

use futures_util::StreamExt as _;
use futures_util::stream::FuturesUnordered;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

use super::{Authorization, Error};

/// Per-connection read and write timeout so speculative browser preconnects do not block sign-in.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Maximum HTTP request head size accepted; OAuth redirects are much smaller.
const MAX_REQUEST_BYTES: usize = 16 * 1024;

const SIGNED_IN: &str = "Signed in. You can close this page and go back to catmail.";
const NOT_SIGNED_IN: &str = "Sign-in didn't finish. Go back to catmail to try again.";
const NOT_IT: &str = "Not a sign-in.";

/// Ephemeral `127.0.0.1` TCP listener receiving one OAuth redirect.
pub struct Loopback {
    listener: TcpListener,
    redirect_uri: String,
}

impl Loopback {
    pub async fn bind() -> Result<Self, Error> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(Error::Listen)?;
        let port = listener.local_addr().map_err(Error::Listen)?.port();
        Ok(Self {
            listener,
            redirect_uri: format!("http://127.0.0.1:{port}/"),
        })
    }

    /// Returns the loopback redirect URI.
    ///
    /// Uses `127.0.0.1` rather than `localhost` because browsers may resolve `localhost` to `::1`
    /// first (RFC 8252 §8.3), and Microsoft rejects IPv6 loopback redirects.
    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// Waits for the redirect matching `authorization` and returns its authorization code.
    ///
    /// Unrelated requests (such as `/favicon.ico` or stale tabs) receive `400 Bad Request` while
    /// waiting continues; an authorization denial ends the wait with an error. Callers enforce
    /// timeouts or cancel by dropping the future.
    pub async fn code(&self, authorization: &Authorization) -> Result<String, Error> {
        let mut reading = FuturesUnordered::new();
        loop {
            tokio::select! {
                accepted = self.listener.accept() => {
                    let (stream, _) = accepted.map_err(Error::Listen)?;
                    reading.push(read_request(stream));
                }
                Some(read) = reading.next(), if !reading.is_empty() => {
                    let Ok((mut stream, target)) = read else { continue };
                    // Strip leading `/` because `self.redirect_uri` already ends with `/`.
                    let url = format!("{}{}", self.redirect_uri, &target[1..]);
                    match authorization.code_from(&url) {
                        Err(Error::NotTheAnswer) => {
                            respond(&mut stream, "400 Bad Request", NOT_IT).await;
                        }
                        Ok(code) => {
                            respond(&mut stream, "200 OK", SIGNED_IN).await;
                            return Ok(code);
                        }
                        Err(e) => {
                            respond(&mut stream, "200 OK", NOT_SIGNED_IN).await;
                            return Err(e);
                        }
                    }
                }
            }
        }
    }
}

/// Reads the HTTP request head and returns `(stream, request_target)` (e.g., `/?code=…`).
async fn read_request(mut stream: TcpStream) -> std::io::Result<(TcpStream, String)> {
    let head = tokio::time::timeout(REQUEST_TIMEOUT, async {
        let mut head = Vec::new();
        let mut buf = [0; 1024];
        loop {
            let n = stream.read(&mut buf).await?;
            if n == 0 || head.len() + n > MAX_REQUEST_BYTES {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            // Scan only newly appended bytes plus the last 3 previous bytes for `\r\n\r\n`.
            let from = head.len().saturating_sub(3);
            head.extend_from_slice(&buf[..n]);
            if head[from..].windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        Ok::<_, std::io::Error>(head)
    })
    .await
    .map_err(|_| std::io::ErrorKind::TimedOut)??;
    let line = head.split(|&b| b == b'\r').next().unwrap_or_default();
    let line = String::from_utf8_lossy(line);
    let mut words = line.split(' ');
    match (words.next(), words.next()) {
        (Some("GET"), Some(target)) if target.starts_with('/') => Ok((stream, target.to_owned())),
        _ => Err(std::io::ErrorKind::InvalidData.into()),
    }
}

async fn respond(stream: &mut TcpStream, status: &str, text: &str) {
    let page = format!(
        "<!doctype html><meta charset=utf-8><title>catmail</title>\
         <p style=\"font:16px system-ui,sans-serif;margin:3em auto;max-width:30em\">{text}</p>"
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    // Ignore write or shutdown errors if the browser already closed the socket.
    let write = async {
        stream.write_all(response.as_bytes()).await?;
        stream.shutdown().await
    };
    tokio::time::timeout(REQUEST_TIMEOUT, write).await.ok();
}
