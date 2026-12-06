//! `catmail account`: adding, listing and removing accounts, and signing in to one again
//! (in the browser, or with its password given again).

mod sign_in;

use std::io::{self, BufRead, IsTerminal};

use anyhow::{Context, Result, bail};
use catmail_core::{
    Account, AccountAuth, ExposeSecret, Identity, MailClient, NewAccount, OAuthProvider,
    SecretString, Security, ServerConfig, Verify,
};
use clap::{Args, Subcommand};

use self::sign_in::Console;
use crate::cmd::resolve_account;
use crate::json::{self, JsonAccount};
use crate::output::{outln, print_accounts};

#[derive(Subcommand)]
pub(crate) enum AccountCommand {
    /// Add an account, once its servers accept the login: with a password and its IMAP
    /// and SMTP servers, or by signing in to Microsoft or Google in the browser (--oauth)
    Add(AddAccount),
    /// List accounts
    List,
    /// Sign in in the browser again to an account that signs in with Microsoft or Google,
    /// once the provider wants it
    Reauth {
        /// Account id or email address
        account: String,
    },
    /// Give an account that signs in with a password its password again, once its server
    /// accepts it: changed at the provider, or missing from this machine's keyring
    Password {
        /// Account id or email address
        account: String,
        #[command(flatten)]
        login: Login,
    },
    /// Remove an account and all local data for it
    Remove {
        /// Account id or email address
        account: String,
    },
}

#[derive(Args)]
// The SMTP server is wanted unless signing in with OAuth, which knows it.
#[command(mut_arg("smtp_host", |a| a.required(false).required_unless_present("oauth")))]
pub(crate) struct AddAccount {
    /// The address to send as [with --oauth: one the account was found to send as,
    /// asked for if there are several]
    #[arg(long, required_unless_present = "oauth")]
    email: Option<String>,
    /// Display name used in the From header [with --oauth: the provider's]
    #[arg(long, conflicts_with = "oauth")]
    name: Option<String>,

    /// Sign in to microsoft or google in the browser, instead of a password and servers.
    /// Where there is no browser, open the address it prints on any machine and paste
    /// back the one the browser ends up on
    #[arg(long, value_name = "PROVIDER", conflicts_with_all = [
        "username", "imap_host", "imap_port", "imap_security", "SmtpServer", "password_stdin",
    ])]
    oauth: Option<OAuthProvider>,

    /// Login name [default: the email address]
    #[arg(long)]
    username: Option<String>,
    #[arg(long, required_unless_present = "oauth")]
    imap_host: Option<String>,
    /// [default: 993 for tls, 143 otherwise]
    #[arg(long)]
    imap_port: Option<u16>,
    /// tls | starttls | plain
    #[arg(long, default_value = "tls")]
    imap_security: Security,

    #[command(flatten)]
    smtp: Option<SmtpServer>,
    #[command(flatten)]
    login: Login,
}

/// What `account add` adds.
enum Adding {
    /// With a password, on these servers.
    Password(NewAccount),
    /// By signing in to the provider, sending as the address if given.
    OAuth(OAuthProvider, Option<String>),
}

impl AddAccount {
    /// What to add, and how: clap has made sure the servers are there without --oauth.
    fn adding(self) -> Result<(Adding, Login)> {
        if let Some(provider) = self.oauth {
            return Ok((Adding::OAuth(provider, self.email), self.login));
        }
        let (Some(email), Some(imap_host), Some(smtp)) = (self.email, self.imap_host, self.smtp)
        else {
            bail!("give the account's address and servers, or sign in with --oauth");
        };
        let new = NewAccount {
            username: self.username.unwrap_or_else(|| email.clone()),
            email,
            display_name: self.name,
            imap: ServerConfig {
                host: imap_host,
                port: self
                    .imap_port
                    .unwrap_or_else(|| self.imap_security.default_imap_port()),
                security: self.imap_security,
            },
            smtp: smtp.config(),
        };
        Ok((Adding::Password(new), self.login))
    }
}

/// The SMTP server of `account add` and `identity add`.
#[derive(Args)]
pub(crate) struct SmtpServer {
    #[arg(long)]
    pub(crate) smtp_host: String,
    /// [default: 465 for tls, 587 for starttls, 25 for plain]
    #[arg(long)]
    pub(crate) smtp_port: Option<u16>,
    /// tls | starttls | plain
    #[arg(long, default_value = "tls")]
    pub(crate) smtp_security: Security,
}

impl SmtpServer {
    pub(crate) fn config(self) -> ServerConfig {
        ServerConfig {
            host: self.smtp_host,
            port: self
                .smtp_port
                .unwrap_or_else(|| self.smtp_security.default_smtp_port()),
            security: self.smtp_security,
        }
    }
}

/// How `account add`, `identity add` and their `password` get the password, and whether
/// they log in first.
#[derive(Args)]
pub(crate) struct Login {
    /// Read the password from the first line of stdin instead of prompting
    #[arg(long)]
    pub(crate) password_stdin: bool,
    /// Skip logging in first, e.g. while offline
    #[arg(long)]
    pub(crate) no_verify: bool,
}

impl Login {
    pub(crate) fn verify(&self) -> Verify {
        if self.no_verify {
            Verify::Skip
        } else {
            Verify::Login
        }
    }

    /// The `what` added, with a hint about `--no-verify` if it failed after logging in.
    pub(crate) fn added<T>(&self, what: &str, added: catmail_core::Result<T>) -> Result<T> {
        if self.no_verify {
            return Ok(added?);
        }
        added.with_context(|| {
            format!("the {what} wasn't added (--no-verify adds it without logging in)")
        })
    }

    /// The password stored, with a hint about `--no-verify` if it wasn't after logging
    /// in.
    pub(crate) fn stored(&self, stored: catmail_core::Result<()>) -> Result<()> {
        if self.no_verify {
            return Ok(stored?);
        }
        stored.context("the password wasn't changed (--no-verify stores it without logging in)")
    }
}

pub(crate) async fn account(client: &MailClient, cmd: AccountCommand, json: bool) -> Result<()> {
    match cmd {
        AccountCommand::Add(args) => match args.adding()? {
            (Adding::OAuth(provider, email), login) => {
                let console = &mut Console::stdin();
                add_oauth(client, provider, email, &login, console, json).await?;
            }
            (Adding::Password(new), login) => {
                let password = read_password(&new.email, login.password_stdin)?;
                add(client, new, password, &login, json).await?;
            }
        },
        AccountCommand::List => {
            let mut accounts = Vec::new();
            for account in client.list_accounts().await? {
                accounts.push(with_identities(client, account).await?);
            }
            if json {
                let list: Vec<_> = accounts
                    .iter()
                    .map(|(a, identities)| JsonAccount::new(a, identities))
                    .collect();
                json::print_keyed("accounts", &list)?;
            } else {
                print_accounts(&accounts)?;
            }
        }
        AccountCommand::Reauth { account } => {
            let account = resolve_account(client, &account).await?;
            reauth(client, &account, &mut Console::stdin()).await?;
            if !json {
                outln!(
                    "Signed in to account {} ({}) again",
                    account.id,
                    account.email
                )?;
            }
        }
        AccountCommand::Password { account, login } => {
            let account = resolve_account(client, &account).await?;
            takes_password(&account)?;
            let password = read_password(&account.email, login.password_stdin)?;
            set_password(client, &account, password, &login).await?;
            if !json {
                outln!(
                    "Changed the password of account {} ({})",
                    account.id,
                    account.email
                )?;
            }
        }
        AccountCommand::Remove { account } => {
            let account = resolve_account(client, &account).await?;
            // As it was: it is gone afterwards.
            let (account, identities) = with_identities(client, account).await?;
            client.remove_account(account.id).await?;
            if json {
                json::print_keyed("account", &JsonAccount::new(&account, &identities))?;
            } else {
                outln!("Removed account {} ({})", account.id, account.email)?;
            }
        }
    }
    Ok(())
}

/// Logs in first, unless told not to, so that a mistyped password leaves nothing
/// behind: no account, no keyring entry.
async fn add(
    client: &MailClient,
    new: NewAccount,
    password: SecretString,
    login: &Login,
    json: bool,
) -> Result<()> {
    let added = client.add_account(new, password, login.verify()).await;
    let account = login.added("account", added)?;
    print_added(client, account, json).await
}

/// Signs in to `provider` in the browser, and adds the account, sending as `email` or as
/// one of the addresses it was found to send as.
async fn add_oauth(
    client: &MailClient,
    provider: OAuthProvider,
    email: Option<String>,
    login: &Login,
    console: &mut Console,
    json: bool,
) -> Result<()> {
    // The address fills in the provider's page: an alias signs in too.
    let sign_in = client.oauth_sign_in(provider, email.clone()).await?;
    let grant = console.signed_in(sign_in).await?;
    let email = console.send_as(&grant, email).await?;
    let added = client
        .add_oauth_account(grant, Some(email), login.verify())
        .await;
    let account = login.added("account", added)?;
    print_added(client, account, json).await
}

async fn print_added(client: &MailClient, account: Account, json: bool) -> Result<()> {
    if json {
        let (account, identities) = with_identities(client, account).await?;
        json::print_keyed("account", &JsonAccount::new(&account, &identities))?;
    } else {
        outln!("Added account {} ({})", account.id, account.email)?;
    }
    Ok(())
}

/// Signs in to `account` again in the browser, as the account's login name.
async fn reauth(client: &MailClient, account: &Account, console: &mut Console) -> Result<()> {
    let sign_in = client.oauth_sign_in_again(account.id).await?;
    let grant = console.signed_in(sign_in).await?;
    Ok(client.reauthorize(account.id, grant).await?)
}

/// The command that gives the account's own login again: its password, or signing in to
/// its provider.
pub(crate) fn login_again(account: &Account) -> String {
    let command = match account.auth {
        AccountAuth::Password => "password",
        AccountAuth::OAuth(_) => "reauth",
    };
    format!("catmail account {command} {}", account.id)
}

/// Fails, before a password is asked for, for an account that signs in with a provider.
fn takes_password(account: &Account) -> Result<()> {
    if let AccountAuth::OAuth(provider) = account.auth {
        bail!(
            "{} signs in with {}, not with a password; `{}` signs in to it again",
            account.email,
            provider.name(),
            login_again(account)
        );
    }
    Ok(())
}

/// Logs in to the IMAP server with it first, unless told not to, so that a mistyped one
/// doesn't take the place of the one stored.
async fn set_password(
    client: &MailClient,
    account: &Account,
    password: SecretString,
    login: &Login,
) -> Result<()> {
    let stored = client
        .set_account_password(account.id, password, login.verify())
        .await;
    login.stored(stored)
}

async fn with_identities(
    client: &MailClient,
    account: Account,
) -> Result<(Account, Vec<Identity>)> {
    let identities = client.list_identities(account.id).await?;
    Ok((account, identities))
}

pub(crate) fn read_password(email: &str, from_stdin: bool) -> Result<SecretString> {
    let password = if from_stdin {
        let mut line = String::new();
        io::stdin().lock().read_line(&mut line)?;
        // Trimmed in place, so no copy is left behind unzeroed.
        let len = line.trim_end_matches(['\r', '\n']).len();
        line.truncate(len);
        SecretString::from(line)
    } else {
        if !io::stdin().is_terminal() {
            bail!("stdin is not a terminal; use --password-stdin to pipe the password");
        }
        rpassword::prompt_password(format!("Password for {email}: "))?.into()
    };
    if password.expose_secret().is_empty() {
        bail!("password must not be empty");
    }
    Ok(password)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use catmail_core::test_support::{OAuthFakes, PERSONAL_TENANT, TestSecrets, client_builder};
    use catmail_testkit::{
        FakeImap, FakeSmtp, FakeTokenEndpoint, ServerState, SmtpState, form_value,
    };
    use tokio::sync::mpsc;

    use super::*;
    use crate::test_support::client;

    /// What `catmail account add …` parses to, or clap's error.
    fn parse(args: &[&str]) -> Result<AddAccount, clap::Error> {
        #[derive(clap::Parser)]
        struct Cli {
            #[command(subcommand)]
            command: AccountCommand,
        }
        let args = ["catmail", "add"].iter().chain(args);
        match <Cli as clap::Parser>::try_parse_from(args)?.command {
            AccountCommand::Add(add) => Ok(add),
            _ => unreachable!(),
        }
    }

    fn with_password(args: AddAccount) -> (NewAccount, Login) {
        match args.adding().unwrap() {
            (Adding::Password(new), login) => (new, login),
            (Adding::OAuth(..), _) => panic!("not with a password"),
        }
    }

    /// Adds alice@example.com with `password`, on the servers on these ports.
    async fn add_alice(
        client: &MailClient,
        (imap, smtp): (u16, u16),
        password: &str,
        no_verify: bool,
    ) -> Result<()> {
        let (imap, smtp) = (imap.to_string(), smtp.to_string());
        let mut args = vec![
            "--email",
            "alice@example.com",
            "--username",
            "alice",
            "--imap-host",
            "127.0.0.1",
            "--imap-port",
            &imap,
            "--imap-security",
            "plain",
            "--smtp-host",
            "127.0.0.1",
            "--smtp-port",
            &smtp,
            "--smtp-security",
            "plain",
        ];
        if no_verify {
            args.push("--no-verify");
        }
        let (new, login) = with_password(parse(&args).unwrap());
        add(client, new, password.into(), &login, false).await
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn wrong_password_adds_nothing() {
        let fake = FakeImap::start(ServerState::new("alice", "pw")).await;
        let smtp = FakeSmtp::start(SmtpState::new("alice", "pw")).await;
        let dir = tempfile::tempdir().unwrap();
        let (client, secrets) = client(dir.path());
        let ports = (fake.port(), smtp.port());

        let err = add_alice(&client, ports, "typo", false).await.unwrap_err();
        assert!(format!("{err:#}").contains("--no-verify"), "{err:#}");
        // Nor does a server for sending that doesn't take it.
        smtp.state().faults.reject_login = true;
        let err = add_alice(&client, ports, "pw", false).await.unwrap_err();
        assert!(format!("{err:#}").contains("SMTP"), "{err:#}");
        assert!(client.list_accounts().await.unwrap().is_empty());
        assert_eq!(secrets.writes(), 0);

        smtp.state().faults.reject_login = false;
        add_alice(&client, ports, "pw", false).await.unwrap();
        assert_eq!(client.list_accounts().await.unwrap().len(), 1);

        // Without asking the server, as before.
        client
            .remove_account(client.list_accounts().await.unwrap()[0].id)
            .await
            .unwrap();
        drop(fake);
        add_alice(&client, (1, 1), "typo", true).await.unwrap();
        assert_eq!(client.list_accounts().await.unwrap().len(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_password_changed_at_the_provider_is_given_again() {
        let fake = FakeImap::start(ServerState::new("alice", "pw")).await;
        let smtp = FakeSmtp::start(SmtpState::new("alice", "pw")).await;
        let dir = tempfile::tempdir().unwrap();
        let (client, secrets) = client(dir.path());
        add_alice(&client, (fake.port(), smtp.port()), "pw", false)
            .await
            .unwrap();
        let account = client.list_accounts().await.unwrap().remove(0);
        takes_password(&account).unwrap();
        assert_eq!(login_again(&account), "catmail account password 1");
        {
            let mut state = fake.state();
            state.password = "newer".into();
            state.drop_open_connections();
        }
        assert!(client.sync_account(account.id).await.is_err());

        let err = set_password(&client, &account, "typo".into(), &VERIFY)
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("--no-verify"), "{err:#}");
        assert_eq!(secrets.values(), ["pw"]);
        set_password(&client, &account, "newer".into(), &VERIFY)
            .await
            .unwrap();
        assert_eq!(secrets.values(), ["newer"]);
        client.sync_account(account.id).await.unwrap();

        // Without asking the server.
        let offline = Login {
            password_stdin: true,
            no_verify: true,
        };
        set_password(&client, &account, "typo".into(), &offline)
            .await
            .unwrap();
        assert_eq!(secrets.values(), ["typo"]);
    }

    #[test]
    fn oauth_takes_the_place_of_the_password_and_the_servers() {
        let add = parse(&["--oauth", "microsoft"]).unwrap();
        assert_eq!(add.oauth, Some(OAuthProvider::Microsoft));
        let add = parse(&["--oauth", "google", "--email", "a@gmail.com", "--no-verify"]).unwrap();
        assert_eq!(add.email.as_deref(), Some("a@gmail.com"));
        for extra in [
            &["--imap-host", "x"][..],
            &["--smtp-port", "25"],
            &["--imap-security", "plain"],
            &["--username", "a"],
            &["--password-stdin"],
            &["--name", "A"],
        ] {
            let args = [&["--oauth", "google"][..], extra].concat();
            let err = parse(&args).err().unwrap();
            let conflict = clap::error::ErrorKind::ArgumentConflict;
            assert_eq!(err.kind(), conflict, "{args:?}");
        }
        let err = parse(&["--email", "a@example.com", "--imap-host", "x"])
            .err()
            .unwrap();
        assert_eq!(err.kind(), clap::error::ErrorKind::MissingRequiredArgument);
        assert!(err.to_string().contains("--smtp-host"), "{err}");
        let add = parse(&["--email", "a@b.c", "--imap-host", "x", "--smtp-host", "y"]).unwrap();
        with_password(add);
    }

    /// Fake servers taking an access token for alice@example.com, as `provider`'s would,
    /// and a client signing in to them against [`OAuthFakes`].
    struct OAuthEnv {
        oauth: OAuthFakes,
        client: MailClient,
        _servers: (FakeImap, FakeSmtp, tempfile::TempDir),
    }

    async fn oauth_env(provider: OAuthProvider) -> OAuthEnv {
        let fake = FakeImap::start(OAuthFakes::imap()).await;
        let smtp = FakeSmtp::start(OAuthFakes::smtp()).await;
        let oauth = OAuthFakes::start(provider).await;
        let dir = tempfile::tempdir().unwrap();
        let builder = client_builder(dir.path(), Arc::new(TestSecrets::default()));
        let builder = oauth.sign_in_against(builder, fake.port(), smtp.port());
        let client = builder.open().unwrap();
        OAuthEnv {
            oauth,
            client,
            _servers: (fake, smtp, dir),
        }
    }

    /// The user at the terminal: gets the address opened in the browser, and types.
    struct User {
        lines: mpsc::UnboundedSender<String>,
        opened: mpsc::UnboundedReceiver<String>,
    }

    fn console(interactive: bool) -> (Console, User) {
        let (lines, typed) = mpsc::unbounded_channel();
        let (open, opened) = mpsc::unbounded_channel();
        let console = Console::answering(typed, interactive, open);
        (console, User { lines, opened })
    }

    impl User {
        /// Signs in on the provider's page, the browser going back to this machine.
        async fn in_the_browser(&mut self, endpoint: &FakeTokenEndpoint) {
            let url = self.opened.recv().await.unwrap();
            endpoint.approve_in_the_browser(&url).await;
        }

        /// Signs in on another machine, pasting the address the browser ends up on after
        /// `before`; then types `after`.
        async fn pasting(&mut self, endpoint: &FakeTokenEndpoint, before: &[&str], after: &[&str]) {
            let url = self.opened.recv().await.unwrap();
            let back = endpoint.approve(&url);
            let lines = before
                .iter()
                .copied()
                .chain([back.as_str()])
                .chain(after.iter().copied());
            for line in lines {
                self.lines.send(line.to_owned()).unwrap();
            }
        }
    }

    const VERIFY: Login = Login {
        password_stdin: false,
        no_verify: false,
    };

    #[tokio::test(flavor = "multi_thread")]
    async fn signing_in_from_another_machine_and_again_in_the_browser() {
        let env = oauth_env(OAuthProvider::Google).await;
        let (mut console, mut user) = console(false);
        let (added, ()) = tokio::join!(
            add_oauth(
                &env.client,
                env.oauth.provider,
                None,
                &VERIFY,
                &mut console,
                true
            ),
            user.pasting(&env.oauth.endpoint, &["", "not the address"], &[]),
        );
        added.unwrap();
        let account = env.client.list_accounts().await.unwrap().remove(0);
        assert_eq!(account.email, "alice@example.com");
        assert_eq!(account.auth.as_str(), "google");

        let (again, ()) = tokio::join!(
            reauth(&env.client, &account, &mut console),
            user.in_the_browser(&env.oauth.endpoint),
        );
        again.unwrap();
        let err = takes_password(&account).unwrap_err().to_string();
        assert!(
            err.contains("Google") && err.contains("account reauth 1"),
            "{err}"
        );
        let codes = env
            .oauth
            .endpoint
            .state()
            .requests
            .iter()
            .filter(|form| form_value(form, "grant_type") == Some("authorization_code"))
            .count();
        assert_eq!(codes, 2);

        let other = parse(&["--email", "b@b.c", "--imap-host", "x", "--smtp-host", "y"]);
        let (new, _) = with_password(other.unwrap());
        let login = Login {
            no_verify: true,
            ..VERIFY
        };
        add(&env.client, new, "pw".into(), &login, false)
            .await
            .unwrap();
        let password = env.client.list_accounts().await.unwrap().remove(1);
        let err = reauth(&env.client, &password, &mut console)
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("doesn't sign in with OAuth"),
            "{err:#}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_address_to_send_as_is_asked_for_among_those_found() {
        let env = oauth_env(OAuthProvider::Microsoft).await;
        env.oauth.endpoint.state().id_claims =
            format!(r#"{{"preferred_username":"alice@example.com","tid":"{PERSONAL_TENANT}"}}"#);
        env.oauth.graph.state().profile_emails =
            vec!["alice@outlook.com".into(), "al@hotmail.com".into()];
        let add = async |interactive: bool, email: Option<&str>, typed: &[&str]| {
            let (mut console, mut user) = console(interactive);
            let email = email.map(str::to_owned);
            let (added, ()) = tokio::join!(
                add_oauth(
                    &env.client,
                    env.oauth.provider,
                    email,
                    &VERIFY,
                    &mut console,
                    false
                ),
                user.pasting(&env.oauth.endpoint, &[], typed),
            );
            added.unwrap();
            let account = env.client.list_accounts().await.unwrap().remove(0);
            env.client.remove_account(account.id).await.unwrap();
            account.email
        };
        assert_eq!(add(true, None, &["3", "2"]).await, "al@hotmail.com");
        assert_eq!(add(true, None, &[""]).await, "alice@outlook.com");
        assert_eq!(add(true, None, &["al@outlook.fr"]).await, "al@outlook.fr");
        assert_eq!(
            add(false, None, &[]).await,
            "alice@outlook.com",
            "the first, unasked"
        );
        assert_eq!(
            add(true, Some("al@hotmail.com"), &[]).await,
            "al@hotmail.com",
            "as given, unasked"
        );
    }
}
