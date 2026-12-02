//! A fake OAuth token endpoint (RFC 6749 §3.2) for one registered client. It hands out
//! codes as the authorization page would, then trades them and refresh tokens for
//! tokens, checking what a real one checks: the client, its secret, the redirect and
//! the PKCE verifier. What it checks against is written out here, not taken from the
//! client, so a test checks the client's side too.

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

/// The ID token's claims: the login name as both providers put it (Google's `email`,
/// Microsoft's `preferred_username`), and the user's name.
pub const ID_CLAIMS: &str =
    r#"{"email":"alice@example.com","preferred_username":"alice@example.com","name":"Alice"}"#;

/// What the endpoint knows and how it behaves; tests change it through
/// [`FakeTokenEndpoint::state`].
pub struct TokenState {
    /// Hand out a new refresh token on each refresh, and stop taking the old one, as
    /// Microsoft does. Otherwise a refresh gives none, as Google's does.
    pub rotate: bool,
    /// Answer every request with this status and body instead.
    pub fail: Option<(u16, String)>,
    /// Hand out this access token rather than a new one each time: the one the fake
    /// mail servers take.
    pub access_token: Option<String>,
    /// Hold each answer until [`FakeTokenEndpoint::release`]; the request is recorded
    /// as it arrives.
    pub held: bool,
    /// The ID token's claims, as JSON: `ID_CLAIMS` unless a test says otherwise.
    pub id_claims: String,
    /// Each request's form, in order.
    pub requests: Vec<Vec<(String, String)>>,
    client_id: String,
    /// Wanted with every request when set (Google's clients); refused when not.
    client_secret: Option<String>,
    /// Code → (the challenge, the redirect it was asked with).
    codes: HashMap<String, (String, String)>,
    refresh_tokens: HashSet<String>,
    issued: usize,
}

impl TokenState {
    /// A token answer: a new access token, and a new refresh token and an ID token
    /// when asked for.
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

    /// The status and body for a request with `form`.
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

/// A token endpoint on 127.0.0.1. Runs on the tokio runtime it is started on.
pub struct FakeTokenEndpoint {
    url: String,
    state: Arc<Mutex<TokenState>>,
    /// Kept for as long as the endpoint answers.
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

    /// The token endpoint's address.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Where the authorization page would send the browser for a sign-in that opened
    /// `authorize_url`, the user having agreed: its redirect, with a new code for its
    /// challenge and its state.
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

    /// The user agrees on the authorization page that `authorize_url` opened, and the
    /// browser goes back to the redirect ([`approve`](Self::approve)), which answers with
    /// a page.
    pub async fn approve_in_the_browser(&self, authorize_url: &str) {
        let page = browse(&self.approve(authorize_url)).await;
        assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    }

    /// Where the authorization page would send the browser for a sign-in that opened
    /// `authorize_url`, having ended it with `error` (`access_denied`: the user said no).
    pub fn decline(&self, authorize_url: &str, error: &str) -> String {
        redirect(authorize_url, &[("error", error)])
    }

    /// Answers what [`TokenState::held`] held, and from then on at once.
    pub fn release(&self) {
        self.server.release();
    }

    pub fn state(&self) -> MutexGuard<'_, TokenState> {
        lock(&self.state)
    }
}

/// What a browser gets for a GET of `url`, an address on 127.0.0.1: where the
/// authorization page sent it back to ([`FakeTokenEndpoint::approve`]), say.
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

/// The value of `key` in a form, as the token endpoint got it.
pub fn form_value<'a>(form: &'a [(String, String)], key: &str) -> Option<&'a str> {
    form.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// The value of `key` in the query of `url`, which must have it.
fn query_value(url: &str, key: &str) -> String {
    Url::parse(url)
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
        .unwrap_or_else(|| panic!("no {key} in {url}"))
}

/// The redirect `authorize_url` asked for, with `pairs` and its state.
fn redirect(authorize_url: &str, pairs: &[(&str, &str)]) -> String {
    let mut back = Url::parse(&query_value(authorize_url, "redirect_uri")).unwrap();
    back.query_pairs_mut()
        .extend_pairs(pairs)
        .append_pair("state", &query_value(authorize_url, "state"));
    back.into()
}
