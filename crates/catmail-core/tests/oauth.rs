//! Accounts that sign in with OAuth, against a fake token endpoint and fake IMAP and SMTP
//! servers that take its access token (XOAUTH2). The browser is played by hand: the
//! endpoint's `approve` says where the authorization page would send it back to.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use catmail_core::test_support::{PERSONAL_TENANT, local_client_secret, local_oauth_setup};
use catmail_core::{
    AccountAuth, AccountId, Config, DraftBody, DraftContent, Error, ErrorKind, MailClient,
    MemorySecrets, OAuthGrant, OAuthProvider, OutboxStatus, SecretStore, SecretString, SignIn,
    Verify,
};
use catmail_testkit::{
    FakeGraph, FakeImap, FakeMailbox, FakeSmtp, FakeTokenEndpoint, ServerState, SmtpState, browse,
    form_value,
};
use common::{addr, counts};
use tokio::net::TcpStream;
use tokio::runtime::Handle;

/// The login name in the fake ID token.
const USER: &str = "alice@example.com";
/// The access token the fake servers take, and the endpoint hands out.
const TOKEN: &str = "good-token";
/// Microsoft Graph, in a scope.
const GRAPH: &str = "graph.microsoft.com";
/// A token request for Graph.
fn for_graph(form: &[(String, String)]) -> bool {
    form_value(form, "scope").is_some_and(|scope| scope.contains(GRAPH))
}

struct OAuthEnv {
    provider: OAuthProvider,
    fake: FakeImap,
    smtp: FakeSmtp,
    endpoint: FakeTokenEndpoint,
    /// Microsoft's, taking [`TOKEN`] too.
    graph: FakeGraph,
    client: MailClient,
    secrets: Arc<Keyring>,
    dir: tempfile::TempDir,
}

/// The keyring, which can hold up writes as one waiting on the user to unlock it does.
#[derive(Default)]
struct Keyring {
    secrets: MemorySecrets,
    /// Writes, made on a blocking thread, wait while a test holds it.
    gate: tokio::sync::Mutex<()>,
    /// Writes begun, and done.
    writing: AtomicUsize,
    written: AtomicUsize,
}

impl Keyring {
    fn values(&self) -> Vec<String> {
        self.secrets.values()
    }
}

impl SecretStore for Keyring {
    fn set(&self, key: &str, secret: &SecretString) -> catmail_core::Result<()> {
        self.writing.fetch_add(1, Ordering::SeqCst);
        drop(self.gate.blocking_lock());
        let set = self.secrets.set(key, secret);
        self.written.fetch_add(1, Ordering::SeqCst);
        set
    }

    fn get(&self, key: &str) -> catmail_core::Result<Option<SecretString>> {
        self.secrets.get(key)
    }

    fn delete(&self, key: &str) -> catmail_core::Result<()> {
        self.secrets.delete(key)
    }
}

/// Fake servers taking [`TOKEN`] for [`USER`], and a token endpoint behaving as
/// `provider`'s: Google wants its secret, Microsoft replaces the refresh token with each
/// refresh.
async fn oauth_env(provider: OAuthProvider) -> OAuthEnv {
    let mut state = ServerState::new(USER, TOKEN);
    state.faults.auth_xoauth2 = true;
    state.inbox().append_simple("hello");
    state
        .mailboxes
        .push(FakeMailbox::new("Sent").with_attribute("\\Sent"));
    let mut smtp = SmtpState::new(USER, TOKEN);
    smtp.faults.auth_mechanisms = vec!["XOAUTH2"];
    let fake = FakeImap::start(state).await;
    let smtp = FakeSmtp::start(smtp).await;
    let endpoint = FakeTokenEndpoint::start("catmail", local_client_secret(provider)).await;
    {
        let mut state = endpoint.state();
        state.access_token = Some(TOKEN.into());
        state.rotate = provider == OAuthProvider::Microsoft;
    }
    let graph = FakeGraph::start(TOKEN).await;
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(Keyring::default());
    OAuthEnv {
        provider,
        client: open(&dir, &secrets, provider, &endpoint, &graph, &fake, &smtp),
        fake,
        smtp,
        endpoint,
        graph,
        secrets,
        dir,
    }
}

fn open(
    dir: &tempfile::TempDir,
    secrets: &Arc<Keyring>,
    provider: OAuthProvider,
    endpoint: &FakeTokenEndpoint,
    graph: &FakeGraph,
    fake: &FakeImap,
    smtp: &FakeSmtp,
) -> MailClient {
    let setup = local_oauth_setup(
        provider,
        endpoint.url(),
        graph.url(),
        fake.port(),
        smtp.port(),
    );
    MailClient::builder(Config::with_data_dir(dir.path()))
        .runtime(Handle::current())
        .secrets(secrets.clone())
        .oauth_setup(provider, setup)
        .open()
        .unwrap()
}

impl OAuthEnv {
    /// Closes the client and opens it again: the access token it kept in memory is gone.
    async fn reopen(&mut self) {
        let closed = self.client.closed();
        self.client.shut_down();
        closed.await;
        self.client = open(
            &self.dir,
            &self.secrets,
            self.provider,
            &self.endpoint,
            &self.graph,
            &self.fake,
            &self.smtp,
        );
    }

    /// Signs in to add an account.
    async fn sign_in(&self) -> OAuthGrant {
        let sign_in = self
            .client
            .oauth_sign_in(self.provider, Some(USER.into()))
            .await
            .unwrap();
        self.approve(sign_in).await
    }

    /// Signs in to `account` again.
    async fn sign_in_again(&self, account: AccountId) -> OAuthGrant {
        let sign_in = self.client.oauth_sign_in_again(account).await.unwrap();
        assert_eq!(sign_in.provider(), self.provider);
        self.approve(sign_in).await
    }

    /// In the "browser": the page approves, and the browser goes back to the listener.
    async fn approve(&self, sign_in: SignIn) -> OAuthGrant {
        assert!(
            sign_in.url().contains("login_hint=alice%40example.com"),
            "{}",
            sign_in.url()
        );
        let back = self.endpoint.approve(sign_in.url());
        let (grant, page) = tokio::join!(sign_in.finish(), browse(&back));
        assert!(page.starts_with("HTTP/1.1 200"), "{page}");
        grant.unwrap()
    }

    async fn add(&self) -> AccountId {
        let grant = self.sign_in().await;
        self.client
            .add_oauth_account(grant, None, Verify::Login)
            .await
            .unwrap()
            .id
    }

    /// How many of the endpoint's requests `wanted` takes, by their form.
    fn requests(&self, wanted: impl Fn(&[(String, String)]) -> bool) -> usize {
        let state = self.endpoint.state();
        state.requests.iter().filter(|form| wanted(form)).count()
    }

    /// How many times the endpoint was asked to refresh for IMAP and SMTP: not for
    /// Graph, once as a Microsoft account is added.
    fn refreshes(&self) -> usize {
        self.requests(|form| {
            form_value(form, "grant_type") == Some("refresh_token") && !for_graph(form)
        })
    }

    /// How many times the endpoint was asked for a token for Graph.
    fn graph_tokens(&self) -> usize {
        self.requests(for_graph)
    }

    /// The servers take `token` from now on, and the endpoint hands it out.
    fn new_token(&self, token: &str) {
        self.fake.state().password = token.into();
        self.smtp.state().password = token.into();
        self.endpoint.state().access_token = Some(token.into());
    }

    fn stored_refresh_tokens(&self) -> Vec<String> {
        let mut values = self.secrets.values();
        values.retain(|v| v.starts_with("refresh-"));
        values
    }
}

fn message() -> DraftContent {
    DraftContent {
        subject: "hi".into(),
        to: vec![addr("bob@example.com")],
        cc: Vec::new(),
        bcc: Vec::new(),
        body: DraftBody::plain("hello\n"),
        quote: None,
    }
}

async fn send(env: &OAuthEnv, account: AccountId) -> Vec<(OutboxStatus, u32)> {
    let draft = env
        .client
        .create_draft(account, None, message(), Vec::new())
        .await
        .unwrap();
    env.client.send_draft(draft.id).await.unwrap();
    counts(env.client.flush_outbox(account).await.unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn signs_in_syncs_sends_and_is_removed() {
    for provider in [OAuthProvider::Microsoft, OAuthProvider::Google] {
        let env = oauth_env(provider).await;
        assert!(env.client.oauth_providers().contains(&provider));
        let grant = env.sign_in().await;
        assert_eq!(grant.provider(), provider);
        assert_eq!(grant.username(), USER);
        assert_eq!(grant.name(), Some("Alice"));
        assert_eq!(grant.addresses(), [USER]);

        let account = env
            .client
            .add_oauth_account(grant, None, Verify::Login)
            .await
            .unwrap();
        assert_eq!(account.auth, AccountAuth::OAuth(provider));
        assert_eq!(
            (account.email.as_str(), account.username.as_str()),
            (USER, USER)
        );
        let own = env.client.list_identities(account.id).await.unwrap();
        assert_eq!(own[0].display_name.as_deref(), Some("Alice"));
        assert_eq!(env.stored_refresh_tokens().len(), 1, "{provider:?}");

        env.client.sync_account(account.id).await.unwrap();
        assert_eq!(send(&env, account.id).await, [(OutboxStatus::Done, 1)]);
        assert_eq!(env.smtp.state().received.len(), 1);
        // Exchange Online and Gmail save what they send to Sent themselves, as known of
        // the provider: the fake server isn't taken for Gmail's.
        assert!(account.server_saves_sent);
        let saved = env.fake.state().mailbox_mut("Sent").messages.len();
        assert_eq!(saved, 0, "{provider:?}");
        assert_eq!(env.refreshes(), 0, "the token from signing in serves");

        env.client.remove_account(account.id).await.unwrap();
        assert!(env.secrets.values().is_empty(), "{provider:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn pasted_back_instead() {
    let env = oauth_env(OAuthProvider::Google).await;
    let sign_in = env
        .client
        .oauth_sign_in(OAuthProvider::Google, None)
        .await
        .unwrap();
    let back = env.endpoint.approve(sign_in.url());
    let forged = back.replace("state=", "state=x");
    let err = sign_in.paste(&forged).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Invalid, "{err:?}");
    sign_in.paste(&back).unwrap();
    let grant = sign_in.finish().await.unwrap();
    assert_eq!(grant.username(), USER);
    let form = env.endpoint.state().requests[0].clone();
    assert_eq!(form_value(&form, "client_secret"), Some("not-so-secret"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pasted_refusal_ends_the_sign_in() {
    let env = oauth_env(OAuthProvider::Microsoft).await;
    let sign_in = env.client.oauth_sign_in(env.provider, None).await.unwrap();
    sign_in
        .paste(&env.endpoint.decline(sign_in.url(), "access_denied"))
        .unwrap();
    let err = sign_in.finish().await.unwrap_err();
    assert!(err.to_string().contains("access_denied"), "{err}");
    assert!(env.endpoint.state().requests.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_browser_comes_back_without_a_code() {
    let env = oauth_env(OAuthProvider::Microsoft).await;
    let sign_in = env
        .client
        .oauth_sign_in(OAuthProvider::Microsoft, None)
        .await
        .unwrap();
    let back = env.endpoint.decline(sign_in.url(), "access_denied");
    let (finished, _) = tokio::join!(sign_in.finish(), browse(&back));
    let err = finished.unwrap_err();
    assert!(matches!(err, Error::OAuth(_)), "{err:?}");
    assert_eq!(err.kind(), ErrorKind::Refused);

    // Given up on: the listener goes.
    let sign_in = env
        .client
        .oauth_sign_in(OAuthProvider::Microsoft, None)
        .await
        .unwrap();
    // `http://127.0.0.1:<port>/?…`
    let back = env.endpoint.approve(sign_in.url());
    let port: u16 = back.split([':', '/']).nth(4).unwrap().parse().unwrap();
    drop(sign_in);
    common::eventually("the listener to close", async || {
        TcpStream::connect(("127.0.0.1", port)).await.is_err()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_engine_refreshes_once_for_all_that_want_a_token() {
    let mut env = oauth_env(OAuthProvider::Microsoft).await;
    let account = env.add().await;
    env.client.sync_account(account).await.unwrap();
    env.reopen().await;

    // A sync and a send at once: each logs in, with one refresh between them.
    let draft = env
        .client
        .create_draft(account, None, message(), Vec::new())
        .await
        .unwrap();
    env.client.send_draft(draft.id).await.unwrap();
    let (synced, flushed) = tokio::join!(
        env.client.sync_account(account),
        env.client.flush_outbox(account)
    );
    synced.unwrap();
    assert_eq!(counts(flushed.unwrap()), [(OutboxStatus::Done, 1)]);
    assert_eq!(env.refreshes(), 1);
    // Microsoft replaced the refresh token; the new one is what's stored.
    let stored = env.stored_refresh_tokens();
    assert_eq!(stored.len(), 1);
    let last = env.endpoint.state().requests.last().unwrap().clone();
    assert_ne!(form_value(&last, "refresh_token"), Some(stored[0].as_str()));

    // And is what the next engine refreshes with: the old one is done with.
    env.reopen().await;
    env.client.sync_account(account).await.unwrap();
    assert_eq!(env.refreshes(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_turned_down_is_refreshed_and_tried_again() {
    for provider in [OAuthProvider::Microsoft, OAuthProvider::Google] {
        let env = oauth_env(provider).await;
        let account = env.add().await;

        // The servers stopped taking the token kept: a new one gets in.
        env.new_token("newer-token");
        env.client.sync_account(account).await.unwrap();
        assert_eq!(env.refreshes(), 1, "{provider:?}");
        env.new_token("newest-token");
        assert_eq!(send(&env, account).await, [(OutboxStatus::Done, 1)]);
        assert_eq!(env.refreshes(), 2, "{provider:?}");

        // A new token turned down too: not the token's fault.
        env.fake.state().password = "taken-by-nobody".into();
        let err = env.client.sync_account(account).await.unwrap_err();
        assert!(matches!(err, Error::SignInRejected(_)), "{err:?}");
        assert_eq!(err.kind(), ErrorKind::Auth);
        assert_eq!(env.refreshes(), 3, "{provider:?}");
        let problem = env.client.account_status(account).sync.unwrap();
        assert!(problem.login_rejected() && !problem.needs_sign_in());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ended_sign_in_waits_for_signing_in_again() {
    let env = oauth_env(OAuthProvider::Google).await;
    let account = env.add().await;
    env.endpoint.state().fail = Some((
        400,
        r#"{"error":"invalid_grant","error_description":"Token has been expired or revoked."}"#
            .into(),
    ));
    env.new_token("newer-token");
    let err = env.client.sync_account(account).await.unwrap_err();
    assert!(matches!(err, Error::Reauthorize(_)), "{err:?}");
    assert_eq!(err.kind(), ErrorKind::Reauthorize);
    assert!(
        err.to_string().contains("sign in to the account again"),
        "{err}"
    );
    let problem = env.client.account_status(account).sync.unwrap();
    assert!(problem.needs_sign_in() && problem.login_rejected());
    assert_eq!(env.refreshes(), 1);

    // Not asked again until signed in again.
    let err = env.client.sync_account(account).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Reauthorize);
    assert_eq!(env.refreshes(), 1);

    env.endpoint.state().fail = None;
    let grant = env.sign_in_again(account).await;
    env.client.reauthorize(account, grant).await.unwrap();
    assert!(env.client.account_status(account).sync.is_none());
    env.client.sync_account(account).await.unwrap();
    assert_eq!(env.refreshes(), 1, "the token from signing in again serves");
    assert_eq!(env.stored_refresh_tokens().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn reauthorize_wants_the_same_provider_and_login() {
    let env = oauth_env(OAuthProvider::Microsoft).await;
    let grant = env.sign_in().await;
    let password = env
        .client
        .add_account(
            catmail_core::test_support::local_account("bob", env.fake.port(), env.smtp.port()),
            "pw".into(),
            Verify::Skip,
        )
        .await
        .unwrap();
    let err = env
        .client
        .reauthorize(password.id, grant)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Invalid, "{err:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_turns_down_the_first_token_adds_nothing() {
    let env = oauth_env(OAuthProvider::Microsoft).await;
    env.smtp.state().password = "taken-by-nobody".into();
    let grant = env.sign_in().await;
    let err = env
        .client
        .add_oauth_account(grant, None, Verify::Login)
        .await
        .unwrap_err();
    let Error::OutgoingServer(inner) = &err else {
        panic!("{err:?}");
    };
    assert!(matches!(**inner, Error::SignInRejected(_)), "{err:?}");
    assert!(env.client.list_accounts().await.unwrap().is_empty());
    assert!(env.secrets.values().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removal_waits_for_a_refresh_token_being_stored() {
    let mut env = oauth_env(OAuthProvider::Microsoft).await;
    let account = env.add().await;
    env.reopen().await;

    // A sync refreshes, and the keyring holds up writing the replaced refresh token.
    let gate = env.secrets.gate.lock().await;
    let sync = tokio::spawn({
        let client = env.client.clone();
        async move { client.sync_account(account).await }
    });
    common::eventually("the new refresh token to be written", async || {
        env.secrets.writing.load(Ordering::SeqCst) > env.secrets.written.load(Ordering::SeqCst)
    })
    .await;
    // The removal cancels the sync, and waits for the write rather than for the sync.
    let removal = tokio::spawn({
        let client = env.client.clone();
        async move { client.remove_account(account).await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !removal.is_finished(),
        "removed while the write was under way"
    );
    drop(gate);
    removal.await.unwrap().unwrap();
    assert!(
        env.secrets.values().is_empty(),
        "written back after the removal"
    );
    let _ = sync.await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removal_stops_a_refresh_under_way() {
    let mut env = oauth_env(OAuthProvider::Microsoft).await;
    let account = env.add().await;
    env.reopen().await;
    let requests = env.endpoint.state().requests.len();
    env.endpoint.state().held = true;
    let sync = tokio::spawn({
        let client = env.client.clone();
        async move { client.sync_account(account).await }
    });
    common::eventually("the token to be refreshed", async || {
        env.endpoint.state().requests.len() > requests
    })
    .await;
    // Not waiting for the token endpoint to answer.
    let removal = tokio::time::timeout(Duration::from_secs(5), env.client.remove_account(account));
    removal.await.expect("removed at once").unwrap();
    assert!(env.secrets.values().is_empty());
    let _ = sync.await;
}

#[tokio::test(flavor = "multi_thread")]
async fn finish_given_up_on_while_trading_the_code_can_be_waited_for_again() {
    let env = oauth_env(OAuthProvider::Microsoft).await;
    env.endpoint.state().held = true;
    let sign_in = env
        .client
        .oauth_sign_in(OAuthProvider::Microsoft, None)
        .await
        .unwrap();
    let back = env.endpoint.approve(sign_in.url());
    let page = tokio::spawn(async move { browse(&back).await });
    common::eventually("the code to be traded", async || {
        !env.endpoint.state().requests.is_empty()
    })
    .await;
    // Given up on while the token endpoint holds its answer.
    let finish = tokio::time::timeout(Duration::from_millis(50), sign_in.finish());
    assert!(finish.await.is_err());
    env.endpoint.release();
    let grant = sign_in.finish().await.unwrap();
    assert_eq!(grant.username(), USER);
    let exchanges =
        env.requests(|form| form_value(form, "grant_type") == Some("authorization_code"));
    assert_eq!(exchanges, 1, "traded once");
    page.await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn signing_in_again_sends_what_waited_for_it() {
    let env = oauth_env(OAuthProvider::Google).await;
    let account = env.add().await;
    env.endpoint.state().fail = Some((400, r#"{"error":"invalid_grant"}"#.into()));
    env.new_token("newer-token");
    let draft = env
        .client
        .create_draft(account, None, message(), Vec::new())
        .await
        .unwrap();
    env.client.send_draft(draft.id).await.unwrap();
    let flushed = env.client.flush_outbox(account).await.unwrap();
    assert_eq!(
        flushed.errors.values().next().unwrap().kind,
        ErrorKind::Reauthorize
    );
    let due = async || {
        let entries = env.client.list_outbox(Some(account)).await.unwrap();
        entries[0].next_attempt_at.unwrap()
    };
    let now = || jiff::Timestamp::now().as_second();
    assert!(due().await > now(), "put off");

    env.endpoint.state().fail = None;
    let grant = env.sign_in_again(account).await;
    env.client.reauthorize(account, grant).await.unwrap();
    assert!(due().await <= now(), "due at once");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_personal_microsoft_account_offers_microsofts_addresses_it_sent_from_first() {
    let mut env = oauth_env(OAuthProvider::Microsoft).await;
    env.endpoint.state().id_claims =
        format!(r#"{{"preferred_username":"{USER}","name":"Alice","tid":"{PERSONAL_TENANT}"}}"#);
    env.graph.state().profile_emails = vec![USER.into(), "alice@outlook.com".into()];
    let sent = env.fake.state().mailbox_mut("Sent").append(
        b"From: Al <al@hotmail.com>\r\nTo: b@example.com\r\nSubject: hi\r\n\r\nhi\r\n",
        &[],
    );

    let grant = env.sign_in().await;
    // The login name is another's: sent through Exchange, it would be taken for spam.
    assert_eq!(grant.addresses(), ["al@hotmail.com", "alice@outlook.com"]);
    assert_eq!(env.graph.state().requests, ["/beta/me/profile/emails"]);
    assert_eq!(env.graph_tokens(), 1);
    let flags = env
        .fake
        .state()
        .mailbox_mut("Sent")
        .message_mut(sent)
        .flags
        .clone();
    assert!(
        flags.is_empty(),
        "read without being marked seen: {flags:?}"
    );

    // The refresh token kept is the one Microsoft replaced trading for Graph's token.
    let account = env
        .client
        .add_oauth_account(grant, Some("al@hotmail.com".into()), Verify::Login)
        .await
        .unwrap()
        .id;
    let identities = env.client.list_identities(account).await.unwrap();
    assert_eq!(identities[0].email, "al@hotmail.com");
    assert_eq!(identities[0].username, USER);
    env.reopen().await;
    env.client.sync_account(account).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_work_account_offers_its_exchange_addresses() {
    let env = oauth_env(OAuthProvider::Microsoft).await;
    {
        let mut graph = env.graph.state();
        graph.mail = Some("alice@contoso.com".into());
        graph.proxy_addresses = vec![
            "smtp:a@contoso.com".into(),
            "SMTP:alice@contoso.com".into(),
            format!("smtp:{USER}"),
        ];
    }
    env.fake.state().mailbox_mut("Sent").append(
        b"From: old@elsewhere.com\r\nTo: b@example.com\r\nSubject: hi\r\n\r\nhi\r\n",
        &[],
    );
    let grant = env.sign_in().await;
    assert_eq!(
        grant.addresses(),
        [USER, "alice@contoso.com", "a@contoso.com"],
        "the login name, then the primary"
    );
    assert_eq!(
        env.graph.state().requests,
        ["/v1.0/me?$select=mail,proxyAddresses"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn signing_in_doesnt_wait_on_graph() {
    let env = oauth_env(OAuthProvider::Microsoft).await;
    env.graph.state().fail = Some(503);
    let grant = env.sign_in().await;
    assert_eq!(grant.addresses(), [USER], "the login name alone");
}

#[tokio::test(flavor = "multi_thread")]
async fn google_signs_in_as_the_address_it_sends_as() {
    let env = oauth_env(OAuthProvider::Google).await;
    let grant = env.sign_in().await;
    assert_eq!(grant.addresses(), [USER]);
    assert!(env.graph.state().requests.is_empty());
    assert_eq!(env.graph_tokens(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn signing_in_again_doesnt_look_for_addresses() {
    let env = oauth_env(OAuthProvider::Microsoft).await;
    env.fake.state().mailbox_mut("Sent").append(
        b"From: al@outlook.com\r\nTo: b@example.com\r\nSubject: hi\r\n\r\nhi\r\n",
        &[],
    );
    let account = env.add().await;
    // Sent's latest, by message number: only looking for addresses reads it so.
    let sent_reads = env.fake.state().received("FETCH");
    assert_eq!(sent_reads, 1, "read as the account was added");
    let (graph_tokens, reads) = (env.graph_tokens(), env.graph.state().requests.len());

    let grant = env.sign_in_again(account).await;
    assert_eq!(grant.addresses(), [USER]);
    assert_eq!(env.graph_tokens(), graph_tokens, "no token for Graph");
    assert_eq!(env.graph.state().requests.len(), reads);
    assert_eq!(
        env.fake.state().received("UID FETCH"),
        sent_reads,
        "Sent not read"
    );
    env.client.reauthorize(account, grant).await.unwrap();

    // Not an OAuth account, or none at all.
    let password = env
        .client
        .add_account(
            catmail_core::test_support::local_account("bob", env.fake.port(), env.smtp.port()),
            "pw".into(),
            Verify::Skip,
        )
        .await
        .unwrap();
    let err = env
        .client
        .oauth_sign_in_again(password.id)
        .await
        .err()
        .unwrap();
    assert_eq!(err.kind(), ErrorKind::Invalid, "{err:?}");
    let err = env
        .client
        .oauth_sign_in_again(AccountId(99))
        .await
        .err()
        .unwrap();
    assert!(matches!(err, Error::AccountNotFound(_)), "{err:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_sent_had_isnt_lost_to_a_logout_never_answered() {
    let env = oauth_env(OAuthProvider::Microsoft).await;
    env.graph.state().fail = Some(503);
    let _logout = {
        let mut fake = env.fake.state();
        fake.mailbox_mut("Sent").append(
            b"From: al@contoso.com\r\nTo: b@example.com\r\nSubject: hi\r\n\r\nhi\r\n",
            &[],
        );
        fake.hold("LOGOUT")
    };
    let grant = tokio::time::timeout(Duration::from_secs(10), env.sign_in())
        .await
        .expect("not waiting for LOGOUT");
    assert_eq!(grant.addresses(), ["al@contoso.com", USER]);
}
