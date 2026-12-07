//! Provider metadata and build-time client registrations for OAuth accounts (see
//! `docs/architecture/oauth.md`).
//!
//! [`Provider`] holds fixed protocol details, [`OAuthSetup`] holds endpoints and client
//! credentials, and [`tokens`] manages account access tokens. Interactive browser sign-in
//! lives in [`oauth`](crate::oauth).

use catmail_proto::oauth::Registration;
use catmail_types::{OAuthProvider, Security, ServerConfig};

pub(crate) mod tokens;

/// Public client ID registered with Microsoft Entra for work, school, and personal
/// accounts, redirecting to `http://127.0.0.1`.
const MICROSOFT_CLIENT_ID: &str = "98bc9f6f-9b7b-4e23-945b-fdaaa627f80b";
/// Desktop client ID registered with Google Cloud.
const GOOGLE_CLIENT_ID: &str =
    "884589850390-rbvf9amqrgnehpius9coq16nsbpfpias.apps.googleusercontent.com";

/// Requested scopes for IMAP/SMTP access, offline refresh tokens, and user identity claims.
macro_rules! microsoft_mail_scope {
    () => {
        "https://outlook.office.com/IMAP.AccessAsUser.All \
         https://outlook.office.com/SMTP.Send offline_access openid profile"
    };
}
/// Scope for reading the user's profile from Microsoft Graph to discover alias addresses
/// (`oauth::addresses`). Microsoft issues one token per resource, so this requires a
/// separate token request.
macro_rules! graph_scope {
    () => {
        "https://graph.microsoft.com/User.Read"
    };
}
const MICROSOFT_MAIL_SCOPE: &str = microsoft_mail_scope!();
pub(crate) const GRAPH_SCOPE: &str = graph_scope!();
/// Tenant ID (`tid` claim) used by Microsoft personal accounts.
pub(crate) const PERSONAL_TENANT: &str = "9188040d-6c67-4c5b-b112-36a304b66dad";
/// Combined scope string requested together on the authorization page.
const MICROSOFT_SCOPE: &str = concat!(microsoft_mail_scope!(), " ", graph_scope!());
const GOOGLE_SCOPE: &str = "https://mail.google.com/ openid email profile";

/// Fixed OAuth behavior for a provider that does not vary across builds or tests.
pub(crate) struct Provider {
    /// Scope requested on the authorization page.
    pub scope: &'static str,
    /// Scope sent on token refresh requests when required (Microsoft issues tokens per
    /// target service and requires specifying which one).
    pub token_scope: Option<&'static str>,
    /// Extra query parameters appended to the authorization URL.
    pub params: &'static [(&'static str, &'static str)],
    /// ID token claim containing the IMAP/SMTP login username.
    pub login_claim: &'static str,
    /// True if the provider's SMTP server saves sent mail automatically when sending with
    /// the account's own login (`Account::server_saves_sent`).
    pub saves_sent: bool,
}

impl Provider {
    pub fn of(provider: OAuthProvider) -> Self {
        match provider {
            OAuthProvider::Microsoft => Self {
                scope: MICROSOFT_SCOPE,
                token_scope: Some(MICROSOFT_MAIL_SCOPE),
                // Allow users signed in to multiple accounts to choose which one to add.
                params: &[("prompt", "select_account")],
                login_claim: "preferred_username",
                // Exchange Online saves sent mail automatically with a new Message-ID
                // (docs/architecture/oauth.md).
                saves_sent: true,
            },
            OAuthProvider::Google => Self {
                scope: GOOGLE_SCOPE,
                token_scope: None,
                // Request a refresh token on every sign-in; without `prompt=consent`,
                // repeat sign-ins omit it.
                params: &[("access_type", "offline"), ("prompt", "consent")],
                login_claim: "email",
                saves_sent: true,
            },
        }
    }
}

/// Provider endpoints, client registration, and mail server configuration. Built-in for
/// configured providers, or overridden with fake servers in tests via
/// `MailClientBuilder::oauth_setup`.
#[derive(Debug, Clone)]
pub struct OAuthSetup {
    pub registration: Registration,
    pub imap: ServerConfig,
    pub smtp: ServerConfig,
    /// Base URL for Microsoft Graph, used to discover send-as aliases on account setup
    /// (`oauth::addresses`). `None` when accounts sign in directly as their send address.
    pub graph: Option<String>,
}

impl OAuthSetup {
    /// Returns the built-in setup for `provider` if this build configures a client for it.
    pub(crate) fn built_in(provider: OAuthProvider) -> Option<Self> {
        let (client_id, client_secret) = client(provider)?;
        let server = |host: &str, port, security| ServerConfig {
            host: host.into(),
            port,
            security,
        };
        let (authorize_url, token_url, imap, smtp, graph) = match provider {
            OAuthProvider::Microsoft => (
                "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
                "https://login.microsoftonline.com/common/oauth2/v2.0/token",
                server("outlook.office365.com", 993, Security::Tls),
                server("smtp.office365.com", 587, Security::StartTls),
                Some("https://graph.microsoft.com".to_owned()),
            ),
            OAuthProvider::Google => (
                "https://accounts.google.com/o/oauth2/v2/auth",
                "https://oauth2.googleapis.com/token",
                server("imap.gmail.com", 993, Security::Tls),
                server("smtp.gmail.com", 465, Security::Tls),
                None,
            ),
        };
        let registration = Registration {
            authorize_url: authorize_url.into(),
            token_url: token_url.into(),
            client_id: client_id.into(),
            client_secret: client_secret.map(str::to_owned),
        };
        Some(Self {
            registration,
            imap,
            smtp,
            graph,
        })
    }
}

/// Returns the client ID and optional desktop client secret for `provider`.
///
/// `CATMAIL_MICROSOFT_CLIENT_ID` and `CATMAIL_GOOGLE_CLIENT_ID` override the built-in IDs
/// at build time, and setting either to empty disables that provider. Google is enabled
/// only when `CATMAIL_GOOGLE_CLIENT_SECRET` is set at build time, because unverified
/// Google OAuth clients only allow listed test users.
fn client(provider: OAuthProvider) -> Option<(&'static str, Option<&'static str>)> {
    let configured = |set: Option<&'static str>, built_in| match set {
        Some("") => None,
        Some(id) => Some(id),
        None => built_in,
    };
    match provider {
        OAuthProvider::Microsoft => {
            let id = option_env!("CATMAIL_MICROSOFT_CLIENT_ID");
            Some((configured(id, Some(MICROSOFT_CLIENT_ID))?, None))
        }
        OAuthProvider::Google => {
            let id = option_env!("CATMAIL_GOOGLE_CLIENT_ID");
            let secret = option_env!("CATMAIL_GOOGLE_CLIENT_SECRET");
            Some((
                configured(id, Some(GOOGLE_CLIENT_ID))?,
                Some(configured(secret, None)?),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_registered_clients() {
        // Default build without environment overrides, matching CI.
        if option_env!("CATMAIL_MICROSOFT_CLIENT_ID").is_none() {
            assert_eq!(
                client(OAuthProvider::Microsoft),
                Some((MICROSOFT_CLIENT_ID, None))
            );
            let setup = OAuthSetup::built_in(OAuthProvider::Microsoft).unwrap();
            assert_eq!(setup.smtp.port, 587);
        }
        if option_env!("CATMAIL_GOOGLE_CLIENT_SECRET").is_none() {
            assert_eq!(client(OAuthProvider::Google), None, "no secret, no Google");
            assert!(OAuthSetup::built_in(OAuthProvider::Google).is_none());
        }
    }
}
