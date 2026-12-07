use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{AccountId, Address, Folder, IdentityId, OutboxEntry, ReportedError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    /// Implicit TLS from the first byte (IMAPS 993, SMTPS 465).
    Tls,
    /// Plain connection upgraded with STARTTLS (IMAP 143, SMTP submission 587).
    StartTls,
    /// Unencrypted connection, intended only for local test servers.
    Plain,
}

impl Security {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tls => "tls",
            Self::StartTls => "starttls",
            Self::Plain => "plain",
        }
    }

    pub fn default_imap_port(self) -> u16 {
        match self {
            Self::Tls => 993,
            Self::StartTls | Self::Plain => 143,
        }
    }

    pub fn default_smtp_port(self) -> u16 {
        match self {
            Self::Tls => 465,
            Self::StartTls => 587,
            Self::Plain => 25,
        }
    }
}

impl fmt::Display for Security {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Security {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "tls" => Ok(Self::Tls),
            "starttls" => Ok(Self::StartTls),
            "plain" => Ok(Self::Plain),
            other => Err(format!(
                "unknown security mode `{other}` (expected tls, starttls or plain)"
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    pub security: Security,
}

/// How an account maps mailboxes to messages (see `docs/architecture/labels.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccountMode {
    /// Every selectable mailbox is a separate message location.
    Standard,
    /// Gmail (`X-GM-EXT-1` with All Mail listed): All Mail, Trash, and Spam are
    /// locations, other mailboxes are labels, and each message is one `X-GM-MSGID`.
    Gmail,
}

impl AccountMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Gmail => "gmail",
        }
    }
}

impl FromStr for AccountMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "standard" => Ok(Self::Standard),
            "gmail" => Ok(Self::Gmail),
            other => Err(format!("unknown account mode `{other}`")),
        }
    }
}

/// Provider supported for OAuth 2.0 sign-in (see `docs/architecture/oauth.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OAuthProvider {
    /// Outlook.com and Microsoft 365.
    Microsoft,
    /// Gmail and Google Workspace.
    Google,
}

impl OAuthProvider {
    /// Supported providers in sign-in UI order.
    pub const ALL: [Self; 2] = [Self::Google, Self::Microsoft];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Microsoft => "microsoft",
            Self::Google => "google",
        }
    }

    /// Human-readable provider name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Microsoft => "Microsoft",
            Self::Google => "Google",
        }
    }
}

/// Authentication method for IMAP and the account's default SMTP identity. The keyring
/// stores the secret under `accounts.secret_key`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccountAuth {
    /// Password or app password stored in the keyring.
    Password,
    /// OAuth 2.0 access tokens (SASL XOAUTH2) derived from a refresh token stored in the
    /// keyring.
    OAuth(OAuthProvider),
}

impl FromStr for OAuthProvider {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "microsoft" => Ok(Self::Microsoft),
            "google" => Ok(Self::Google),
            other => Err(format!("unknown OAuth provider `{other}`")),
        }
    }
}

impl AccountAuth {
    /// Serialized authentication identifier (`password` or provider name).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::OAuth(provider) => provider.as_str(),
        }
    }
}

impl FromStr for AccountAuth {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "password" => Ok(Self::Password),
            other => other
                .parse()
                .map(Self::OAuth)
                .map_err(|_| format!("unknown way to log in `{other}`")),
        }
    }
}

/// IMAP account configuration and discovered server capabilities. Outgoing addresses and
/// SMTP servers live on its [`Identity`] list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub id: AccountId,
    pub email: String,
    /// Login name for IMAP and the default SMTP identity; usually, but not always, the
    /// email address.
    pub username: String,
    pub imap: ServerConfig,
    pub auth: AccountAuth,
    /// Mailbox mapping discovered during the latest sync, or `None` before the first
    /// sync.
    pub mode: Option<AccountMode>,
    /// Whether the server advertises `X-GM-EXT-1`, updated on connection. Differs from
    /// [`AccountMode::Gmail`], which also requires All Mail to be listed.
    pub gmail_server: bool,
    /// Whether the OAuth provider's SMTP server automatically saves sent mail to Sent
    /// when using the account login (Exchange Online, Gmail). Always `false` for password
    /// accounts; see [`Self::gmail_server`] and [`Identity::server_saves_sent`].
    pub server_saves_sent: bool,
    /// Creation time as a Unix timestamp in seconds.
    pub created_at: i64,
}

impl Account {
    /// Returns `true` if Gmail hides All Mail from IMAP. The engine syncs the account as
    /// standard until All Mail is shown again; returns `false` before the first sync.
    pub fn all_mail_hidden(&self) -> bool {
        self.gmail_server && self.mode == Some(AccountMode::Standard)
    }
}

/// Parameters for creating an account. `smtp` also configures the initial default
/// identity using the account username.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewAccount {
    pub email: String,
    /// Display name for the initial identity; accounts do not store a separate display
    /// name.
    pub display_name: Option<String>,
    pub username: String,
    pub imap: ServerConfig,
    pub smtp: ServerConfig,
}

/// Sending address, SMTP server, and optional separate credentials for an account.
///
/// Every account starts with one default identity matching its own address and SMTP
/// server, and can add extra identities (such as a relay service like Resend). Exactly
/// one identity is marked default for new messages; Drafts and Sent always use the
/// account's IMAP store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub id: IdentityId,
    pub account_id: AccountId,
    /// Header `From` address and SMTP `MAIL FROM` address.
    pub email: String,
    pub display_name: Option<String>,
    pub username: String,
    pub smtp: ServerConfig,
    /// Whether new messages use this identity by default. Exactly one identity per
    /// account is default.
    pub is_default: bool,
    /// Whether this identity uses its own SMTP password in the keyring instead of the
    /// account's credentials.
    pub own_login: bool,
    /// Explicit user override for whether the SMTP server saves sent copies to Sent;
    /// `None` falls back to [`Self::server_saves_sent`].
    pub saves_sent: Option<bool>,
    /// Creation time as a Unix timestamp in seconds.
    pub created_at: i64,
}

impl Identity {
    pub fn address(&self) -> Address {
        Address {
            name: self.display_name.clone(),
            email: self.email.clone(),
        }
    }

    /// Returns `true` if the SMTP server automatically saves sent messages to Sent, so
    /// catmail should skip uploading a copy.
    ///
    /// Uses [`Self::saves_sent`] if set; otherwise infers `true` when the account
    /// provider auto-saves sent mail ([`Account::gmail_server`] or
    /// [`Account::server_saves_sent`]), the identity uses the account username, and the
    /// SMTP host shares the IMAP domain.
    pub fn server_saves_sent(&self, account: &Account) -> bool {
        // Strip host prefix so `imap.gmail.com` and `smtp.gmail.com` share a domain.
        fn domain(host: &str) -> &str {
            match host.split_once('.') {
                Some((_, domain)) if domain.contains('.') => domain,
                _ => host,
            }
        }
        self.saves_sent.unwrap_or_else(|| {
            (account.gmail_server || account.server_saves_sent)
                && self.username == account.username
                && domain(&self.smtp.host).eq_ignore_ascii_case(domain(&account.imap.host))
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewIdentity {
    pub email: String,
    pub display_name: Option<String>,
    pub username: String,
    pub smtp: ServerConfig,
}

/// In-memory server reachability status from recent background syncs, manual syncs,
/// replays, and sends. Resets on engine startup.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountStatus {
    /// True during the initial sync after startup or a user-requested sync
    /// (`MailClient::sync_now`) until the attempt finishes. Routine background syncs do
    /// not set this.
    pub syncing: bool,
    pub sync: Option<ServerProblem>,
    /// Identities whose SMTP servers failed to connect or log in, in identity order.
    /// Messages queued for those identities wait without incrementing attempt counts.
    pub send: Vec<SendProblem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendProblem {
    pub identity: IdentityId,
    pub email: String,
    pub problem: ServerProblem,
}

/// Snapshot of an account alongside its folders, identities, draft count, and pending
/// outbox entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountOverview {
    pub account: Account,
    pub folders: Vec<Folder>,
    /// Default identity first, followed by others in creation order.
    pub identities: Vec<Identity>,
    /// Number of drafts not yet queued in the outbox.
    pub drafts: usize,
    /// Unsent outbox entries in creation order.
    pub outbox: Vec<OutboxEntry>,
}

/// Consecutive connection or protocol failures against a server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerProblem {
    /// Most recent error.
    ///
    /// [`ErrorKind::Auth`](crate::ErrorKind::Auth) slows retries to avoid account
    /// lockouts until the user updates the password.
    /// [`ErrorKind::Reauthorize`](crate::ErrorKind::Reauthorize) slows retries until
    /// the user signs in again ([`Self::needs_sign_in`]).
    /// [`ErrorKind::OverLimit`](crate::ErrorKind::OverLimit) slows retries without user
    /// action until the server quota resets.
    pub error: ReportedError,
    /// Time of the first consecutive failure as a Unix timestamp in seconds.
    pub since: i64,
    pub failures: u32,
}

impl ServerProblem {
    /// Returns `true` if credentials or OAuth authorization failed and retrying cannot
    /// succeed without user action.
    pub fn login_rejected(&self) -> bool {
        self.error.kind.login_rejected()
    }

    /// Returns `true` if the user must sign in again through the browser.
    pub fn needs_sign_in(&self) -> bool {
        self.error.kind == crate::ErrorKind::Reauthorize
    }

    /// Returns `true` if the server reported a download or command quota limit.
    pub fn over_limit(&self) -> bool {
        self.error.kind == crate::ErrorKind::OverLimit
    }

    /// Returns `true` if background sync backs off because login failed or the account
    /// exceeded its quota.
    pub fn waited_out(&self) -> bool {
        self.login_rejected() || self.over_limit()
    }
}

/// Identifies which keyring password needs to be updated after an auth failure, missing
/// keyring entry (for example, after restore), or provider password change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordOf {
    /// Account-level password, also shared by the default identity.
    Account(AccountId),
    /// Separate SMTP password belonging to an identity.
    Identity(AccountId, IdentityId),
}

impl PasswordOf {
    /// Returns the account password target if the account authenticates with a password.
    pub fn of_account(account: &Account) -> Option<Self> {
        (account.auth == AccountAuth::Password).then_some(Self::Account(account.id))
    }

    /// Returns the identity password target if the identity uses separate credentials.
    pub fn of_identity(identity: &Identity) -> Option<Self> {
        let own = Self::Identity(identity.account_id, identity.id);
        identity.own_login.then_some(own)
    }

    /// Returns the password target for sending as `identity`, preferring its own
    /// credentials over the account's, or `None` for OAuth.
    pub fn sending(account: &Account, identity: &Identity) -> Option<Self> {
        Self::of_identity(identity).or_else(|| Self::of_account(account))
    }

    pub fn account(self) -> AccountId {
        match self {
            Self::Account(account) | Self::Identity(account, _) => account,
        }
    }

    /// Returns the email address that owns this password target if it still exists and
    /// uses password auth.
    pub fn email<'a>(self, account: &'a Account, identities: &'a [Identity]) -> Option<&'a str> {
        match self {
            Self::Account(_) => Self::of_account(account).map(|_| &*account.email),
            Self::Identity(_, id) => {
                let identity = identities.iter().find(|i| i.id == id)?;
                Self::of_identity(identity).map(|_| &*identity.email)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(host: &str) -> ServerConfig {
        ServerConfig {
            host: host.into(),
            port: 465,
            security: Security::Tls,
        }
    }

    #[test]
    fn auth_round_trips_through_its_text() {
        for auth in [
            AccountAuth::Password,
            AccountAuth::OAuth(OAuthProvider::Microsoft),
            AccountAuth::OAuth(OAuthProvider::Google),
        ] {
            assert_eq!(auth.as_str().parse(), Ok(auth));
        }
        assert!("oauth".parse::<AccountAuth>().is_err());
    }

    fn account(gmail_server: bool) -> Account {
        Account {
            id: AccountId(1),
            email: "alice@gmail.com".into(),
            username: "alice@gmail.com".into(),
            imap: server("imap.gmail.com"),
            auth: AccountAuth::Password,
            mode: None,
            gmail_server,
            server_saves_sent: false,
            created_at: 0,
        }
    }

    fn identity(username: &str, smtp_host: &str) -> Identity {
        Identity {
            id: IdentityId(1),
            account_id: AccountId(1),
            email: "alice@gmail.com".into(),
            display_name: None,
            username: username.into(),
            smtp: server(smtp_host),
            is_default: true,
            own_login: false,
            saves_sent: None,
            created_at: 0,
        }
    }

    #[test]
    fn gmail_saves_what_goes_through_its_own_smtp_server_with_the_accounts_login() {
        let gmail = account(true);
        let own = identity("alice@gmail.com", "SMTP.gmail.com");
        assert!(own.server_saves_sent(&gmail));
        // Not yet detected as Gmail, or not a Gmail server.
        assert!(!own.server_saves_sent(&account(false)));
        // Gmail does not auto-save messages sent through external relays.
        assert!(!identity("resend", "smtp.resend.com").server_saves_sent(&gmail));
        assert!(!identity("bob@gmail.com", "smtp.gmail.com").server_saves_sent(&gmail));
    }

    #[test]
    fn a_provider_known_to_save_saves_what_goes_through_its_own_smtp_server() {
        let microsoft = Account {
            email: "alice@outlook.com".into(),
            username: "alice@outlook.com".into(),
            imap: server("outlook.office365.com"),
            auth: AccountAuth::OAuth(OAuthProvider::Microsoft),
            server_saves_sent: true,
            ..account(false)
        };
        let own = Identity {
            email: "alice@outlook.com".into(),
            ..identity("alice@outlook.com", "smtp.office365.com")
        };
        assert!(own.server_saves_sent(&microsoft));
        assert!(!identity("resend", "smtp.resend.com").server_saves_sent(&microsoft));
        // Server does not auto-save sent mail.
        let unknown = Account {
            server_saves_sent: false,
            ..microsoft
        };
        assert!(!own.server_saves_sent(&unknown));
    }

    #[test]
    fn what_the_user_said_wins_over_the_guess() {
        let mut own = identity("alice@gmail.com", "smtp.gmail.com");
        own.saves_sent = Some(false);
        assert!(!own.server_saves_sent(&account(true)));
        let mut relay = identity("alice@gmail.com", "smtp-relay.example.net");
        relay.saves_sent = Some(true);
        assert!(relay.server_saves_sent(&account(false)));
    }

    #[test]
    fn all_mail_is_hidden_only_once_a_sync_found_gmail_without_it() {
        // Detected as Gmail at login, before the first sync.
        let mut gmail = account(true);
        assert!(!gmail.all_mail_hidden());
        gmail.mode = Some(AccountMode::Gmail);
        assert!(!gmail.all_mail_hidden());
        gmail.mode = Some(AccountMode::Standard);
        assert!(gmail.all_mail_hidden());
        let mut other = account(false);
        other.mode = Some(AccountMode::Standard);
        assert!(!other.all_mail_hidden());
    }
}
