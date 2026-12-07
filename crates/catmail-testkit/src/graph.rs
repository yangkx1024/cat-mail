//! Fake Microsoft Graph server implementing the two endpoints catmail reads
//! (see `docs/architecture/oauth.md`).
//!
//! Serves v1.0 `/me` for work or school account addresses and beta `/me/profile/emails`
//! for personal account aliases, accepting a single configured access token.

use std::sync::{Arc, Mutex, MutexGuard};

use crate::http::{FakeHttp, Reply, Request, response};
use crate::tls::lock;

/// Mutable state for [`FakeGraph`]; tests inspect and update it via [`FakeGraph::state`].
#[derive(Debug, Default)]
pub struct GraphState {
    /// The `mail` field returned by `/me`.
    pub mail: Option<String>,
    /// The `proxyAddresses` list returned by `/me`, with `SMTP:` marking the primary address.
    pub proxy_addresses: Vec<String>,
    /// Email addresses returned by `/me/profile/emails`.
    pub profile_emails: Vec<String>,
    /// If set, respond to every request with this HTTP status code.
    pub fail: Option<u16>,
    /// Request target paths received, in arrival order.
    pub requests: Vec<String>,
}

pub struct FakeGraph {
    state: Arc<Mutex<GraphState>>,
    server: FakeHttp,
}

impl FakeGraph {
    /// Starts the server, accepting only `Bearer {token}` for authorization.
    pub async fn start(token: &str) -> Self {
        let state = Arc::new(Mutex::new(GraphState::default()));
        let (answering, wanted) = (state.clone(), format!("authorization: bearer {token}"));
        let server = FakeHttp::serve(move |request| {
            let (status, body) = lock(&answering).answer(request, &wanted);
            Reply::Send(response(
                &format!("{status} Answer"),
                &["Content-Type: application/json"],
                body.as_bytes(),
            ))
        })
        .await;
        Self { state, server }
    }

    /// Returns the base URL of the fake Graph server (analogous to `https://graph.microsoft.com`).
    pub fn url(&self) -> String {
        self.server.url("")
    }

    pub fn state(&self) -> MutexGuard<'_, GraphState> {
        lock(&self.state)
    }
}

impl GraphState {
    /// Computes the HTTP status and JSON body for `request`, requiring the `authorization` header.
    fn answer(&mut self, request: &Request, authorization: &str) -> (u16, String) {
        self.requests.push(request.path.clone());
        let authorized = request
            .head
            .lines()
            .any(|line| line.eq_ignore_ascii_case(authorization));
        if let Some(status) = self.fail {
            return (status, String::new());
        }
        match request.path.as_str() {
            _ if !authorized => (401, String::new()),
            "/v1.0/me?$select=mail,proxyAddresses" => (200, self.me()),
            "/beta/me/profile/emails" => (200, self.profile()),
            _ => (404, String::new()),
        }
    }

    fn me(&self) -> String {
        let mail = self
            .mail
            .as_deref()
            .map_or("null".to_owned(), |mail| format!("\"{mail}\""));
        format!(
            r#"{{"@odata.context":"me","mail":{mail},"proxyAddresses":[{}]}}"#,
            quoted(&self.proxy_addresses)
        )
    }

    fn profile(&self) -> String {
        let emails: Vec<String> = self
            .profile_emails
            .iter()
            .enumerate()
            .map(|(i, address)| {
                format!(r#"{{"id":"{i}","address":"{address}","type":"personal"}}"#)
            })
            .collect();
        format!(r#"{{"value":[{}]}}"#, emails.join(","))
    }
}

fn quoted(values: &[String]) -> String {
    let quoted: Vec<String> = values.iter().map(|v| format!("\"{v}\"")).collect();
    quoted.join(",")
}
