//! Fake OAuth 2.0 token endpoint (RFC 6749 §3.2) for a single registered client.
//!
//! Issues authorization codes and exchanges codes or refresh tokens for access tokens.
//! Validates the client ID, client secret, redirect URI, and PKCE verifier independently
//! of the client implementation so tests verify the client's requests too.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use base64::Engine as _;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use url::Url;

use crate::http::{FakeHttp, Reply, Request, response};
use crate::tls::lock;

/// Default ID token claims matching both providers: Google's `email`, Microsoft's
/// `preferred_username`, and the user's `name`.
pub const ID_CLAIMS: &str =
    r#"{"email":"alice@example.com","preferred_username":"alice@example.com","name":"Alice"}"#;

/// Configuration and recorded state for [`FakeTokenEndpoint`], accessed via
/// [`FakeTokenEndpoint::state`].
pub struct TokenState {
    /// Rotate refresh tokens on each refresh and invalidate the previous one (Microsoft behavior).
    /// When `false`, refresh responses omit `refresh_token` (Google behavior).
    pub rotate: bool,
    /// If set, respond to every token request with this HTTP status and JSON body.
    pub fail: Option<(u16, String)>,
    /// Fixed access token to issue on every request (typically matched to the fake mail servers).
    /// When `None`, the endpoint generates sequential tokens (`access-1`, `access-2`, ...).
    pub access_token: Option<String>,
    /// Hold every token response until [`FakeTokenEndpoint::release`] is called.
    /// Requests are still recorded in [`TokenState::requests`] as they arrive.
    pub held: bool,
    /// JSON claims embedded in issued ID tokens; defaults to `ID_CLAIMS`.
    pub id_claims: String,
    /// Parsed form parameters of every received token request, in arrival order.
    pub requests: Vec<Vec<(String, String)>>,
    client_id: String,
    /// Required in every request when set (Google); rejected if sent when `None`.
    client_secret: Option<String>,
    /// Maps each issued authorization code to `(code_challenge, redirect_uri)`.
    codes: HashMap<String, (String, String)>,
    refresh_tokens: HashSet<String>,
    issued: usize,
}

impl TokenState {
    /// Builds a JSON token response with a new access token and optional refresh and ID tokens.
    fn tokens(&mut self, refresh: bool, id_token: bool) -> String {
        self.issued += 1;
        let n = self.issued;
        let access = self
            .access_token
            .clone()
            .unwrap_or_else(|| format!("access-{n}"));
        let mut json =
            format!(r#"{{"token_type":"Bearer","access_token":"{access}","expires_in":3599"#);
        if refresh {
            let token = format!("refresh-{n}");
            json.push_str(&format!(r#","refresh_token":"{token}""#));
            self.refresh_tokens.insert(token);
        }
        if id_token {
            let claims = BASE64_URL_SAFE_NO_PAD.encode(&self.id_claims);
            json.push_str(&format!(r#","id_token":"eyJhbGciOiJub25lIn0.{claims}.""#));
        }
        json.push('}');
        json
    }

    /// Validates `form` and returns `(status_code, json_body)`.
    fn answer(&mut self, form: &[(String, String)]) -> (u16, String) {
        if let Some(fail) = &self.fail {
            return fail.clone();
        }
        let get = |key: &str| form_value(form, key);
        let refuse = |status: u16, error: &str| (status, format!(r#"{{"error":"{error}"}}"#));
        if get("client_id") != Some(&self.client_id)
            || get("client_secret") != self.client_secret.as_deref()
        {
            return refuse(401, "invalid_client");
        }
        match get("grant_type") {
            Some("authorization_code") => {
                let Some((challenge, redirect)) = get("code").and_then(|c| self.codes.remove(c))
                else {
                    return refuse(400, "invalid_grant");
                };
                let verifier = get("code_verifier").unwrap_or_default();
                let verified = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(verifier)) == challenge;
                if !verified || get("redirect_uri") != Some(&redirect) {
                    return refuse(400, "invalid_grant");
                }
                (200, self.tokens(true, true))
            }
            Some("refresh_token") => {
                let token = get("refresh_token").unwrap_or_default();
                if !self.refresh_tokens.contains(token) {
                    return refuse(400, "invalid_grant");
                }
                if self.rotate {
                    self.refresh_tokens.remove(token);
                }
                (200, self.tokens(self.rotate, false))
            }
            _ => refuse(400, "unsupported_grant_type"),
        }
    }
}

/// In-process OAuth token endpoint on `127.0.0.1`, running on the Tokio runtime that starts it.
pub struct FakeTokenEndpoint {
    url: String,
    state: Arc<Mutex<TokenState>>,
    /// Underlying HTTP server; kept alive for the lifetime of the endpoint.
    server: FakeHttp,
}

impl FakeTokenEndpoint {
    pub async fn start(client_id: &str, client_secret: Option<&str>) -> Self {
        let state = Arc::new(Mutex::new(TokenState {
            rotate: false,
            fail: None,
            access_token: None,
            held: false,
            id_claims: ID_CLAIMS.into(),
            requests: Vec::new(),
            client_id: client_id.to_owned(),
            client_secret: client_secret.map(str::to_owned),
            codes: HashMap::new(),
            refresh_tokens: HashSet::new(),
            issued: 0,
        }));
        let answering = state.clone();
        let server = FakeHttp::serve(move |request: &Request| {
            let form: Vec<(String, String)> = url::form_urlencoded::parse(&request.body)
                .into_owned()
                .collect();
            let mut state = lock(&answering);
            let (status, json) = state.answer(&form);
            state.requests.push(form);
            let status = format!("{status} {}", if status == 200 { "OK" } else { "Error" });
            let response = response(
                &status,
                &["Content-Type: application/json"],
                json.as_bytes(),
            );
            if state.held {
                Reply::Held(response)
            } else {
                Reply::Send(response)
            }
        })
        .await;
        Self {
            url: server.url("/token"),
            state,
            server,
        }
    }

    /// Returns the token endpoint URL.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Simulates user consent for `authorize_url` and returns the redirect URL with a fresh code.
    ///
    /// Records the PKCE challenge and redirect URI so the token request can verify them.
    pub fn approve(&self, authorize_url: &str) -> String {
        let get = |key: &str| query_value(authorize_url, key);
        assert_eq!(get("code_challenge_method"), "S256");
        let mut state = lock(&self.state);
        state.issued += 1;
        let code = format!("code-{}", state.issued);
        state
            .codes
            .insert(code.clone(), (get("code_challenge"), get("redirect_uri")));
        redirect(authorize_url, &[("code", &code)])
    }

    /// Approves `authorize_url` and sends a GET request to the resulting redirect URL,
    /// asserting a `200` HTTP response.
    pub async fn approve_in_the_browser(&self, authorize_url: &str) {
        let page = browse(&self.approve(authorize_url)).await;
        assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    }

    /// Simulates an authorization error redirect for `authorize_url` (for example, `access_denied`).
    pub fn decline(&self, authorize_url: &str, error: &str) -> String {
        redirect(authorize_url, &[("error", error)])
    }

    /// Releases all responses held by [`TokenState::held`] and answers future requests immediately.
    pub fn release(&self) {
        self.server.release();
    }

    pub fn state(&self) -> MutexGuard<'_, TokenState> {
        lock(&self.state)
    }
}

/// Sends an HTTP GET request to `url` on `127.0.0.1` and returns the raw HTTP response.
///
/// Used to simulate the browser following a redirect returned by [`FakeTokenEndpoint::approve`].
pub async fn browse(url: &str) -> String {
    let url = Url::parse(url).unwrap();
    let port = url.port().unwrap();
    let mut target = url.path().to_owned();
    if let Some(query) = url.query() {
        target = format!("{target}?{query}");
    }
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let request = format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    answer
}

/// Returns the value of `key` in a parsed token-request form.
pub fn form_value<'a>(form: &'a [(String, String)], key: &str) -> Option<&'a str> {
    form.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// Extracts the value of query parameter `key` from `url`, panicking if missing.
fn query_value(url: &str, key: &str) -> String {
    Url::parse(url)
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
        .unwrap_or_else(|| panic!("no {key} in {url}"))
}

/// Builds the redirect URL from `authorize_url`'s `redirect_uri` with `pairs` and `state`.
fn redirect(authorize_url: &str, pairs: &[(&str, &str)]) -> String {
    let mut back = Url::parse(&query_value(authorize_url, "redirect_uri")).unwrap();
    back.query_pairs_mut()
        .extend_pairs(pairs)
        .append_pair("state", &query_value(authorize_url, "state"));
    back.into()
}
