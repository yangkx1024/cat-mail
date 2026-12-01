//! The token endpoint (RFC 6749 §3.2): a code or a refresh token in, tokens out.

use std::time::Duration;

use base64::Engine as _;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::redirect::Policy;
use secrecy::zeroize::Zeroizing;
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::{Error, Registration, endpoint};
use crate::TlsConfig;
use crate::http::client_builder;

const TIMEOUT: Duration = Duration::from_secs(30);
/// A token answer is a few KiB; nothing stops a server from sending without end.
const MAX_ANSWER_BYTES: usize = 256 * 1024;

/// What a token endpoint handed out.
#[derive(Debug)]
pub struct Tokens {
    pub access_token: SecretString,
    /// Always on the first exchange, given the parameters each provider wants for one.
    /// On a refresh, only when the endpoint replaces it (Microsoft does each time,
    /// Google never): the old one is kept otherwise.
    pub refresh_token: Option<SecretString>,
    /// How long the access token lasts from when it arrived.
    pub expires_in: Option<Duration>,
    pub id_token: Option<IdToken>,
}

/// The claims of an OpenID Connect ID token, not checked against its signature: it came
/// straight from the token endpoint over TLS, which OpenID Connect Core §3.1.3.7 accepts
/// instead.
#[derive(Debug, Clone)]
pub struct IdToken {
    claims: Map<String, Value>,
}

impl IdToken {
    fn parse(jwt: &str) -> Result<Self, Error> {
        let malformed = || Error::Malformed("an ID token that isn't a JWT".into());
        let payload = jwt.split('.').nth(1).ok_or_else(malformed)?;
        let json = BASE64_URL_SAFE_NO_PAD
            .decode(payload.trim_end_matches('='))
            .map_err(|_| malformed())?;
        match serde_json::from_slice(&json) {
            Ok(Value::Object(claims)) => Ok(Self { claims }),
            _ => Err(malformed()),
        }
    }

    /// A claim whose value is a string: `preferred_username`, `email`, `name`, `tid`.
    pub fn claim(&self, name: &str) -> Option<&str> {
        self.claims.get(name)?.as_str()
    }
}

/// Talks to token endpoints. Cheap to clone; clones share the connections.
#[derive(Clone)]
pub struct TokenClient {
    http: reqwest::Client,
}

#[derive(Deserialize)]
struct Answer {
    access_token: Option<String>,
    refresh_token: Option<String>,
    /// Seconds; a number, though some servers write it as a string.
    expires_in: Option<Value>,
    id_token: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

impl TokenClient {
    pub fn new(tls: &TlsConfig) -> Result<Self, Error> {
        let http = client_builder(tls, TIMEOUT)
            // A token endpoint answers where it is asked; a redirect would carry the
            // grant somewhere else.
            .redirect(Policy::none())
            .build()
            .map_err(Error::Setup)?;
        Ok(Self { http })
    }

    /// New tokens for `refresh_token`. `scope` as for
    /// [`Authorization::exchange`](super::Authorization::exchange); with Microsoft it
    /// also picks which resource the access token is for.
    pub async fn refresh(
        &self,
        registration: &Registration,
        refresh_token: &SecretString,
        scope: Option<&str>,
    ) -> Result<Tokens, Error> {
        let grant = [
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token.expose_secret()),
        ];
        self.request(registration, &grant, scope).await
    }

    pub(super) async fn request(
        &self,
        registration: &Registration,
        grant: &[(&str, &str)],
        scope: Option<&str>,
    ) -> Result<Tokens, Error> {
        let url = endpoint(&registration.token_url)?;
        // Let go of before the first await: the serializer isn't `Send`.
        let form = {
            let mut form = url::form_urlencoded::Serializer::new(String::new());
            form.extend_pairs(grant)
                .append_pair("client_id", &registration.client_id);
            if let Some(secret) = &registration.client_secret {
                form.append_pair("client_secret", secret);
            }
            if let Some(scope) = scope {
                form.append_pair("scope", scope);
            }
            form.finish()
        };
        // The grant is in it, and goes to reqwest as it is: what reqwest does with it is
        // out of reach, as with what is written to a mail server's socket.
        let mut response = self
            .http
            .post(url)
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(ACCEPT, "application/json")
            .body(form)
            .send()
            .await
            .map_err(Error::Request)?;
        let status = response.status();
        // Sized up front, so that growing it leaves no copy of the tokens behind.
        let capacity = response.content_length().unwrap_or(4096) as usize;
        let mut bytes = Zeroizing::new(Vec::with_capacity(capacity.min(MAX_ANSWER_BYTES)));
        while let Some(chunk) = response.chunk().await.map_err(Error::Request)? {
            if bytes.len() + chunk.len() > MAX_ANSWER_BYTES {
                return Err(Error::Malformed("an answer too large to be tokens".into()));
            }
            bytes.extend_from_slice(&chunk);
        }
        let answer: Answer = match serde_json::from_slice(&bytes) {
            Ok(answer) => answer,
            Err(_) if !status.is_success() => return Err(Error::Status(status.as_u16())),
            Err(e) => return Err(Error::Malformed(e.to_string())),
        };
        if let Some(error) = answer.error {
            return Err(Error::Refused {
                status: status.as_u16(),
                error,
                description: answer.error_description,
            });
        }
        if !status.is_success() {
            return Err(Error::Status(status.as_u16()));
        }
        let access_token = answer
            .access_token
            .ok_or_else(|| Error::Malformed("no access token".into()))?;
        let expires_in = answer
            .expires_in
            .as_ref()
            .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))
            .map(Duration::from_secs);
        Ok(Tokens {
            access_token: access_token.into(),
            refresh_token: answer.refresh_token.map(SecretString::from),
            expires_in,
            id_token: answer.id_token.as_deref().map(IdToken::parse).transpose()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_claims_without_checking_the_signature() {
        let payload = BASE64_URL_SAFE_NO_PAD
            .encode(r#"{"preferred_username":"a@example.com","name":"A","exp":1}"#);
        let token = IdToken::parse(&format!("eyJhbGciOiJSUzI1NiJ9.{payload}.c2ln")).unwrap();
        assert_eq!(token.claim("preferred_username"), Some("a@example.com"));
        assert_eq!(token.claim("name"), Some("A"));
        assert_eq!(token.claim("exp"), None, "not a string");
        assert_eq!(token.claim("email"), None);
    }

    #[test]
    fn an_id_token_that_isnt_one() {
        for jwt in ["", "abc", "a.!!!.c", "a.WzFd.c"] {
            assert!(
                matches!(IdToken::parse(jwt), Err(Error::Malformed(_))),
                "{jwt}"
            );
        }
    }
}
