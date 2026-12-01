//! Microsoft Graph, read only for the addresses a Microsoft account can send as
//! (docs/architecture/oauth.md): v1.0 `/me` for a work or school account, beta
//! `/me/profile/emails` for a personal one. Each wants an access token for Graph
//! (`User.Read`), not the one IMAP and SMTP take.

use std::time::Duration;

use reqwest::header::{ACCEPT, AUTHORIZATION};
use reqwest::redirect::Policy;
use reqwest::{StatusCode, Url};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::TlsConfig;
use crate::http::{client_builder, read_capped, web_url};

const TIMEOUT: Duration = Duration::from_secs(20);
/// A profile is a few KiB; nothing stops a server from sending without end.
const MAX_ANSWER_BYTES: usize = 256 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Request(#[source] reqwest::Error),

    #[error("Microsoft Graph answered {0}")]
    Status(u16),

    #[error("couldn't read Microsoft Graph's answer: {0}")]
    Malformed(String),

    #[error("not a web address: {0}")]
    Endpoint(String),

    #[error("couldn't set up the HTTP client: {0}")]
    Setup(#[source] reqwest::Error),
}

/// The work or school account's mail addresses, as `/me` has them.
#[derive(Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Me {
    /// Its address.
    pub mail: Option<String>,
    /// Exchange's addresses for it, as written there: `SMTP:` before the primary,
    /// `smtp:` before the others, and other kinds (`X500:`, `SIP:`) besides.
    #[serde(default)]
    pub proxy_addresses: Vec<String>,
}

/// Reads Graph at `base` (`https://graph.microsoft.com`, or a fake one in tests).
pub struct Graph {
    http: reqwest::Client,
    base: Url,
}

impl Graph {
    pub fn new(tls: &TlsConfig, base: &str) -> Result<Self, Error> {
        let base = web_url(base).ok_or_else(|| Error::Endpoint(base.to_owned()))?;
        let http = client_builder(tls, TIMEOUT)
            // The token goes where it is asked to.
            .redirect(Policy::none())
            .build()
            .map_err(Error::Setup)?;
        Ok(Self { http, base })
    }

    /// The account's address and Exchange's addresses for it. A personal account's
    /// `/me` has neither.
    pub async fn me(&self, token: &SecretString) -> Result<Me, Error> {
        self.get("v1.0/me?$select=mail,proxyAddresses", token).await
    }

    /// A personal account's addresses, every alias, none marked the primary. Graph's
    /// beta, which may change: the only place a personal account's aliases are.
    pub async fn profile_emails(&self, token: &SecretString) -> Result<Vec<String>, Error> {
        #[derive(Deserialize)]
        struct Answer {
            value: Vec<Email>,
        }
        #[derive(Deserialize)]
        struct Email {
            address: Option<String>,
        }
        let answer: Answer = self.get("beta/me/profile/emails", token).await?;
        Ok(answer.value.into_iter().filter_map(|e| e.address).collect())
    }

    async fn get<T: DeserializeOwned>(&self, path: &str, token: &SecretString) -> Result<T, Error> {
        let url = self
            .base
            .join(path)
            .map_err(|_| Error::Endpoint(format!("{}{path}", self.base)))?;
        let mut response = self
            .http
            .get(url)
            .header(AUTHORIZATION, format!("Bearer {}", token.expose_secret()))
            .header(ACCEPT, "application/json")
            .send()
            .await
            .map_err(Error::Request)?;
        let status = response.status();
        if status != StatusCode::OK {
            return Err(Error::Status(status.as_u16()));
        }
        let mut bytes = Vec::new();
        if !read_capped(&mut response, &mut bytes, MAX_ANSWER_BYTES)
            .await
            .map_err(Error::Request)?
        {
            return Err(Error::Malformed("an answer too large".into()));
        }
        serde_json::from_slice(&bytes).map_err(|e| Error::Malformed(e.to_string()))
    }
}
