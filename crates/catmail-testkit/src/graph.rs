//! A fake Microsoft Graph with the two answers catmail reads (docs/architecture/oauth.md):
//! v1.0 `/me` with a work or school account's addresses, and beta `/me/profile/emails`
//! with a personal account's aliases. It takes one access token.

use std::sync::{Arc, Mutex, MutexGuard};

use crate::http::{FakeHttp, Reply, Request, response};
use crate::tls::lock;

/// What the fake has to say; tests change it through [`FakeGraph::state`].
#[derive(Debug, Default)]
pub struct GraphState {
    /// `/me`'s `mail`.
    pub mail: Option<String>,
    /// `/me`'s `proxyAddresses`, `SMTP:` before the primary.
    pub proxy_addresses: Vec<String>,
    /// The addresses `/me/profile/emails` lists.
    pub profile_emails: Vec<String>,
    /// Answer every request with this status instead.
    pub fail: Option<u16>,
    /// Each request's target, in order.
    pub requests: Vec<String>,
}

pub struct FakeGraph {
    state: Arc<Mutex<GraphState>>,
    server: FakeHttp,
}

impl FakeGraph {
    /// Takes `Bearer {token}` and nothing else.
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

    /// Graph's base address, as `https://graph.microsoft.com` is.
    pub fn url(&self) -> String {
        self.server.url("")
    }

    pub fn state(&self) -> MutexGuard<'_, GraphState> {
        lock(&self.state)
    }
}

impl GraphState {
    /// The status and body for `request`, which has to carry the header `authorization`.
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
