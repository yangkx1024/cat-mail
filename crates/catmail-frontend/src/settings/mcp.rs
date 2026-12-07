//! Manages the in-process MCP server (`catmail_mcp`) and view helpers for Settings ›
//! Agents.
//!
//! - Runs on a dedicated thread with a `current_thread` Tokio runtime because the UI
//!   toolkit event loop is not Tokio.
//! - Starts, changes port, and stops automatically when [`McpSettings`] change.
//! - See `docs/architecture/mcp.md` for protocol and configuration details.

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

/// Graceful shutdown timeout when disabling the server or quitting; shorter than
/// `catmail serve` because the GUI is interactive.
const DRAIN: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Server is stopped, starting, or restarting on another port.
    Off,
    Listening(SocketAddr),
    /// Startup failed with this error message.
    Failed(Text),
}

impl Status {
    /// Returns the status line shown under the enable switch: the local URL, error
    /// message, or "Starting...".
    pub fn line(&self) -> Text {
        match self {
            Status::Listening(addr) => connect::local_url(addr.port()).into(),
            Status::Failed(why) => why.clone(),
            Status::Off => Text::key("settings.agents.starting"),
        }
    }
}

/// Builds [`ServeOptions`] when the server is enabled.
fn serve_options(settings: &McpSettings) -> Option<ServeOptions> {
    settings.enabled.then(|| ServeOptions {
        addr: SocketAddr::from((Ipv4Addr::LOCALHOST, settings.port)),
        drain: DRAIN,
        ..ServeOptions::default()
    })
}

/// Owns the background MCP server thread for the lifetime of the app.
pub struct Host {
    /// Desired server configuration (`None` stops the server).
    wants: mpsc::UnboundedSender<Option<ServeOptions>>,
    thread: JoinHandle<()>,
}

impl Host {
    /// Spawns the background MCP server thread (initially stopped); `status` receives
    /// state updates on that thread.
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

    /// Requests the server to match `settings` without blocking.
    pub fn want(&self, settings: &McpSettings) {
        // Thread exits only when `Host` drops.
        let _ = self.wants.send(serve_options(settings));
    }

    /// Stops the server, waits up to `DRAIN` for active requests, and joins the server
    /// thread.
    pub fn shut_down(self) {
        drop(self.wants);
        if self.thread.join().is_err() {
            tracing::warn!("the MCP server's thread panicked");
        }
    }
}

/// Applies desired [`ServeOptions`] updates until the host drops.
async fn follow(
    client: MailClient,
    tokens: Tokens,
    mut wanted: mpsc::UnboundedReceiver<Option<ServeOptions>>,
    status: impl Fn(Status),
) {
    let mut running: Option<McpServer> = None;
    // Track the last requested options so unrelated settings changes do not restart the
    // server.
    let mut current = None;
    while let Some(mut want) = wanted.recv().await {
        // Coalesce queued updates so only the latest configuration applies.
        while let Ok(newer) = wanted.try_recv() {
            want = newer;
        }
        if want == current {
            continue;
        }
        current.clone_from(&want);
        if let Some(server) = running.take() {
            // Clear the old address while moving to a new port.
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

fn failed(addr: SocketAddr, e: &io::Error) -> Text {
    let port = addr.port();
    match e.kind() {
        io::ErrorKind::AddrInUse => Text::key("error.mcp_port_in_use").arg("port", port),
        io::ErrorKind::PermissionDenied => Text::key("error.mcp_port_permission").arg("port", port),
        _ => Text::key("error.mcp_port_other")
            .arg("port", port)
            .arg("error", e.to_string()),
    }
}

/// Returns the display label for a token's [`Tier`].
pub fn tier_label(tier: Tier) -> Text {
    Text::key(match tier {
        Tier::Read => "settings.agents.tier.read",
        Tier::Organize => "settings.agents.tier.organize",
        Tier::Draft => "settings.agents.tier.draft",
        Tier::Send => "settings.agents.tier.send",
        Tier::SendUnasked => "settings.agents.tier.send_unasked",
    })
}

/// Formats the account list for a token, or "All accounts" when `None`.
pub fn accounts_label(accounts: Option<&[String]>) -> Text {
    match accounts {
        None => Text::key("settings.agents.all_accounts"),
        Some(list) => Text::list(list),
    }
}

/// Formats the subtitle under a token's name (tier, allowed accounts, and creation date).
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

    /// Test fixture running a [`Host`] against an empty engine with a status channel and
    /// token.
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

    /// Verifies that the server at `addr` accepts `secret` (checking port reachability
    /// alone could hit another test's server or fail to connect).
    fn serves(addr: SocketAddr, secret: &str) -> bool {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .proxy(None)
            .http_status_as_error(false)
            // Prevent unresponsive listeners from hanging the request.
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

    /// Binds and releases an ephemeral port to suggest a currently free port.
    fn free_port() -> u16 {
        let free = TcpListener::bind("127.0.0.1:0").unwrap();
        free.local_addr().unwrap().port()
    }

    fn in_use(port: u16) -> Status {
        Status::Failed(Text::key("error.mcp_port_in_use").arg("port", port))
    }

    #[test]
    fn follows_the_settings() {
        let fixture = Fixture::new();
        // Port 0 requests any free port.
        fixture.host.want(&on(0));
        let first = fixture.listening();
        assert!(serves(first, &fixture.secret));
        // Identical settings leave the running server untouched.
        fixture.host.want(&on(0));
        // Moving ports stops the old server first. Retry up to 5 times in case another
        // test claims the ephemeral port before bind.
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
        // Stopping emits `Status::Off` only after releasing the port.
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
        // Toggling off and back on retries the port (kept bound here to avoid races with
        // other tests).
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
            in_use(9000).line(),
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
                Text::list(["a@example.com", "b@example.com"])
            )
        );
    }
}
