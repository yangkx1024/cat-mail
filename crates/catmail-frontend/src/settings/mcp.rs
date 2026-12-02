//! The MCP server the app hosts for AI agents (`catmail_mcp`), and what Settings › Agents
//! says of it. The server runs on a thread of its own, on a current-thread tokio runtime
//! of its own: the toolkit's loop isn't tokio, and the client's futures don't need it.
//! It starts, moves to another port and stops as the settings say. See
//! `docs/architecture/mcp.md`.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::thread::JoinHandle;
use std::time::Duration;

use catmail_core::MailClient;
use catmail_mcp::{McpServer, ServeOptions};
use tokio::sync::mpsc;

use crate::confirm::Confirm;
use crate::i18n::Text;
use crate::settings::McpSettings;

pub use catmail_mcp::{Access, LOG_FILTER, NewToken, Tier, Token, Tokens, connect};

/// How long turning the server off, or quitting, lets the requests being answered run
/// on: shorter than `catmail serve`'s, as someone is waiting on the app.
const DRAIN: Duration = Duration::from_secs(5);

/// Why the MCP server couldn't listen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FailReason {
    NoConfigDir,
    StartThread(String),
    PortInUse(u16),
    PortPermissionDenied(u16),
    PortOther { port: u16, error: String },
}

impl FailReason {
    pub fn message(&self) -> Text {
        match self {
            FailReason::NoConfigDir => Text::key("settings.agents.no_config_dir"),
            FailReason::StartThread(error) => {
                Text::key("error.mcp_start_serving").arg("error", error)
            }
            FailReason::PortInUse(port) => Text::key("error.mcp_port_in_use").arg("port", port),
            FailReason::PortPermissionDenied(port) => {
                Text::key("error.mcp_port_permission").arg("port", port)
            }
            FailReason::PortOther { port, error } => Text::key("error.mcp_port_other")
                .arg("port", port)
                .arg("error", error),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Not listening: turned off, not started yet, or moving to another port.
    Off,
    Listening(SocketAddr),
    /// Why it isn't listening.
    Failed(FailReason),
}

impl Status {
    /// Under the switch while it is on: where agents connect, or why they can't. Not
    /// listening yet, it is starting.
    pub fn line(&self) -> Text {
        match self {
            Status::Listening(addr) => connect::local_url(addr.port()).into(),
            Status::Failed(why) => why.message(),
            Status::Off => Text::key("settings.agents.starting"),
        }
    }
}

/// What the server listens with, if it is on.
fn serve_options(settings: &McpSettings) -> Option<ServeOptions> {
    settings.enabled.then(|| ServeOptions {
        addr: SocketAddr::from((Ipv4Addr::LOCALHOST, settings.port)),
        drain: DRAIN,
        ..ServeOptions::default()
    })
}

/// The server's thread, for as long as the app runs.
pub struct Host {
    /// What it should be listening with, the newest last: `None` for off.
    wants: mpsc::UnboundedSender<Option<ServeOptions>>,
    thread: JoinHandle<()>,
}

impl Host {
    /// Starts the thread, with the server off; [`want`](Self::want) turns it on.
    /// `status` hears where it is, on that thread.
    pub fn start(
        client: MailClient,
        tokens: Tokens,
        status: impl Fn(Status) + Send + 'static,
    ) -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (wants, wanted) = mpsc::unbounded_channel();
        let thread = std::thread::Builder::new()
            .name("catmail-mcp".into())
            .spawn(move || runtime.block_on(follow(client, tokens, wanted, status)))?;
        Ok(Self { wants, thread })
    }

    /// The server as `settings` say: started, moved or stopped if they differ from what
    /// it listens with. Doesn't wait.
    pub fn want(&self, settings: &McpSettings) {
        // The thread ends only with the host.
        let _ = self.wants.send(serve_options(settings));
    }

    /// Stops the server, letting the requests being answered finish for a while, and
    /// returns once its thread has ended. Blocks.
    pub fn shut_down(self) {
        drop(self.wants);
        if self.thread.join().is_err() {
            tracing::warn!("the MCP server's thread panicked");
        }
    }
}

/// Runs the server as `wanted` says, until the host is gone.
async fn follow(
    client: MailClient,
    tokens: Tokens,
    mut wanted: mpsc::UnboundedReceiver<Option<ServeOptions>>,
    status: impl Fn(Status),
) {
    let mut running: Option<McpServer> = None;
    // What was asked last: asked again (by a change to another setting), it isn't tried
    // again.
    let mut current = None;
    while let Some(mut want) = wanted.recv().await {
        // Only the newest counts: earlier ones were asked while a server stopped.
        while let Ok(newer) = wanted.try_recv() {
            want = newer;
        }
        if want == current {
            continue;
        }
        current.clone_from(&want);
        if let Some(server) = running.take() {
            // Moving: no longer where it was.
            if want.is_some() {
                status(Status::Off);
            }
            server.stop().await;
        }
        let Some(options) = want else {
            status(Status::Off);
            continue;
        };
        let addr = options.addr;
        match McpServer::start(client.clone(), tokens.clone(), options).await {
            Ok(server) => {
                status(Status::Listening(server.local_addr()));
                running = Some(server);
            }
            Err(e) => {
                tracing::warn!(%addr, error = %e, "couldn't start the MCP server");
                status(Status::Failed(failed(addr, &e)));
            }
        }
    }
    if let Some(server) = running {
        server.stop().await;
    }
}

fn failed(addr: SocketAddr, e: &io::Error) -> FailReason {
    let port = addr.port();
    match e.kind() {
        io::ErrorKind::AddrInUse => FailReason::PortInUse(port),
        io::ErrorKind::PermissionDenied => FailReason::PortPermissionDenied(port),
        _ => FailReason::PortOther {
            port,
            error: e.to_string(),
        },
    }
}

/// A tier, as the menu of a new token and the row of one name it.
pub fn tier_label(tier: Tier) -> Text {
    Text::key(match tier {
        Tier::Read => "settings.agents.tier.read",
        Tier::Organize => "settings.agents.tier.organize",
        Tier::Draft => "settings.agents.tier.draft",
        Tier::Send => "settings.agents.tier.send",
        Tier::SendUnasked => "settings.agents.tier.send_unasked",
    })
}

/// The accounts a token reaches, by address; every account with `None`.
pub fn accounts_label(accounts: Option<&[String]>) -> Text {
    match accounts {
        None => Text::key("settings.agents.all_accounts"),
        Some(list) => list.join(", ").into(),
    }
}

/// Under a token's name: what it may do, with which accounts, and `made`, when it was.
pub fn token_line(access: &Access, made: impl Into<Text>) -> Text {
    Text::key("settings.agents.token_line")
        .arg("tier", tier_label(access.tier))
        .arg("accounts", accounts_label(access.accounts.as_deref()))
        .arg("made", made)
}

pub fn remove_token(name: &str) -> Confirm {
    Confirm {
        title: Text::key("settings.agents.remove_token_title").arg("name", name),
        description: Text::key("settings.agents.remove_token_desc"),
        action: Text::key("common.remove"),
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::mpsc as std_mpsc;

    use catmail_core::{Config, MemorySecrets};

    use super::*;

    fn on(port: u16) -> McpSettings {
        McpSettings {
            enabled: true,
            port,
        }
    }

    /// A host on an engine without accounts, and what it says, as it says it; a token for
    /// its server.
    struct Fixture {
        host: Host,
        statuses: std_mpsc::Receiver<Status>,
        secret: String,
        _dir: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let client = MailClient::builder(Config::with_data_dir(dir.path().join("data")))
                .secrets(Arc::new(MemorySecrets::default()))
                .open()
                .unwrap();
            let tokens = Tokens::new(dir.path().join("config"));
            let secret = tokens.add("test", Access::default()).unwrap().secret;
            let (said, statuses) = std_mpsc::channel();
            let host = Host::start(client, tokens, move |status| {
                let _ = said.send(status);
            })
            .unwrap();
            Self {
                host,
                statuses,
                secret,
                _dir: dir,
            }
        }

        fn next(&self) -> Status {
            self.statuses
                .recv_timeout(Duration::from_secs(10))
                .expect("the host says where the server is")
        }

        fn listening(&self) -> SocketAddr {
            match self.next() {
                Status::Listening(addr) => addr,
                other => panic!("not listening: {other:?}"),
            }
        }
    }

    /// Whether a server at `addr` takes `secret`, as only the fixture's does. That
    /// something answers there doesn't say: a stopped server's port is free for any listener, another
    /// test's MCP server among them, and a connection to a port nothing listens on can
    /// meet itself.
    fn serves(addr: SocketAddr, secret: &str) -> bool {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .proxy(None)
            .http_status_as_error(false)
            // A listener that never accepts holds the request.
            .timeout_global(Some(Duration::from_secs(10)))
            .build()
            .into();
        agent
            .post(format!("http://{addr}/mcp"))
            .header("Authorization", format!("Bearer {secret}"))
            .header("Accept", "application/json, text/event-stream")
            .content_type("application/json")
            .send(
                r#"{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                    "protocolVersion": "2025-06-18", "capabilities": {},
                    "clientInfo": {"name": "test", "version": "1"}}}"#,
            )
            .ok()
            .filter(|response| response.status() == 200)
            .and_then(|mut response| response.body_mut().read_to_string().ok())
            .is_some_and(|body| body.contains("serverInfo"))
    }

    /// A port nothing listens on, for now.
    fn free_port() -> u16 {
        let free = TcpListener::bind("127.0.0.1:0").unwrap();
        free.local_addr().unwrap().port()
    }

    fn in_use(port: u16) -> Status {
        Status::Failed(FailReason::PortInUse(port))
    }

    #[test]
    fn follows_the_settings() {
        let fixture = Fixture::new();
        // Port 0: any free one.
        fixture.host.want(&on(0));
        let first = fixture.listening();
        assert!(serves(first, &fixture.secret));
        // Another setting changed: the server is left alone.
        fixture.host.want(&on(0));
        // Elsewhere: the first stops before the next starts. A port free a moment ago may
        // be another test's by the time the server binds it: then it is asked for another,
        // one it wasn't asked for before (that isn't tried again), nor the first's (free
        // again once it stopped).
        let mut asked = vec![first.port()];
        let mut second = None;
        for attempt in 0..5 {
            let port = std::iter::repeat_with(free_port)
                .find(|port| !asked.contains(port))
                .unwrap();
            asked.push(port);
            fixture.host.want(&on(port));
            if attempt == 0 {
                assert_eq!(fixture.next(), Status::Off);
            }
            match fixture.next() {
                Status::Listening(addr) => {
                    assert_eq!(addr.port(), port);
                    second = Some(addr);
                    break;
                }
                status => assert_eq!(status, in_use(port)),
            }
        }
        let second = second.expect("a free port");
        assert!(!serves(first, &fixture.secret));
        // Off: said once the port is free.
        fixture.host.want(&McpSettings::default());
        assert_eq!(fixture.next(), Status::Off);
        assert!(!serves(second, &fixture.secret));
        fixture.host.shut_down();
    }

    #[test]
    fn says_why_it_cant_listen() {
        let fixture = Fixture::new();
        let taken = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        fixture.host.want(&on(port));
        assert_eq!(fixture.next(), in_use(port));
        // Turned off and on again (the port may be free by then), it is tried again. The
        // port stays taken here: one let go of may be another test's before it is tried.
        fixture.host.want(&McpSettings::default());
        assert_eq!(fixture.next(), Status::Off);
        fixture.host.want(&on(port));
        assert_eq!(fixture.next(), in_use(port));
        drop(taken);
        fixture.host.shut_down();
    }

    #[test]
    fn shutting_down_stops_the_server() {
        let fixture = Fixture::new();
        fixture.host.want(&on(0));
        let addr = fixture.listening();
        assert!(serves(addr, &fixture.secret));
        fixture.host.shut_down();
        assert!(!serves(addr, &fixture.secret));
    }

    #[test]
    fn options_follow_the_settings() {
        assert_eq!(serve_options(&McpSettings::default()), None);
        let options = serve_options(&McpSettings {
            enabled: true,
            port: 9000,
        })
        .unwrap();
        assert_eq!(options.addr, SocketAddr::from(([127, 0, 0, 1], 9000)));
    }

    #[test]
    fn the_line_under_the_switch() {
        let addr = SocketAddr::from(([127, 0, 0, 1], 9000));
        assert_eq!(Status::Listening(addr).line(), "http://127.0.0.1:9000/mcp");
        assert_eq!(Status::Off.line(), Text::key("settings.agents.starting"));
        assert_eq!(
            Status::Failed(FailReason::PortInUse(9000)).line(),
            Text::key("error.mcp_port_in_use").arg("port", 9000u16)
        );
    }

    #[test]
    fn what_a_token_may_do() {
        let all = Access::default();
        let line = |tier, accounts| {
            Text::key("settings.agents.token_line")
                .arg("tier", Text::key(tier))
                .arg("accounts", accounts)
                .arg("made", "Today")
        };
        assert_eq!(
            token_line(&all, "Today"),
            line(
                "settings.agents.tier.read",
                Text::key("settings.agents.all_accounts")
            )
        );
        let some = Access {
            tier: Tier::Organize,
            accounts: Some(vec!["a@example.com".into(), "b@example.com".into()]),
        };
        assert_eq!(
            token_line(&some, "Today"),
            line(
                "settings.agents.tier.organize",
                "a@example.com, b@example.com".into()
            )
        );
    }
}
