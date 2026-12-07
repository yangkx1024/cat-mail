//! `catmail identity`: manage additional sending addresses (each with its own SMTP
//! server) and resolve `--from` targets.

use anyhow::{Context, Result, bail};
use catmail_core::{
    Account, AccountId, Draft, Identity, IdentityId, MailClient, NewIdentity, SecretString,
};
use clap::{Args, Subcommand, ValueEnum};

use crate::cmd::account::{Login, SmtpServer, login_again, read_password};
use crate::cmd::one_account;
use crate::json::{self, JsonIdentity};
use crate::output::{outln, print_identities};

#[derive(Subcommand)]
pub(crate) enum IdentityCommand {
    /// Add an address to send as through a custom SMTP server (verified against the
    /// server first)
    Add(AddIdentity),
    /// List an account's identities
    List {
        /// Account ID or email address [default: the only account]
        #[arg(short, long)]
        account: Option<String>,
    },
    /// Make an identity the default for new messages
    Default {
        /// Identity ID, as shown by `catmail identity list`
        id: i64,
    },
    /// Update an identity's display name in the From header (re-uploads its drafts)
    Name {
        /// Identity ID, as shown by `catmail identity list`
        id: i64,
        /// Display name; omit or pass empty to use the bare address
        name: Option<String>,
    },
    /// Update the password or API key for an identity that uses its own SMTP login
    /// (verified against the server first)
    Password {
        /// Identity ID, as shown by `catmail identity list`
        id: i64,
        #[command(flatten)]
        login: Login,
    },
    /// Remove a non-default identity (its drafts revert to the default identity)
    Rm {
        /// Identity ID, as shown by `catmail identity list`
        id: i64,
    },
    /// Configure whether this identity's SMTP server auto-saves sent mail to Sent (e.g.
    /// Gmail does), to avoid duplicate copies
    SavesSent {
        /// Identity ID, as shown by `catmail identity list`
        id: i64,
        /// `auto` infers this automatically (yes for Gmail's SMTP using account credentials)
        saves: SavesSent,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum SavesSent {
    Yes,
    No,
    Auto,
}

impl SavesSent {
    fn setting(self) -> Option<bool> {
        match self {
            Self::Yes => Some(true),
            Self::No => Some(false),
            Self::Auto => None,
        }
    }
}

#[derive(Args)]
pub(crate) struct AddIdentity {
    /// Account ID or email address [default: the only account]
    #[arg(short, long)]
    account: Option<String>,
    /// Email address for the From header
    #[arg(long)]
    email: String,
    /// Display name for the From header
    #[arg(long)]
    name: Option<String>,
    /// SMTP login username [default: the email address]
    #[arg(long)]
    username: Option<String>,

    #[command(flatten)]
    smtp: SmtpServer,
    #[command(flatten)]
    login: Login,
}

pub(crate) async fn identity(client: &MailClient, cmd: IdentityCommand, json: bool) -> Result<()> {
    match cmd {
        IdentityCommand::Add(args) => {
            let account = one_account(client, args.account.as_deref()).await?;
            let password = read_password(&args.email, args.login.password_stdin)?;
            add(client, &account, args, password, json).await?;
        }
        IdentityCommand::List { account } => {
            let account = one_account(client, account.as_deref()).await?;
            let identities = client.list_identities(account.id).await?;
            if json {
                let list: Vec<_> = identities
                    .iter()
                    .map(|i| JsonIdentity::new(i, &account))
                    .collect();
                json::print_keyed("identities", &list)?;
            } else {
                print_identities(&account, &identities)?;
            }
        }
        IdentityCommand::Default { id } => {
            client.set_default_identity(IdentityId(id)).await?;
            if !json {
                outln!("Identity {id} is the default now.")?;
            }
        }
        IdentityCommand::Name { id, name } => {
            client
                .set_identity_name(IdentityId(id), name.as_deref())
                .await?;
            if !json {
                outln!("Updated identity {id}.")?;
            }
        }
        IdentityCommand::Password { id, login } => {
            let identity = with_own_login(client, id).await?;
            let password = read_password(&identity.email, login.password_stdin)?;
            set_password(client, &identity, password, &login).await?;
            if !json {
                outln!("Changed the password of identity {id} ({})", identity.email)?;
            }
        }
        IdentityCommand::Rm { id } => {
            client.remove_identity(IdentityId(id)).await?;
            if !json {
                outln!("Removed identity {id}.")?;
            }
        }
        IdentityCommand::SavesSent { id, saves } => {
            client
                .set_identity_saves_sent(IdentityId(id), saves.setting())
                .await?;
            if !json {
                outln!("Updated identity {id}.")?;
            }
        }
    }
    Ok(())
}

/// Verifies SMTP credentials before persisting unless `--no-verify` is set.
async fn add(
    client: &MailClient,
    account: &Account,
    args: AddIdentity,
    password: SecretString,
    json: bool,
) -> Result<()> {
    let new = NewIdentity {
        username: args.username.unwrap_or_else(|| args.email.clone()),
        email: args.email,
        display_name: args.name,
        smtp: args.smtp.config(),
    };
    let added = client
        .add_identity(account.id, new, password, args.login.verify())
        .await;
    let identity = args.login.added("identity", added)?;
    if json {
        json::print_keyed("identity", &JsonIdentity::new(&identity, account))?;
    } else {
        outln!(
            "Added identity {} ({}) to {}",
            identity.id,
            identity.email,
            account.email
        )?;
    }
    Ok(())
}

/// Looks up identity `id` across accounts and ensures it has its own SMTP credentials
/// before prompting for a password.
async fn with_own_login(client: &MailClient, id: i64) -> Result<Identity> {
    for account in client.list_accounts().await? {
        let identities = client.list_identities(account.id).await?;
        let Some(identity) = identities.into_iter().find(|i| i.id.0 == id) else {
            continue;
        };
        if !identity.own_login {
            bail!(
                "identity {id} ({}) sends with its account's login; see `{}`",
                identity.email,
                login_again(&account)
            );
        }
        return Ok(identity);
    }
    bail!("no identity {id}; see `catmail identity list`")
}

/// Verifies the new password against SMTP before updating the keyring unless
/// `--no-verify` is set.
async fn set_password(
    client: &MailClient,
    identity: &Identity,
    password: SecretString,
    login: &Login,
) -> Result<()> {
    let stored = client
        .set_identity_password(identity.id, password, login.verify())
        .await;
    login.stored(stored)
}

/// Resolves `--from` within `account` by ID or email address (see
/// [`MailClient::identity_by_address`]).
pub(crate) async fn resolve_from(
    client: &MailClient,
    account: AccountId,
    from: &str,
) -> Result<IdentityId> {
    let from = from.trim();
    let found = match from.parse::<i64>() {
        Ok(id) => client
            .list_identities(account)
            .await?
            .into_iter()
            .find(|i| i.id.0 == id)
            .map(|i| i.id),
        Err(_) => client.identity_by_address(account, from).await?,
    };
    found.with_context(|| {
        format!("account {account} has no identity `{from}`; see `catmail identity list`")
    })
}

/// Resolves `--from` among identities permitted for `draft` ([`MailClient::draft_senders`]),
/// checking the draft's current account first when matching by address.
pub(crate) async fn resolve_draft_from(
    client: &MailClient,
    draft: &Draft,
    from: &str,
) -> Result<IdentityId> {
    let from = from.trim();
    let senders = client.draft_senders(draft.id).await?;
    let found = match from.parse::<i64>() {
        Ok(id) => senders.iter().find(|i| i.id.0 == id).map(|i| i.id),
        Err(_) => {
            let mut accounts = vec![draft.account_id];
            for sender in &senders {
                if !accounts.contains(&sender.account_id) {
                    accounts.push(sender.account_id);
                }
            }
            let mut found = None;
            for account in accounts {
                found = client.identity_by_address(account, from).await?;
                if found.is_some() {
                    break;
                }
            }
            found
        }
    };
    found.with_context(|| {
        format!(
            "draft {} can't be sent as `{from}` (a reply goes from its own account only); \
             see `catmail identity list`",
            draft.id
        )
    })
}

#[cfg(test)]
mod tests {
    use catmail_core::Security;
    use catmail_testkit::{FakeImap, FakeSmtp, ServerState, SmtpState};

    use super::*;
    use crate::test_support::synced_with_smtp;

    fn args(port: u16, no_verify: bool) -> AddIdentity {
        AddIdentity {
            account: None,
            email: "news@example.org".into(),
            name: None,
            username: Some("resend".into()),
            smtp: SmtpServer {
                smtp_host: "127.0.0.1".into(),
                smtp_port: Some(port),
                smtp_security: Security::Plain,
            },
            login: Login {
                password_stdin: true,
                no_verify,
            },
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn wrong_password_adds_nothing_and_from_finds_what_was_added() {
        let fake = FakeImap::start(ServerState::new("alice", "pw")).await;
        let smtp = FakeSmtp::start(SmtpState::new("resend", "key")).await;
        let dir = tempfile::tempdir().unwrap();
        let (client, account) = synced_with_smtp(&fake, smtp.port(), dir.path()).await;
        let account = client.get_account(account).await.unwrap().unwrap();

        let err = add(
            &client,
            &account,
            args(smtp.port(), false),
            "typo".into(),
            false,
        )
        .await
        .unwrap_err();
        assert!(format!("{err:#}").contains("--no-verify"), "{err:#}");
        let only_own = client.list_identities(account.id).await.unwrap();
        assert_eq!(only_own.len(), 1, "only the one made with the account");

        add(
            &client,
            &account,
            args(smtp.port(), false),
            "key".into(),
            false,
        )
        .await
        .unwrap();
        let identities = client.list_identities(account.id).await.unwrap();
        let (own, identity) = (&identities[0], &identities[1]);

        // Update the identity's password after rotating it on the SMTP server.
        let found = with_own_login(&client, identity.id.0).await.unwrap();
        assert_eq!(found.email, "news@example.org");
        smtp.state().password = "newer-key".into();
        let login = args(smtp.port(), false).login;
        let err = set_password(&client, &found, "typo".into(), &login)
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("--no-verify"), "{err:#}");
        set_password(&client, &found, "newer-key".into(), &login)
            .await
            .unwrap();
        let err = with_own_login(&client, own.id.0).await.unwrap_err();
        assert!(err.to_string().contains("account password 1"), "{err}");
        let err = with_own_login(&client, 99).await.unwrap_err();
        assert!(err.to_string().contains("no identity 99"), "{err}");
        for from in ["News@example.org", &identity.id.to_string()] {
            assert_eq!(
                resolve_from(&client, account.id, from).await.unwrap(),
                identity.id
            );
        }
        assert_eq!(
            resolve_from(&client, account.id, "ALICE@example.com")
                .await
                .unwrap(),
            own.id
        );
        assert!(
            resolve_from(&client, account.id, "other@example.org")
                .await
                .is_err()
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn saves_sent_is_set_and_put_back_to_a_guess() {
        let fake = FakeImap::start(ServerState::new("alice", "pw")).await;
        let smtp = FakeSmtp::start(SmtpState::new("alice", "pw")).await;
        let dir = tempfile::tempdir().unwrap();
        let (client, account) = synced_with_smtp(&fake, smtp.port(), dir.path()).await;
        let own = client.list_identities(account).await.unwrap()[0].id;
        for (saves, expected) in [
            (SavesSent::Yes, Some(true)),
            (SavesSent::No, Some(false)),
            (SavesSent::Auto, None),
        ] {
            let cmd = IdentityCommand::SavesSent { id: own.0, saves };
            identity(&client, cmd, true).await.unwrap();
            let identities = client.list_identities(account).await.unwrap();
            assert_eq!(identities[0].saves_sent, expected);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn name_is_set_and_taken_off() {
        let fake = FakeImap::start(ServerState::new("alice", "pw")).await;
        let smtp = FakeSmtp::start(SmtpState::new("alice", "pw")).await;
        let dir = tempfile::tempdir().unwrap();
        let (client, account) = synced_with_smtp(&fake, smtp.port(), dir.path()).await;
        let own = client.list_identities(account).await.unwrap()[0].id;
        for name in [Some("Alice"), None] {
            let cmd = IdentityCommand::Name {
                id: own.0,
                name: name.map(Into::into),
            };
            identity(&client, cmd, true).await.unwrap();
            let identities = client.list_identities(account).await.unwrap();
            assert_eq!(identities[0].display_name.as_deref(), name);
        }
    }
}
