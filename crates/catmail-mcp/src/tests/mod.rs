//! End-to-end MCP HTTP server tests against `catmail-testkit` fake IMAP servers.

mod drafts;
mod limits;
mod organizing;
mod reading;
mod rules;
mod sending;
mod server;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use catmail_core::test_support::{TestSecrets, add_synced_account, client_builder, local_account};
use catmail_core::{Flags, MailClient, MessageId};
use catmail_testkit::{FakeImap, FakeMailbox, ServerState};
use http::{Request, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{Access, McpServer, ServeOptions, Tier, TokenLimits, Tokens};

struct Fixture {
    fake: FakeImap,
    _dir: tempfile::TempDir,
    client: MailClient,
    tokens: Tokens,
    secret: String,
    server: McpServer,
}

impl Fixture {
    /// Creates a fixture for `alice@example.com` (INBOX with `"one"` and `"two"`, Archive,
    /// and Trash) with a full-access `SendUnasked` token.
    async fn new(options: ServeOptions) -> Self {
        let mut state = ServerState::new("alice", "pw");
        state.inbox().append_simple("one");
        state.inbox().append_simple("two");
        state.mailboxes.push(FakeMailbox::new("Archive"));
        state
            .mailboxes
            .push(FakeMailbox::new("Trash").with_attribute("\\Trash"));
        Self::with_state(state, options).await
    }

    async fn with_state(state: ServerState, options: ServeOptions) -> Self {
        let fake = FakeImap::start(state).await;
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(TestSecrets::default());
        let client = client_builder(&dir.path().join("data"), secrets)
            .open()
            .unwrap();
        add_account(&client, &fake, "alice").await;
        let tokens = Tokens::new(dir.path().join("config"));
        let every_tool = Access {
            tier: Tier::SendUnasked,
            accounts: None,
        };
        let secret = tokens.add("test", every_tool).unwrap().secret;
        let options = ServeOptions {
            addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            ..options
        };
        let server = McpServer::start(client.clone(), tokens.clone(), options)
            .await
            .unwrap();
        Self {
            fake,
            _dir: dir,
            client,
            tokens,
            secret,
            server,
        }
    }

    fn auth(&self) -> String {
        format!("Bearer {}", self.secret)
    }

    async fn post(&self, body: Value) -> (StatusCode, String) {
        self.post_as(&self.secret, body).await
    }

    async fn post_as(&self, secret: &str, body: Value) -> (StatusCode, String) {
        self.post_with(secret, &[], body).await
    }

    async fn post_with(
        &self,
        secret: &str,
        headers: &[(&str, &str)],
        body: Value,
    ) -> (StatusCode, String) {
        let auth = format!("Bearer {secret}");
        let mut all = vec![("authorization", auth.as_str())];
        all.extend_from_slice(headers);
        send(self.server.local_addr(), "/mcp", &all, body).await
    }

    /// Calls `tool` with `arguments`, asserting it succeeds and returning
    /// `structuredContent`.
    async fn call(&self, tool: &str, arguments: Value) -> Value {
        self.call_as(&self.secret, tool, arguments).await
    }

    async fn call_as(&self, secret: &str, tool: &str, arguments: Value) -> Value {
        let result = self.call_result_as(secret, tool, arguments).await;
        assert_eq!(result["isError"], json!(false), "{tool}: {result}");
        result["structuredContent"].clone()
    }

    async fn call_result(&self, tool: &str, arguments: Value) -> Value {
        self.call_result_as(&self.secret, tool, arguments).await
    }

    /// Calls `tool` with `arguments`, returning the JSON-RPC `result` or `error` object.
    async fn call_result_as(&self, secret: &str, tool: &str, arguments: Value) -> Value {
        let (status, body) = self
            .post_as(
                secret,
                json!({
                    "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": {"name": tool, "arguments": arguments},
                }),
            )
            .await;
        result_of(status, &body)
    }

    async fn tool_names(&self, secret: &str) -> Vec<String> {
        let (status, body) = self
            .post_as(
                secret,
                json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let reply: Value = serde_json::from_str(&body).unwrap();
        reply["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect()
    }

    fn token(&self, name: &str, access: Access) -> String {
        self.tokens.add(name, access).unwrap().secret
    }

    /// Returns message IDs from `list_messages` for `folder` (`None` for all INBOXes),
    /// newest first.
    async fn ids(&self, folder: Option<i64>) -> Vec<i64> {
        message_ids(&self.call("list_messages", json!({"folder": folder})).await)
    }

    async fn folder(&self, account: i64, name: &str) -> i64 {
        let folders = self.call("list_folders", json!({"account": account})).await;
        folders["folders"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == name)
            .unwrap_or_else(|| panic!("no folder {name}: {folders}"))["id"]
            .as_i64()
            .unwrap()
    }
}

/// Extracts message IDs from a `list_messages` or `search` response.
fn message_ids(listed: &Value) -> Vec<i64> {
    listed["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_i64().unwrap())
        .collect()
}

/// Unwraps a 200 OK JSON-RPC response into its `result` or `error` object.
fn result_of(status: StatusCode, body: &str) -> Value {
    assert_eq!(status, StatusCode::OK, "{body}");
    let reply: Value = serde_json::from_str(body).unwrap();
    if reply.get("error").is_some() {
        return reply["error"].clone();
    }
    reply["result"].clone()
}

/// Adds and syncs `<user>@example.com` against `fake` with password `"pw"`.
async fn add_account(client: &MailClient, fake: &FakeImap, user: &str) -> i64 {
    let mut new = local_account(user, fake.port(), fake.port());
    new.display_name = (user == "alice").then(|| "Alice".into());
    add_synced_account(client, new, "pw").await.0
}

/// Sends a single HTTP/1.1 POST to `addr` (defaulting `Host` to `localhost`).
async fn send(
    addr: SocketAddr,
    path: &str,
    headers: &[(&str, &str)],
    body: Value,
) -> (StatusCode, String) {
    try_send(addr, path, headers, body).await.unwrap()
}

/// Like [`send`], but returns transport errors when the server closes an early-rejected
/// connection mid-body.
async fn try_send(
    addr: SocketAddr,
    path: &str,
    headers: &[(&str, &str)],
    body: Value,
) -> Result<(StatusCode, String), hyper::Error> {
    let mut all = vec![
        ("content-type", "application/json"),
        ("accept", "application/json, text/event-stream"),
    ];
    all.extend_from_slice(headers);
    let body = body.to_string().into_bytes();
    send_bytes(addr, http::Method::POST, path, &all, body).await
}

/// Sends a single HTTP/1.1 request of `method` and raw `body` to `addr` (mirroring
/// `curl -T` upload requests).
async fn send_bytes(
    addr: SocketAddr,
    method: http::Method,
    path: &str,
    headers: &[(&str, &str)],
    body: Vec<u8>,
) -> Result<(StatusCode, String), hyper::Error> {
    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    send_on(stream, addr, method, path, headers, body).await
}

/// Sends [`send_bytes`] over an already-connected `stream`.
async fn send_on(
    stream: tokio::net::TcpStream,
    addr: SocketAddr,
    method: http::Method,
    path: &str,
    headers: &[(&str, &str)],
    body: Vec<u8>,
) -> Result<(StatusCode, String), hyper::Error> {
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    tokio::spawn(connection);
    let mut request = Request::builder().method(method).uri(path);
    if !headers.iter().any(|(name, _)| *name == "host") {
        request = request.header(header::HOST, format!("localhost:{}", addr.port()));
    }
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let request = request.body(Full::new(Bytes::from(body))).unwrap();
    let response = sender.send_request(request).await?;
    let status = response.status();
    let body = response.into_body().collect().await?.to_bytes();
    Ok((status, String::from_utf8_lossy(&body).into_owned()))
}

/// Opens a request expecting `100 Continue` and returns once hyper has started reading
/// the body.
async fn awaiting_body(addr: SocketAddr, head: &str) -> tokio::net::TcpStream {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream.write_all(head.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    while !answer.windows(3).any(|w| w == b"100") {
        let mut chunk = [0; 256];
        let n = stream.read(&mut chunk).await.unwrap();
        assert!(
            n > 0,
            "closed instead of continuing: {}",
            String::from_utf8_lossy(&answer)
        );
        answer.extend_from_slice(&chunk[..n]);
    }
    stream
}

fn is_reset(e: &hyper::Error) -> bool {
    std::error::Error::source(e)
        .and_then(|source| source.downcast_ref::<std::io::Error>())
        .is_some_and(|io| {
            matches!(
                io.kind(),
                std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::BrokenPipe
                    // Windows error code for a connection reset during write (WSAECONNABORTED).
                    | std::io::ErrorKind::ConnectionAborted
            )
        })
}

fn initialize() -> Value {
    json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"},
        },
    })
}

/// Checks whether the server at `addr` accepts `secret` (checking the token rather than
/// bare TCP reachability, which can collide with reused ports or Linux loopback
/// self-connect).
async fn answers(addr: SocketAddr, secret: &str) -> bool {
    let Ok(stream) = tokio::net::TcpStream::connect(addr).await else {
        return false;
    };
    let auth = format!("Bearer {secret}");
    let headers = [
        ("authorization", auth.as_str()),
        ("content-type", "application/json"),
        ("accept", "application/json, text/event-stream"),
    ];
    let body = initialize().to_string().into_bytes();
    let sent = send_on(stream, addr, http::Method::POST, "/mcp", &headers, body);
    // A non-accepting listener stalls requests indefinitely.
    matches!(
        tokio::time::timeout(Duration::from_secs(10), sent).await,
        Ok(Ok((StatusCode::OK, _)))
    )
}

/// Polls until connecting to `addr` fails, confirming the listener has closed.
async fn stopped_listening(addr: SocketAddr) {
    let refused = async {
        while tokio::net::TcpStream::connect(addr).await.is_ok() {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), refused)
        .await
        .expect("the server kept listening");
}

/// Builds a server state with a single INBOX message from Mallory containing text and
/// binary attachments.
fn with_attachments() -> ServerState {
    let mut state = ServerState::new("alice", "pw");
    let raw = "From: Mallory <m@example.com>\r\nTo: Alice <alice@example.com>\r\n\
               Subject: notes\r\nDate: Sat, 17 Oct 2026 10:00:00 +0800\r\n\
               Message-ID: <notes@example.com>\r\nMIME-Version: 1.0\r\n\
               Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
               --b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nSee the notes.\r\n\
               --b\r\nContent-Type: text/plain; name=\"notes.txt\"\r\n\
               Content-Disposition: attachment; filename=\"notes.txt\"\r\n\r\nline one\r\n\
               --b\r\nContent-Type: application/octet-stream; name=\"data.bin\"\r\n\
               Content-Disposition: attachment; filename=\"data.bin\"\r\n\
               Content-Transfer-Encoding: base64\r\n\r\nAAEC\r\n--b--\r\n";
    state.inbox().append(raw.as_bytes(), &[]);
    state
        .mailboxes
        .push(FakeMailbox::new("Drafts").with_attribute("\\Drafts"));
    state
}
