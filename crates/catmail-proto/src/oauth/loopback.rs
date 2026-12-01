//! Where the browser is sent back to: a listener on 127.0.0.1 (RFC 8252 §7.3). It reads
//! one request line and answers with a short page; that is all a redirect needs, and no
//! HTTP server is pulled in for it.

use std::time::Duration;

use futures_util::StreamExt as _;
use futures_util::stream::FuturesUnordered;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

use super::{Authorization, Error};

/// How long a connection may take to send its request. Browsers open connections ahead
/// of need that may never send one; they mustn't hold the others up.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// The most of a request read; a redirect's is well under it.
const MAX_REQUEST_BYTES: usize = 16 * 1024;

const SIGNED_IN: &str = "Signed in. You can close this page and go back to catmail.";
const NOT_SIGNED_IN: &str = "Sign-in didn't finish. Go back to catmail to try again.";
const NOT_IT: &str = "Not a sign-in.";

/// A listener on a free port of 127.0.0.1, for one sign-in's answer.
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

    /// Where the browser is to be sent back to. The IP address, not `localhost`, which a
    /// browser may look up as `::1` first (RFC 8252 §8.3); Microsoft doesn't take IPv6
    /// loopback addresses.
    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// The code `authorization` is answered with. A request that isn't its answer (the
    /// browser's favicon, a stale tab of an earlier sign-in) gets 400 and the wait goes
    /// on; a refusal ends it. Waits as long as it takes: the caller sets a deadline, and
    /// drops it to cancel.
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
                    // The target starts with the `/` the redirect ends with.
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

/// The connection and its request's target (`/?code=…`), once its head has arrived.
async fn read_request(mut stream: TcpStream) -> std::io::Result<(TcpStream, String)> {
    let head = tokio::time::timeout(REQUEST_TIMEOUT, async {
        let mut head = Vec::new();
        let mut buf = [0; 1024];
        loop {
            let n = stream.read(&mut buf).await?;
            if n == 0 || head.len() + n > MAX_REQUEST_BYTES {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            // Only what arrived, and the end of what came before it, can hold the end.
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
    // The browser may be gone; the code arrived all the same.
    let write = async {
        stream.write_all(response.as_bytes()).await?;
        stream.shutdown().await
    };
    tokio::time::timeout(REQUEST_TIMEOUT, write).await.ok();
}
