//! Native-app OAuth 2.0 sign-in (RFC 6749, RFC 8252) using Authorization Code with PKCE (RFC
//! 7636). Supports loopback redirects on `127.0.0.1` ([`Loopback`]) or manual redirect URL paste,
//! plus token exchange and refresh via [`TokenClient`]. Provider-agnostic: callers supply
//! endpoints, client IDs, and parameters.

use base64::Engine as _;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use catmail_types::ErrorKind;
use reqwest::Url;

use crate::http::web_url;
use secrecy::{ExposeSecret, SecretString};
use sha2::{Digest as _, Sha256};

mod loopback;
mod token;

pub use loopback::Loopback;
pub use token::{IdToken, TokenClient, Tokens};

/// OAuth 2.0 client registration for a provider.
#[derive(Debug, Clone)]
pub struct Registration {
    pub authorize_url: String,
    pub token_url: String,
    pub client_id: String,
    /// Optional client secret; Google desktop clients require it on every token request even
    /// though native apps cannot keep it confidential (RFC 8252 §8.5).
    pub client_secret: Option<String>,
}

/// In-progress authorization request holding the browser URL and validation parameters.
pub struct Authorization {
    registration: Registration,
    url: String,
    redirect_uri: String,
    state: String,
    verifier: SecretString,
}

impl Authorization {
    /// Starts an authorization request at `registration` for `scope` and `redirect_uri`.
    ///
    /// Appends provider-specific query `params` (such as Google's `access_type`, `prompt`, or
    /// `login_hint`) after the standard PKCE parameters.
    pub fn new(
        registration: &Registration,
        redirect_uri: &str,
        scope: &str,
        params: &[(&str, &str)],
    ) -> Result<Self, Error> {
        let verifier = random_token();
        let state = random_token();
        let mut url = endpoint(&registration.authorize_url)?;
        url.query_pairs_mut()
            .append_pair("client_id", &registration.client_id)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("scope", scope)
            .append_pair("state", &state)
            .append_pair("code_challenge", &challenge(&verifier))
            .append_pair("code_challenge_method", "S256")
            .extend_pairs(params);
        Ok(Self {
            registration: registration.clone(),
            url: url.into(),
            redirect_uri: redirect_uri.to_owned(),
            state,
            verifier: verifier.into(),
        })
    }

    /// Returns the authorization URL to open in the user's browser.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Extracts the authorization code from the `redirected` URL (received via loopback or pasted
    /// by the user). Rejects URLs whose `state` parameter does not match this request.
    pub fn code_from(&self, redirected: &str) -> Result<String, Error> {
        let url = Url::parse(redirected.trim()).map_err(|_| Error::NotTheAnswer)?;
        let (mut code, mut state, mut error, mut description) = (None, None, None, None);
        for (key, value) in url.query_pairs() {
            let slot = match &*key {
                "code" => &mut code,
                "state" => &mut state,
                "error" => &mut error,
                "error_description" => &mut description,
                _ => continue,
            };
            *slot = Some(value.into_owned());
        }
        if state.as_deref() != Some(self.state.as_str()) {
            return Err(Error::NotTheAnswer);
        }
        if let Some(error) = error {
            return Err(Error::Declined { error, description });
        }
        code.filter(|code| !code.is_empty())
            .ok_or(Error::NotTheAnswer)
    }

    /// Exchanges `code` (from [`code_from`](Self::code_from)) for tokens.
    ///
    /// Callers pass `scope` when the provider requires re-specifying the target resource
    /// (Microsoft issues tokens per resource even when the user consented to multiple scopes).
    pub async fn exchange(
        &self,
        client: &TokenClient,
        code: &str,
        scope: Option<&str>,
    ) -> Result<Tokens, Error> {
        let grant = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", &self.redirect_uri),
            ("code_verifier", self.verifier.expose_secret()),
        ];
        client.request(&self.registration, &grant, scope).await
    }
}

/// Generates 32 random base64url bytes for the PKCE verifier (RFC 7636 §4.1) and unguessable
/// `state`.
fn random_token() -> String {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).expect("the system's random numbers");
    BASE64_URL_SAFE_NO_PAD.encode(bytes)
}

/// Computes the `S256` PKCE code challenge for `verifier` (RFC 7636 §4.2).
fn challenge(verifier: &str) -> String {
    BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn endpoint(url: &str) -> Result<Url, Error> {
    web_url(url).ok_or_else(|| Error::Endpoint(url.to_owned()))
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Request(#[source] reqwest::Error),

    /// Token endpoint returned an HTTP error without an OAuth JSON error payload.
    #[error("the token endpoint answered {0}")]
    Status(u16),

    /// Token endpoint returned an OAuth error (RFC 6749 §5.2) with its HTTP status.
    #[error("the token endpoint refused: {}", describe(error, description))]
    Refused {
        status: u16,
        error: String,
        description: Option<String>,
    },

    /// Browser redirect carried an authorization error (e.g., `access_denied`) instead of a code.
    #[error("sign-in didn't finish: {}", describe(error, description))]
    Declined {
        error: String,
        description: Option<String>,
    },

    /// Redirect URL did not belong to this sign-in (missing or mismatched `state`, or missing
    /// `code`).
    #[error("that isn't the address the browser was sent back to")]
    NotTheAnswer,

    #[error("couldn't read the token endpoint's answer: {0}")]
    Malformed(String),

    #[error("couldn't wait for the browser: {0}")]
    Listen(#[source] std::io::Error),

    #[error("not a web address: {0}")]
    Endpoint(String),

    #[error("couldn't set up the HTTP client: {0}")]
    Setup(#[source] reqwest::Error),
}

fn describe(error: &str, description: &Option<String>) -> String {
    match description {
        Some(description) => format!("{error}: {description}"),
        None => error.to_owned(),
    }
}

impl Error {
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::Request(_) => ErrorKind::Network,
            // Map 5xx server errors (including OAuth `server_error`) to Network as transient failures.
            Self::Status(status) | Self::Refused { status, .. } if *status >= 500 => {
                ErrorKind::Network
            }
            Self::Refused { error, .. } => match error.as_str() {
                "temporarily_unavailable" => ErrorKind::Network,
                // Revoked/expired grant or policy requiring interactive login: user must sign in again.
                "invalid_grant"
                | "interaction_required"
                | "login_required"
                | "consent_required" => ErrorKind::Auth,
                // Client configuration is invalid; user action cannot fix it.
                "invalid_client" | "unauthorized_client" => ErrorKind::Internal,
                _ => ErrorKind::Refused,
            },
            Self::Status(_) | Self::Declined { .. } | Self::Malformed(_) => ErrorKind::Refused,
            Self::NotTheAnswer => ErrorKind::Invalid,
            Self::Listen(_) | Self::Endpoint(_) | Self::Setup(_) => ErrorKind::Internal,
        }
    }

    /// Returns `true` if the user must sign in again (all `ErrorKind::Auth` errors from this
    /// module).
    pub fn needs_sign_in(&self) -> bool {
        self.kind() == ErrorKind::Auth
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registration() -> Registration {
        Registration {
            authorize_url: "https://login.example.com/authorize?tenant=common".into(),
            token_url: "https://login.example.com/token".into(),
            client_id: "client 1".into(),
            client_secret: None,
        }
    }

    fn sign_in() -> Authorization {
        Authorization::new(
            &registration(),
            "http://127.0.0.1:4000/",
            "mail openid",
            &[],
        )
        .unwrap()
    }

    #[test]
    fn s256_challenge() {
        // RFC 7636, appendix B.
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn the_address_carries_the_request_and_the_challenge() {
        let sign_in = Authorization::new(
            &registration(),
            "http://127.0.0.1:4000/",
            "mail openid",
            &[
                ("access_type", "offline"),
                ("login_hint", "a+b@example.com"),
            ],
        )
        .unwrap();
        let url = Url::parse(sign_in.url()).unwrap();
        assert_eq!(url.path(), "/authorize");
        let pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
        let get = |key: &str| {
            pairs
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.as_str())
                .unwrap_or_else(|| panic!("no {key} in {pairs:?}"))
        };
        assert_eq!(get("tenant"), "common", "keeps the endpoint's own query");
        assert_eq!(get("client_id"), "client 1");
        assert_eq!(get("response_type"), "code");
        assert_eq!(get("redirect_uri"), "http://127.0.0.1:4000/");
        assert_eq!(get("scope"), "mail openid");
        assert_eq!(get("state"), sign_in.state);
        assert_eq!(get("code_challenge_method"), "S256");
        assert_eq!(
            get("code_challenge"),
            challenge(sign_in.verifier.expose_secret())
        );
        assert_eq!(get("access_type"), "offline");
        assert_eq!(get("login_hint"), "a+b@example.com");
        // 32 random bytes encode to 43 characters, the maximum PKCE entropy in RFC 7636.
        assert_eq!(sign_in.verifier.expose_secret().len(), 43);
        assert_ne!(sign_in.state, self::sign_in().state);
    }

    #[test]
    fn reads_the_code_from_where_the_browser_went() {
        let sign_in = sign_in();
        let state = sign_in.state.clone();
        let back = format!("  http://127.0.0.1:4000/?code=a%2Fb&state={state}&session_state=x\n");
        assert_eq!(sign_in.code_from(&back).unwrap(), "a/b");
    }

    #[test]
    fn what_isnt_the_answer() {
        let sign_in = sign_in();
        let state = sign_in.state.clone();
        for other in [
            "http://127.0.0.1:4000/?code=c&state=forged".to_owned(),
            "http://127.0.0.1:4000/?code=c".to_owned(),
            format!("http://127.0.0.1:4000/?state={state}"),
            format!("http://127.0.0.1:4000/?code=&state={state}"),
            "http://127.0.0.1:4000/favicon.ico".to_owned(),
            "code=c".to_owned(),
            // The authorization URL itself carries `state` but no `code`.
            sign_in.url().to_owned(),
        ] {
            assert!(
                matches!(sign_in.code_from(&other), Err(Error::NotTheAnswer)),
                "{other}"
            );
        }
        // Ignore errors unless `state` matches, because anyone can redirect the browser there.
        let forged = "http://127.0.0.1:4000/?error=access_denied&state=forged";
        assert!(matches!(
            sign_in.code_from(forged),
            Err(Error::NotTheAnswer)
        ));
    }

    #[test]
    fn a_refusal_in_the_browser() {
        let sign_in = sign_in();
        let back = format!(
            "http://127.0.0.1:4000/?error=access_denied&error_description=The+user+said+no&state={}",
            sign_in.state
        );
        let err = sign_in.code_from(&back).unwrap_err();
        assert_eq!(
            err.to_string(),
            "sign-in didn't finish: access_denied: The user said no"
        );
        assert_eq!(err.kind(), ErrorKind::Refused);
    }

    #[test]
    fn refusals_that_need_signing_in_again() {
        let refused = |error: &str| Error::Refused {
            status: 400,
            error: error.into(),
            description: None,
        };
        for error in ["invalid_grant", "interaction_required"] {
            assert!(refused(error).needs_sign_in(), "{error}");
            assert_eq!(refused(error).kind(), ErrorKind::Auth);
        }
        assert!(!refused("invalid_client").needs_sign_in());
        assert_eq!(refused("invalid_client").kind(), ErrorKind::Internal);
        assert_eq!(
            refused("temporarily_unavailable").kind(),
            ErrorKind::Network
        );
        assert_eq!(Error::Status(503).kind(), ErrorKind::Network);
        assert_eq!(Error::Status(404).kind(), ErrorKind::Refused);
    }

    #[test]
    fn only_web_endpoints() {
        let mut registration = registration();
        registration.authorize_url = "file:///etc/passwd".into();
        assert!(matches!(
            Authorization::new(&registration, "http://127.0.0.1:1/", "s", &[]),
            Err(Error::Endpoint(_))
        ));
    }
}
