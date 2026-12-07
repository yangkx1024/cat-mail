//! Toolkit-independent models for account sign-in and custom sending-identity forms.
//!
//! Account sign-in starts by choosing either browser OAuth (see
//! `docs/architecture/oauth.md`) or manual password entry. The password form and the
//! extra-identity form share field definitions, validation, and submission state.

/// Re-exported from the engine so the GUI and CLI ask for passwords the same way.
pub use catmail_core::PasswordOf;
use catmail_core::{NewAccount, NewIdentity, OAuthProvider, SecretString, Security, ServerConfig};

use crate::i18n::Text;

/// Transport security options in display order.
pub const SECURITIES: [Security; 3] = [Security::Tls, Security::StartTls, Security::Plain];

pub fn security_label(security: Security) -> Text {
    match security {
        Security::Tls => "TLS".into(),
        Security::StartTls => "STARTTLS".into(),
        Security::Plain => Text::key("login.security_none"),
    }
}

/// Credential and identity fields entered by the user.
#[derive(Debug, Clone)]
pub struct LoginValues {
    pub email: String,
    /// Redacted in `Debug` output.
    pub password: SecretString,
    pub name: String,
    pub username: String,
}

impl LoginValues {
    /// Returns `(email, display_name, username)`, defaulting an empty username to `email`
    /// to match the CLI.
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

/// Server host, port, and security fields entered by the user.
#[derive(Debug, Clone)]
pub struct ServerValues {
    pub host: String,
    pub port: String,
    pub security: Security,
}

impl ServerValues {
    /// Builds a [`ServerConfig`], using `default_port` when the port field is empty.
    /// The engine validates remaining fields such as an empty host.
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

/// Sign-in form fields entered for a new account.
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

/// Form fields entered for an additional sending identity.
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

/// Parses a non-zero TCP port number for server and MCP settings.
pub fn parse_port(text: &str) -> Result<u16, Text> {
    text.trim()
        .parse::<u16>()
        .ok()
        .filter(|&p| p != 0)
        .ok_or(Text::key("login.port_invalid"))
}

/// Tracks whether a form submission is in flight and holds the last error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Submission {
    busy: bool,
    failed: Option<Failed>,
    /// Translation key for failed requests, receiving `%{error}`.
    failure_key: &'static str,
}

/// Reason the previous submission failed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Failed {
    /// Validation failed on the entered values.
    Values(Text),
    /// Engine request failed with this message.
    Request(String),
}

impl Submission {
    /// Creates a submission tracker; `failure_key` formats request errors using
    /// `%{error}` (e.g. `"Couldn't sign in: %{error}"`).
    pub fn new(failure_key: &'static str) -> Self {
        Self {
            busy: false,
            failed: None,
            failure_key,
        }
    }

    /// Starts a submission if none is running. Records `Err` validation failures instead.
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

    /// Completes the active submission, recording `Err` failures and returning `Ok` values.
    pub fn ended<T, E: std::fmt::Display>(&mut self, result: Result<T, E>) -> Option<T> {
        self.busy = false;
        result
            .inspect_err(|e| self.failed = Some(Failed::Request(e.to_string())))
            .ok()
    }

    /// Returns `true` while a submission is running. The engine completes in-flight
    /// requests even if the window closes, so Cancel stays disabled while busy.
    pub fn busy(&self) -> bool {
        self.busy
    }

    /// Returns the error from the last failed submission, if any.
    pub fn error(&self) -> Option<Text> {
        self.failed.as_ref().map(|failed| match failed {
            Failed::Values(problem) => problem.clone(),
            Failed::Request(error) => Text::key(self.failure_key).arg("error", error),
        })
    }
}

/// State machine for the account sign-in flow: provider selection, browser OAuth,
/// sending-address selection, or manual password entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInPage {
    /// OAuth providers supported by this build, shown as buttons.
    providers: Vec<OAuthProvider>,
    step: Step,
    /// Error from the last sign-in attempt, shown above the buttons.
    error: Option<Text>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Initial step showing a button for each provider and one for password sign-in.
    Choose,
    /// Waiting for browser OAuth sign-in at `url` to finish.
    Browser {
        provider: OAuthProvider,
        url: String,
    },
    /// Waiting for the user to choose a sending address when zero or multiple addresses
    /// were discovered.
    Address(AddressChoice),
    /// Verifying login and storing the account in the engine.
    Adding,
    /// Manual IMAP and SMTP password form.
    Password,
}

impl SignInPage {
    /// Starts on provider selection, or goes straight to the password form when no OAuth
    /// providers exist.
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

    /// Returns `true` if the password form can return to the provider selection step.
    pub fn has_choice(&self) -> bool {
        !self.providers.is_empty()
    }

    pub fn with_password(&mut self) {
        self.go(Step::Password);
    }

    /// Returns to provider selection from the password form or a cancelled OAuth attempt,
    /// discarding discovered state.
    pub fn back(&mut self) {
        if self.has_choice() {
            self.go(Step::Choose);
        }
    }

    /// Transitions to browser OAuth sign-in for `provider` at `url`.
    pub fn in_browser(&mut self, provider: OAuthProvider, url: String) {
        self.go(Step::Browser { provider, url });
    }

    /// Handles OAuth completion for `username` with discovered `found` addresses. Returns
    /// the address immediately if only one exists; otherwise prompts the user to choose.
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

    /// Selects the `n`th discovered address, or `None` to enter a custom address.
    pub fn choose_address(&mut self, n: Option<usize>) {
        if let Step::Address(choice) = &mut self.step {
            choice.chosen = n.filter(|&n| n < choice.found.len());
        }
    }

    /// Confirms the selected address (or `other` when custom is chosen), or records a
    /// validation error and returns `None`.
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

    /// Records a sign-in or account-creation failure and returns to provider selection.
    pub fn failed(&mut self, e: impl std::fmt::Display) {
        self.step = Step::Choose;
        self.error = Some(Text::key("error.sign_in").arg("error", e.to_string()));
    }

    fn go(&mut self, step: Step) {
        self.step = step;
        self.error = None;
    }
}

/// Discovered sending addresses for a signed-in OAuth account and the current selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressChoice {
    username: String,
    found: Vec<String>,
    /// Index of the chosen address in `found`, or `None` for custom text input.
    chosen: Option<usize>,
}

impl AddressChoice {
    pub fn found(&self) -> &[String] {
        &self.found
    }

    pub fn chosen(&self) -> Option<usize> {
        self.chosen
    }

    /// Instruction text shown above the address options.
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

/// Label for an OAuth provider button on the sign-in page.
pub fn sign_in_with(provider: OAuthProvider) -> Text {
    Text::key("login.sign_in_with").arg("provider", provider.name())
}

/// Status text shown while browser OAuth is open.
pub fn in_browser(provider: OAuthProvider) -> Text {
    Text::key("login.in_browser").arg("provider", provider.name())
}

/// Dialog title for re-authenticating an account.
pub fn sign_in_again_title(email: &str) -> Text {
    Text::key("login.sign_in_again_title").arg("email", email)
}

/// Dialog title for re-entering an account password.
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
