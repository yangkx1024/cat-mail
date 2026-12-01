//! What tells the providers accounts sign in to with OAuth apart (docs/architecture/oauth.md),
//! which is data: what doesn't change ([`Provider`]), and where they sign in and the
//! clients this build is registered as ([`OAuthSetup`]); and an account's access tokens
//! ([`tokens`]). Signing in is [`oauth`](crate::oauth)'s.

use catmail_proto::oauth::Registration;
use catmail_types::{OAuthProvider, Security, ServerConfig};

pub(crate) mod tokens;

/// Registered with Microsoft Entra: a public client, for work, school and personal
/// accounts, sent back to `http://127.0.0.1`.
const MICROSOFT_CLIENT_ID: &str = "98bc9f6f-9b7b-4e23-945b-fdaaa627f80b";
/// Registered with Google Cloud as a desktop client.
const GOOGLE_CLIENT_ID: &str =
    "884589850390-rbvf9amqrgnehpius9coq16nsbpfpias.apps.googleusercontent.com";

/// IMAP and SMTP for the user, a refresh token, and the login name and name in an ID
/// token: what tokens are asked for.
macro_rules! microsoft_mail_scope {
    () => {
        "https://outlook.office.com/IMAP.AccessAsUser.All \
         https://outlook.office.com/SMTP.Send offline_access openid profile"
    };
}
/// Reading the user's profile in Microsoft Graph, for the addresses the account sends as
/// (`oauth::addresses`): a token of its own, Microsoft's tokens being each for one
/// service.
macro_rules! graph_scope {
    () => {
        "https://graph.microsoft.com/User.Read"
    };
}
const MICROSOFT_MAIL_SCOPE: &str = microsoft_mail_scope!();
pub(crate) const GRAPH_SCOPE: &str = graph_scope!();
/// Both, agreed to at once on the authorization page.
/// The tenant Microsoft's personal accounts sign in through: an ID token's `tid`.
pub(crate) const PERSONAL_TENANT: &str = "9188040d-6c67-4c5b-b112-36a304b66dad";
const MICROSOFT_SCOPE: &str = concat!(microsoft_mail_scope!(), " ", graph_scope!());
const GOOGLE_SCOPE: &str = "https://mail.google.com/ openid email profile";

/// What a provider wants that doesn't change between builds or tests.
pub(crate) struct Provider {
    /// Asked for on the authorization page.
    pub scope: &'static str,
    /// Said again with each token request, if the provider wants it: Microsoft issues a
    /// token for one service, and is told which.
    pub token_scope: Option<&'static str>,
    /// On the authorization page's address after the standard parameters.
    pub params: &'static [(&'static str, &'static str)],
    /// The ID token's claim with the login name (the IMAP and SMTP username).
    pub login_claim: &'static str,
    /// Its SMTP server saves what an account sends through it, with the account's login,
    /// to Sent itself (`Account::server_saves_sent`).
    pub saves_sent: bool,
}

impl Provider {
    pub fn of(provider: OAuthProvider) -> Self {
        match provider {
            OAuthProvider::Microsoft => Self {
                scope: MICROSOFT_SCOPE,
                token_scope: Some(MICROSOFT_MAIL_SCOPE),
                // Lets someone signed in to several accounts pick one.
                params: &[("prompt", "select_account")],
                login_claim: "preferred_username",
                // Exchange Online, with a new Message-ID (docs/architecture/oauth.md).
                saves_sent: true,
            },
            OAuthProvider::Google => Self {
                scope: GOOGLE_SCOPE,
                token_scope: None,
                // A refresh token, and one each time: without `consent` a second sign-in
                // gets none.
                params: &[("access_type", "offline"), ("prompt", "consent")],
                login_claim: "email",
                saves_sent: true,
            },
        }
    }
}

/// Where a provider signs in, as whom, and the servers its accounts use: built in for
/// each provider this build has a client at, fakes in tests
/// (`MailClientBuilder::oauth_setup`).
#[derive(Debug, Clone)]
pub struct OAuthSetup {
    pub registration: Registration,
    pub imap: ServerConfig,
    pub smtp: ServerConfig,
    /// Microsoft Graph's base address: an account added finds the addresses it sends as
    /// there and in its Sent (`oauth::addresses`). None for a provider whose accounts
    /// sign in as the address they send as.
    pub graph: Option<String>,
}

impl OAuthSetup {
    /// The provider's real endpoints and servers, if this build has a client there.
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

/// This build's client at `provider`, if it has one: its id, and the secret Google gives
/// desktop clients. The build environment can name another (`CATMAIL_MICROSOFT_CLIENT_ID`,
/// `CATMAIL_GOOGLE_CLIENT_ID`), for whoever builds catmail with a registration of their
/// own; set empty, it turns the provider off. Google's secret comes only from there
/// (`CATMAIL_GOOGLE_CLIENT_SECRET`), so Google is offered only by builds that set it:
/// until Google has reviewed the client, it signs in only the test users it lists.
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
        // As built without the environment naming others, as CI does.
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
