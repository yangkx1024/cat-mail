use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{AccountId, Address, Folder, IdentityId, OutboxEntry, ReportedError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    /// TLS from the first byte (IMAPS 993, SMTPS 465).
    Tls,
    /// Plain connection upgraded with STARTTLS (IMAP 143, submission 587).
    StartTls,
    /// No encryption. Only meant for local test servers.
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

/// How an account's mailboxes map to messages (see `docs/architecture/labels.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccountMode {
    /// Every selectable mailbox is a location.
    Standard,
    /// Gmail (`X-GM-EXT-1`, with All Mail listed): All Mail, Trash and Spam are the
    /// locations, the other mailboxes labels, and a message is one `X-GM-MSGID`.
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

/// A provider an account can sign in to with OAuth 2.0 (see `docs/architecture/oauth.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OAuthProvider {
    /// Outlook.com and Microsoft 365.
    Microsoft,
    /// Gmail and Google Workspace.
    Google,
}

impl OAuthProvider {
    /// Every provider, in the order a sign-in page lists them.
    pub const ALL: [Self; 2] = [Self::Google, Self::Microsoft];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Microsoft => "microsoft",
            Self::Google => "google",
        }
    }

    /// As people know it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Microsoft => "Microsoft",
            Self::Google => "Google",
        }
    }
}

/// How an account logs in to its IMAP server, and its first identity to the SMTP server.
/// Either way the keyring entry `accounts.secret_key` holds its secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccountAuth {
    /// With a password (or an app password): the keyring holds it.
    Password,
    /// With the provider's access tokens (SASL XOAUTH2): the keyring holds the refresh
    /// token they come from.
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
    /// As stored: `password`, or the provider's name.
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

/// A mailbox on an IMAP server. What it sends as, and through which SMTP server, are its
/// [`Identity`]s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub id: AccountId,
    pub email: String,
    /// Login name for IMAP (and for SMTP, with the identity it was added with); usually
    /// but not always the email address.
    pub username: String,
    pub imap: ServerConfig,
    pub auth: AccountAuth,
    /// As found when its mailboxes were last listed, by a sync; `None` until the first.
    pub mode: Option<AccountMode>,
    /// The server is Gmail's (X-GM-EXT-1), as found when last connected to (logging in
    /// to check the account counts); false until then. Not the same as the Gmail mode,
    /// which also needs All Mail listed.
    pub gmail_server: bool,
    /// The provider's SMTP server saves what the account sends through it, with the
    /// account's login, to Sent itself, as known of the provider it signs in to with OAuth
    /// (Exchange Online, Gmail); false for an account with a password, whose server only
    /// [`gmail_server`](Self::gmail_server) tells of. See
    /// [`Identity::server_saves_sent`].
    pub server_saves_sent: bool,
    /// Unix timestamp, seconds.
    pub created_at: i64,
}

impl Account {
    /// A Gmail server with All Mail hidden from IMAP in Gmail's settings: the account is
    /// synced as a standard one, each label a folder, until it is shown again. Not known
    /// before the first sync.
    pub fn all_mail_hidden(&self) -> bool {
        self.gmail_server && self.mode == Some(AccountMode::Standard)
    }
}

/// Input for creating an account. `smtp` makes its first identity: its own address,
/// through that server, logging in as the account does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewAccount {
    pub email: String,
    /// Its first identity's; the account has none of its own.
    pub display_name: Option<String>,
    pub username: String,
    pub imap: ServerConfig,
    pub smtp: ServerConfig,
}

/// An address an account sends as, through an SMTP server and login of its own. Every
/// account has one made with it (its own address and SMTP server, its password), and
/// may add others: a sending service such as Resend, say. One of them is the default,
/// which new messages are from. Replies and copies still go through the account
/// (Drafts, Sent).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub id: IdentityId,
    pub account_id: AccountId,
    /// The From address, and MAIL FROM.
    pub email: String,
    pub display_name: Option<String>,
    pub username: String,
    pub smtp: ServerConfig,
    /// New messages are from it. Exactly one of an account's identities is.
    pub is_default: bool,
    /// It logs in to its SMTP server with a password of its own; not the identity made
    /// with the account, which logs in as the account does.
    pub own_login: bool,
    /// Whether its SMTP server saves what it sends to the account's Sent itself, as the
    /// user said; `None` until they do, for a guess (see
    /// [`server_saves_sent`](Self::server_saves_sent)).
    pub saves_sent: Option<bool>,
    /// Unix timestamp, seconds.
    pub created_at: i64,
}

impl Identity {
    pub fn address(&self) -> Address {
        Address {
            name: self.display_name.clone(),
            email: self.email.clone(),
        }
    }

    /// Whether its SMTP server saves what it sends to the account's Sent itself, so that
    /// saving a copy would make a second one. Unless the user said, a guess: a server
    /// known to ([`Account::gmail_server`], [`Account::server_saves_sent`]) does, for
    /// mail sent through its own SMTP server with the account's login (the same login, on
    /// a server in the IMAP server's domain); what goes out elsewhere it never sees.
    /// Other servers are taken not to.
    pub fn server_saves_sent(&self, account: &Account) -> bool {
        // `imap.gmail.com` and `smtp.gmail.com`.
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

/// Whether the engine gets through to an account's servers, as its latest attempts
/// found: background sync, syncs and replays asked for, and sending. Kept in memory
/// only; an engine starts out knowing of no problem.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountStatus {
    /// Every folder is being synced, and the user may be waiting for it: the first sync
    /// since the engine started, or one asked for (`MailClient::sync_now`), until the
    /// attempt ends, however it ends. Background sync's later syncs don't count.
    pub syncing: bool,
    pub sync: Option<ServerProblem>,
    /// Reaching identities' SMTP servers to send failed, in identity order. The messages
    /// queued for each wait meanwhile, without any of them counting it as an attempt.
    pub send: Vec<SendProblem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendProblem {
    pub identity: IdentityId,
    pub email: String,
    pub problem: ServerProblem,
}

/// An account with what is shown next to it, read at once: its folders, its drafts and
/// what waits in its outbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountOverview {
    pub account: Account,
    pub folders: Vec<Folder>,
    /// The default first, then the others oldest first.
    pub identities: Vec<Identity>,
    /// Drafts not handed to "send".
    pub drafts: usize,
    /// Not sent yet (sent ones leave the outbox), oldest first.
    pub outbox: Vec<OutboxEntry>,
}

/// Failures in a row reaching a server, or working with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerProblem {
    /// The latest error. If its kind is [`ErrorKind::Auth`](crate::ErrorKind::Auth),
    /// the server rejected the login: retrying is slowed down, since servers lock
    /// accounts after repeated failed logins, and the password needs fixing. If it is
    /// [`ErrorKind::Reauthorize`](crate::ErrorKind::Reauthorize), the account's OAuth
    /// sign-in is over: retrying is slowed down as for a rejected login, and the user
    /// signs in again ([`needs_sign_in`](Self::needs_sign_in)). If it is
    /// [`ErrorKind::OverLimit`](crate::ErrorKind::OverLimit), the server stopped serving
    /// the account for a while: retrying is slowed down too, and nothing needs fixing.
    pub error: ReportedError,
    /// When the first of these failures happened, in unix seconds.
    pub since: i64,
    pub failures: u32,
}

impl ServerProblem {
    /// Whether the server rejected the login, or the account's OAuth sign-in is over:
    /// either way trying again changes nothing until the user does something.
    pub fn login_rejected(&self) -> bool {
        self.error.kind.login_rejected()
    }

    /// Whether the user has to sign in to the account again, in the browser.
    pub fn needs_sign_in(&self) -> bool {
        self.error.kind == crate::ErrorKind::Reauthorize
    }

    /// Whether the server said the account went over its download limit.
    pub fn over_limit(&self) -> bool {
        self.error.kind == crate::ErrorKind::OverLimit
    }

    /// Whether trying again soon would only make it worse, so background sync waits it
    /// out: the login was rejected, or the account went over its limit.
    pub fn waited_out(&self) -> bool {
        self.login_rejected() || self.over_limit()
    }
}

/// Whose password is given again: the server rejects the one stored, none is (the data
/// came from another machine), or the user changed it at the provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordOf {
    /// The account's, which its own address sends with too.
    Account(AccountId),
    /// An address of the account that sends with a login of its own.
    Identity(AccountId, IdentityId),
}

impl PasswordOf {
    /// The account's, if it signs in with one: not with a provider.
    pub fn of_account(account: &Account) -> Option<Self> {
        (account.auth == AccountAuth::Password).then_some(Self::Account(account.id))
    }

    /// The address's own, if it has one: not one that logs in as its account does.
    pub fn of_identity(identity: &Identity) -> Option<Self> {
        let own = Self::Identity(identity.account_id, identity.id);
        identity.own_login.then_some(own)
    }

    /// The password a rejected login of `identity`, an address of `account`, needs given
    /// again: its own, else its account's. `None` if it signs in with a provider.
    pub fn sending(account: &Account, identity: &Identity) -> Option<Self> {
        Self::of_identity(identity).or_else(|| Self::of_account(account))
    }

    pub fn account(self) -> AccountId {
        match self {
            Self::Account(account) | Self::Identity(account, _) => account,
        }
    }

    /// The address it is the password of, when its account (with these addresses) still
    /// has one to give.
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
        // Not known to be Gmail (not connected to yet), or not Gmail.
        assert!(!own.server_saves_sent(&account(false)));
        // Gmail never sees what goes out elsewhere.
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
        // Not known of its provider.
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
        // Known to be Gmail's at login, not synced yet.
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
