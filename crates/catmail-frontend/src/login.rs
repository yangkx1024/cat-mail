//! The login forms without their widgets: the sign-in page (an account) and the form for
//! another sending address (an identity) take the same fields, read the same way, and
//! submit the same way. The sign-in page first asks how to sign in: with a provider in
//! the browser (OAuth, docs/architecture/oauth.md), or with a password in that form.

use catmail_core::{
    Account, AccountAuth, AccountId, Identity, IdentityId, MailClient, NewAccount, NewIdentity,
    OAuthProvider, SecretString, Security, ServerConfig, Verify,
};

use crate::i18n::Text;

/// Security choices, in the order the forms show them.
pub const SECURITIES: [Security; 3] = [Security::Tls, Security::StartTls, Security::Plain];

pub fn security_label(security: Security) -> Text {
    match security {
        Security::Tls => "TLS".into(),
        Security::StartTls => "STARTTLS".into(),
        Security::Plain => Text::key("login.security_none"),
    }
}

/// Who signs in, as typed.
#[derive(Debug, Clone)]
pub struct LoginValues {
    pub email: String,
    /// Redacted in `Debug` output.
    pub password: SecretString,
    pub name: String,
    pub username: String,
}

impl LoginValues {
    /// The address, the display name if any, and the username: an empty one is the
    /// address, as in the CLI.
    pub fn who(&self) -> (String, Option<String>, String) {
        let email = self.email.trim();
        let username = match self.username.trim() {
            "" => email,
            username => username,
        };
        let name = self.name.trim();
        (
            email.to_owned(),
            (!name.is_empty()).then(|| name.to_owned()),
            username.to_owned(),
        )
    }
}

/// A server's part of a form, as typed.
#[derive(Debug, Clone)]
pub struct ServerValues {
    pub host: String,
    pub port: String,
    pub security: Security,
}

impl ServerValues {
    /// An empty port means the usual one for the security mode, as in the CLI. The rest
    /// (an empty host, say) is the engine's to reject.
    pub fn config(&self, default_port: fn(Security) -> u16) -> Result<ServerConfig, Text> {
        let port = match self.port.trim() {
            "" => default_port(self.security),
            port => parse_port(port)?,
        };
        Ok(ServerConfig {
            host: self.host.trim().to_owned(),
            port,
            security: self.security,
        })
    }
}

/// The sign-in page, as typed.
#[derive(Debug, Clone)]
pub struct AccountValues {
    pub login: LoginValues,
    pub imap: ServerValues,
    pub smtp: ServerValues,
}

impl AccountValues {
    pub fn new_account(&self) -> Result<NewAccount, Text> {
        let (email, display_name, username) = self.login.who();
        Ok(NewAccount {
            email,
            display_name,
            username,
            imap: self.imap.config(Security::default_imap_port)?,
            smtp: self.smtp.config(Security::default_smtp_port)?,
        })
    }
}

/// The form for another sending address, as typed.
#[derive(Debug, Clone)]
pub struct IdentityValues {
    pub login: LoginValues,
    pub smtp: ServerValues,
}

impl IdentityValues {
    pub fn new_identity(&self) -> Result<NewIdentity, Text> {
        let (email, display_name, username) = self.login.who();
        Ok(NewIdentity {
            email,
            display_name,
            username,
            smtp: self.smtp.config(Security::default_smtp_port)?,
        })
    }
}

/// A port as typed: a server's in the login form, the MCP server's in Settings › Agents.
pub fn parse_port(text: &str) -> Result<u16, Text> {
    text.trim()
        .parse::<u16>()
        .ok()
        .filter(|&p| p != 0)
        .ok_or(Text::key("login.port_invalid"))
}

/// A form's submission: whether one is running, and why the last one failed. The form
/// runs the request; this says whether to, and what to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Submission {
    busy: bool,
    failed: Option<Failed>,
    /// What a failed request says, its `%{error}` the request's error.
    failure_key: &'static str,
}

/// Why the last submission didn't go through.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Failed {
    /// The values are wrong: this says how.
    Values(Text),
    /// The request failed, for this.
    Request(String),
}

impl Submission {
    /// `failure_key` names what a failed request says (with `%{error}`): "Couldn't sign in:
    /// %{error}".
    pub fn new(failure_key: &'static str) -> Self {
        Self {
            busy: false,
            failed: None,
            failure_key,
        }
    }

    /// The request to run, unless one is already running. A problem with the values
    /// (`Err`) shows as the error instead.
    pub fn begin<R>(&mut self, request: Result<R, Text>) -> Option<R> {
        if self.busy {
            return None;
        }
        match request {
            Ok(request) => {
                self.busy = true;
                self.failed = None;
                Some(request)
            }
            Err(problem) => {
                self.failed = Some(Failed::Values(problem));
                None
            }
        }
    }

    /// The request ended: its value, or `None` with its failure shown.
    pub fn ended<T, E: std::fmt::Display>(&mut self, result: Result<T, E>) -> Option<T> {
        self.busy = false;
        result
            .inspect_err(|e| self.failed = Some(Failed::Request(e.to_string())))
            .ok()
    }

    /// Whether a submission is running. Leaving the form then would only skip what
    /// follows: the engine finishes the request whatever the window does (its task
    /// isn't cancelled with the form's), so Cancel is off meanwhile.
    pub fn busy(&self) -> bool {
        self.busy
    }

    /// Why the last submission didn't go through, while it says.
    pub fn error(&self) -> Option<Text> {
        self.failed.as_ref().map(|failed| match failed {
            Failed::Values(problem) => problem.clone(),
            Failed::Request(error) => Text::key(self.failure_key).arg("error", error),
        })
    }
}

/// What the sign-in page shows, and where each step goes: the choice of how to sign in,
/// then signing in with a provider in the browser, or the password form. The page runs
/// the requests; this says which, and what to show meanwhile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInPage {
    /// The providers this build signs in to, as buttons.
    providers: Vec<OAuthProvider>,
    step: Step,
    /// Why the last sign-in failed, over the buttons.
    error: Option<Text>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// A button for each provider, and one for a password.
    Choose,
    /// Signing in to the provider at `url`, in the browser, until it comes back.
    Browser {
        provider: OAuthProvider,
        url: String,
    },
    /// Signed in, with the address to send as to choose: several were found, or none.
    Address(AddressChoice),
    /// Adding the account: its login checked, then stored.
    Adding,
    /// The IMAP and SMTP form.
    Password,
}

impl SignInPage {
    /// The choice, or the password form with no provider to sign in to.
    pub fn new(providers: Vec<OAuthProvider>) -> Self {
        let step = if providers.is_empty() {
            Step::Password
        } else {
            Step::Choose
        };
        Self {
            providers,
            step,
            error: None,
        }
    }

    pub fn providers(&self) -> &[OAuthProvider] {
        &self.providers
    }

    pub fn step(&self) -> &Step {
        &self.step
    }

    pub fn error(&self) -> Option<&Text> {
        self.error.as_ref()
    }

    /// Whether the password form goes back to the choice: there was one.
    pub fn has_choice(&self) -> bool {
        !self.providers.is_empty()
    }

    pub fn with_password(&mut self) {
        self.go(Step::Password);
    }

    /// Back to the choice, from the password form or from signing in with a provider
    /// (cancelled): what was found is dropped.
    pub fn back(&mut self) {
        if self.has_choice() {
            self.go(Step::Choose);
        }
    }

    /// Signing in to `provider` in the browser, at `url`, has begun.
    pub fn in_browser(&mut self, provider: OAuthProvider, url: String) {
        self.go(Step::Browser { provider, url });
    }

    /// Signed in as `username`, who can send as `found`: the address to add the account
    /// with, if there is only that one; else the choice of it.
    pub fn signed_in(&mut self, username: &str, found: &[String]) -> Option<String> {
        if let [only] = found {
            self.go(Step::Adding);
            return Some(only.clone());
        }
        self.go(Step::Address(AddressChoice {
            username: username.to_owned(),
            found: found.to_vec(),
            chosen: (!found.is_empty()).then_some(0),
        }));
        None
    }

    /// Chooses the `n`th address found, or (`None`) another, typed.
    pub fn choose_address(&mut self, n: Option<usize>) {
        if let Step::Address(choice) = &mut self.step {
            choice.chosen = n.filter(|&n| n < choice.found.len());
        }
    }

    /// The address chosen, `other` if it is another, to add the account with; or `None`,
    /// with why shown.
    pub fn address_chosen(&mut self, other: &str) -> Option<String> {
        let Step::Address(choice) = &self.step else {
            return None;
        };
        match choice.address(other) {
            Ok(address) => {
                self.go(Step::Adding);
                Some(address)
            }
            Err(problem) => {
                self.error = Some(problem);
                None
            }
        }
    }

    /// Signing in or adding the account failed: the choice again, with why.
    pub fn failed(&mut self, e: impl std::fmt::Display) {
        self.step = Step::Choose;
        self.error = Some(Text::key("error.sign_in").arg("error", e.to_string()));
    }

    fn go(&mut self, step: Step) {
        self.step = step;
        self.error = None;
    }
}

/// The addresses a signed-in account was found to send as, and the one chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressChoice {
    username: String,
    found: Vec<String>,
    /// The `n`th found; `None` for another, typed.
    chosen: Option<usize>,
}

impl AddressChoice {
    pub fn found(&self) -> &[String] {
        &self.found
    }

    pub fn chosen(&self) -> Option<usize> {
        self.chosen
    }

    /// Over the choice: what it is for, or why there is none.
    pub fn note(&self) -> Text {
        let username = &self.username;
        if self.found.is_empty() {
            Text::key("login.address.none_found").arg("username", username)
        } else {
            Text::key("login.address.choose").arg("username", username)
        }
    }

    fn address(&self, other: &str) -> Result<String, Text> {
        if let Some(n) = self.chosen {
            return Ok(self.found[n].clone());
        }
        let other = other.trim();
        if other.contains('@') {
            Ok(other.to_owned())
        } else {
            Err(Text::key("login.address.required"))
        }
    }
}

/// A provider's button on the sign-in page.
pub fn sign_in_with(provider: OAuthProvider) -> Text {
    Text::key("login.sign_in_with").arg("provider", provider.name())
}

/// While the browser has the provider's page.
pub fn in_browser(provider: OAuthProvider) -> Text {
    Text::key("login.in_browser").arg("provider", provider.name())
}

/// The dialog that signs an account in again.
pub fn sign_in_again_title(email: &str) -> Text {
    Text::key("login.sign_in_again_title").arg("email", email)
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

    /// Stores `password` as it, once the server takes the login with it.
    pub async fn set(
        self,
        client: &MailClient,
        password: SecretString,
    ) -> catmail_core::Result<()> {
        match self {
            Self::Account(account) => {
                let set = client.set_account_password(account, password, Verify::Login);
                set.await
            }
            Self::Identity(_, identity) => {
                let set = client.set_identity_password(identity, password, Verify::Login);
                set.await
            }
        }
    }
}

/// The dialog that takes a password again.
pub fn password_title(email: &str) -> Text {
    Text::key("login.password_title").arg("email", email)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(host: &str, security: Security) -> ServerValues {
        ServerValues {
            host: host.into(),
            port: String::new(),
            security,
        }
    }

    fn login() -> LoginValues {
        LoginValues {
            email: " me@example.com ".into(),
            password: "pw".into(),
            name: String::new(),
            username: String::new(),
        }
    }

    fn filled() -> AccountValues {
        AccountValues {
            login: login(),
            imap: server("imap.example.com", Security::Tls),
            smtp: server("smtp.example.com", Security::StartTls),
        }
    }

    #[test]
    fn debug_output_leaves_out_the_password() {
        let values = AccountValues {
            login: LoginValues {
                password: "hunter2".into(),
                ..login()
            },
            ..filled()
        };
        let shown = format!("{values:?}");
        assert!(shown.contains("me@example.com"), "{shown}");
        assert!(!shown.contains("hunter2"), "{shown}");
    }

    #[test]
    fn empty_fields_take_the_cli_defaults() {
        let new = filled().new_account().unwrap();
        assert_eq!(new.email, "me@example.com");
        assert_eq!(new.username, "me@example.com");
        assert_eq!(new.display_name, None);
        assert_eq!((new.imap.port, new.imap.security), (993, Security::Tls));
        assert_eq!(
            (new.smtp.port, new.smtp.security),
            (587, Security::StartTls)
        );
    }

    #[test]
    fn typed_values_win() {
        let new = AccountValues {
            login: LoginValues {
                name: " 张三 ".into(),
                username: "zhang".into(),
                ..login()
            },
            imap: ServerValues {
                port: "10143".into(),
                ..server("127.0.0.1", Security::Plain)
            },
            ..filled()
        }
        .new_account()
        .unwrap();
        assert_eq!(new.display_name.as_deref(), Some("张三"));
        assert_eq!(new.username, "zhang");
        assert_eq!((new.imap.port, new.imap.security), (10143, Security::Plain));
    }

    #[test]
    fn rejects_ports_that_are_not_ports() {
        for port in ["0", "65536", "x"] {
            let values = AccountValues {
                imap: ServerValues {
                    port: port.into(),
                    ..server("imap.example.com", Security::Tls)
                },
                ..filled()
            };
            assert_eq!(
                values.new_account().unwrap_err(),
                Text::key("login.port_invalid")
            );
        }
    }

    #[test]
    fn an_identitys_empty_fields_take_the_defaults() {
        let values = IdentityValues {
            login: LoginValues {
                email: " news@example.org ".into(),
                password: "key".into(),
                name: String::new(),
                username: String::new(),
            },
            smtp: server("smtp.resend.com", Security::Tls),
        };
        let new = values.new_identity().unwrap();
        assert_eq!(new.email, "news@example.org");
        assert_eq!(new.username, "news@example.org");
        assert_eq!(new.display_name, None);
        assert_eq!((new.smtp.port, new.smtp.security), (465, Security::Tls));
    }

    #[test]
    fn one_submission_at_a_time() {
        let mut submit = Submission::new("error.sign_in");
        let invalid = Text::key("login.port_invalid");
        assert_eq!(submit.begin(Err(invalid.clone())), None::<()>);
        assert_eq!(submit.error(), Some(invalid));
        assert_eq!(submit.begin(Ok(1)), Some(1));
        assert!(submit.busy());
        assert_eq!(submit.error(), None, "a new try clears the old error");
        assert_eq!(submit.begin(Ok(2)), None, "one is running");
        let error = catmail_core::Error::AuthFailed("no".into());
        let said = error.to_string();
        assert_eq!(submit.ended(Err::<(), _>(error)), None);
        assert!(!submit.busy());
        assert_eq!(
            submit.error(),
            Some(Text::key("error.sign_in").arg("error", said))
        );
        assert_eq!(submit.ended(Ok::<_, catmail_core::Error>(3)), Some(3));
    }

    #[test]
    fn the_page_starts_with_the_choice_unless_there_is_none() {
        let mut page = SignInPage::new(Vec::new());
        assert_eq!(page.step(), &Step::Password);
        page.back();
        assert_eq!(page.step(), &Step::Password, "nothing to go back to");

        let mut page = SignInPage::new(OAuthProvider::ALL.to_vec());
        assert_eq!(page.step(), &Step::Choose);
        page.with_password();
        page.back();
        assert_eq!(page.step(), &Step::Choose);
    }

    #[test]
    fn one_address_found_adds_the_account_with_it() {
        let mut page = SignInPage::new(vec![OAuthProvider::Google]);
        page.in_browser(OAuthProvider::Google, "https://accounts".into());
        let found = ["alice@gmail.com".to_owned()];
        assert_eq!(
            page.signed_in("alice@gmail.com", &found).as_deref(),
            Some("alice@gmail.com")
        );
        assert_eq!(page.step(), &Step::Adding);
        page.failed("the server said no");
        assert_eq!(page.step(), &Step::Choose);
        assert_eq!(
            page.error(),
            Some(&Text::key("error.sign_in").arg("error", "the server said no"))
        );
        page.in_browser(OAuthProvider::Google, "https://accounts".into());
        assert_eq!(page.error(), None, "a new try clears it");
    }

    #[test]
    fn several_addresses_found_are_chosen_from() {
        let mut page = SignInPage::new(vec![OAuthProvider::Microsoft]);
        let found = ["a@outlook.com".to_owned(), "b@outlook.com".to_owned()];
        assert_eq!(page.signed_in("a@gmail.com", &found), None);
        let Step::Address(choice) = page.step() else {
            panic!("{page:?}");
        };
        assert_eq!(choice.chosen(), Some(0), "the first, preselected");
        assert_eq!(
            choice.note(),
            Text::key("login.address.choose").arg("username", "a@gmail.com")
        );
        page.choose_address(Some(1));
        assert_eq!(page.address_chosen("").as_deref(), Some("b@outlook.com"));

        page.signed_in("a@gmail.com", &found);
        page.choose_address(None);
        assert_eq!(page.address_chosen(" nope "), None);
        assert_eq!(page.error(), Some(&Text::key("login.address.required")));
        assert_eq!(
            page.address_chosen(" c@outlook.fr ").as_deref(),
            Some("c@outlook.fr")
        );
        assert_eq!(page.step(), &Step::Adding);
    }

    #[test]
    fn with_none_found_the_address_is_typed() {
        let mut page = SignInPage::new(vec![OAuthProvider::Microsoft]);
        assert_eq!(page.signed_in("a@gmail.com", &[]), None);
        let Step::Address(choice) = page.step() else {
            panic!("{page:?}");
        };
        assert_eq!(choice.chosen(), None);
        assert_eq!(
            choice.note(),
            Text::key("login.address.none_found").arg("username", "a@gmail.com")
        );
        page.choose_address(Some(0));
        assert_eq!(
            page.address_chosen("a@outlook.com").as_deref(),
            Some("a@outlook.com")
        );
    }
}
