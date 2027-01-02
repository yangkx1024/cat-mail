//! `catmail serve` (long-running engine plus local MCP HTTP server) and `catmail mcp
//! token` (token management, which does not open the store; see
//! `docs/architecture/mcp.md`).

use std::future::Future;
use std::net::{Ipv4Addr, SocketAddr};

use anyhow::{Context, Result, bail};
use catmail_core::{MailClient, display};
use catmail_mcp::{Access, DEFAULT_PORT, McpServer, ServeOptions, Tier, Tokens, connect};
use clap::{Args, Subcommand};

use crate::json::{self, JsonToken};
use crate::output::{errln, outln, print_table, printable};

#[derive(Args)]
pub(crate) struct Serve {
    /// Port on 127.0.0.1 to listen on (use `tailscale serve` or a tunnel for remote access)
    #[arg(long, default_value_t = DEFAULT_PORT)]
    port: u16,
}

#[derive(Subcommand)]
pub(crate) enum McpCommand {
    /// Manage bearer tokens for MCP clients
    #[command(subcommand)]
    Token(TokenCommand),
}

#[derive(Subcommand)]
pub(crate) enum TokenCommand {
    /// Create a new token for an agent (the secret is displayed once)
    Add {
        /// Token name, e.g. the device or agent name
        name: String,
        /// Permission tier: `read` (list, search, read, sync), `organize` (plus mark,
        /// move, archive, label, trash, rule drafts), `draft` (plus write/edit drafts),
        /// `send` (plus send drafts after user confirmation), or `send_unasked` (send
        /// drafts without prompting)
        #[arg(long, default_value_t = Tier::Read)]
        tier: Tier,
        /// Restrict access to specific account email addresses (repeatable) [default: all
        /// accounts, including future ones]
        #[arg(long = "account", value_name = "EMAIL")]
        accounts: Vec<String>,
    },
    /// List existing tokens
    List,
    /// Revoke a token immediately
    Rm { name: String },
}

/// Runs the MCP server until `stop` resolves. Requires a [`resident`](
/// catmail_core::MailClientBuilder::resident) client.
pub(crate) async fn serve(
    client: &MailClient,
    tokens: Tokens,
    args: Serve,
    stop: impl Future<Output = ()>,
) -> Result<()> {
    if tokens.list()?.is_empty() {
        errln!(
            "No MCP tokens yet, so every agent is turned away; add one with \
             `catmail mcp token add <name>` (no restart needed)"
        );
    }
    let options = ServeOptions {
        addr: SocketAddr::from((Ipv4Addr::LOCALHOST, args.port)),
        ..ServeOptions::default()
    };
    let server = McpServer::start(client.clone(), tokens, options)
        .await
        .with_context(|| format!("failed to listen on 127.0.0.1:{}", args.port))?;
    errln!(
        "Serving MCP on {}; press Ctrl-C to stop",
        connect::local_url(server.local_addr().port())
    );
    stop.await;
    server.stop().await;
    Ok(())
}

pub(crate) fn mcp(tokens: &Tokens, command: McpCommand, json: bool) -> Result<()> {
    let McpCommand::Token(command) = command;
    match command {
        TokenCommand::Add {
            name,
            tier,
            accounts,
        } => {
            let access = Access {
                tier,
                accounts: (!accounts.is_empty()).then_some(accounts),
            };
            let new = tokens.add(&name, access)?;
            if json {
                json::print_keyed("token", &JsonToken::new(&new.token, Some(new.secret)))?;
            } else {
                errln!(
                    "Token `{}` made; the agent sends it as `Authorization: Bearer <token>`. \
                     It isn't shown again:",
                    printable(&new.token.name)
                );
                outln!("{}", new.secret)?;
                errln!("\n{}", connecting(&new.secret));
            }
        }
        TokenCommand::List => {
            let list = tokens.list()?;
            if json {
                let list: Vec<_> = list.iter().map(|t| JsonToken::new(t, None)).collect();
                json::print_keyed("tokens", &list)?;
            } else if list.is_empty() {
                errln!("No tokens; add one with `catmail mcp token add <name>`");
            } else {
                let rows = list
                    .iter()
                    .map(|t| {
                        vec![
                            printable(&t.name).into_owned(),
                            t.access.tier.to_string(),
                            t.access.accounts.as_ref().map_or_else(
                                || "all".to_owned(),
                                |a| printable(&a.join(", ")).into_owned(),
                            ),
                            display::date(Some(t.created_at)),
                        ]
                    })
                    .collect();
                print_table(&["NAME", "TIER", "ACCOUNTS", "CREATED"], rows)?;
            }
        }
        TokenCommand::Rm { name } => {
            if !tokens.remove(&name)? {
                bail!("no token named `{name}`");
            }
            if !json {
                errln!("Token `{}` taken away", printable(&name));
            }
        }
    }
    Ok(())
}

/// Formats client setup snippets for connecting agents with `secret`.
fn connecting(secret: &str) -> String {
    let url = connect::local_url(DEFAULT_PORT);
    let mut text = String::from(
        "To add catmail to an agent on this machine (`catmail serve` on its default port):\n",
    );
    for example in connect::examples(&url, secret) {
        text.push_str(&format!("\n  {}:\n", example.agent));
        for line in example.commands.lines() {
            text.push_str(&format!("    {line}\n"));
        }
        if let Some(note) = example.note {
            text.push_str(&format!("    {note}\n"));
        }
    }
    text.push('\n');
    text.push_str(connect::REMOTE_NOTE);
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Printed;

    #[test]
    fn tokens_are_added_listed_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = Tokens::new(dir.path());
        let add = |name: &str| TokenCommand::Add {
            name: name.into(),
            tier: Tier::Organize,
            accounts: vec!["a@example.com".into()],
        };
        mcp(&tokens, McpCommand::Token(add("laptop")), true).unwrap();
        assert!(mcp(&tokens, McpCommand::Token(add("laptop")), true).is_err());
        let access = &tokens.list().unwrap()[0].access;
        assert_eq!(access.tier, Tier::Organize);
        assert_eq!(
            access.accounts.as_deref(),
            Some(&["a@example.com".to_owned()][..])
        );
        mcp(&tokens, McpCommand::Token(TokenCommand::List), true).unwrap();
        let rm = || TokenCommand::Rm {
            name: "laptop".into(),
        };
        mcp(&tokens, McpCommand::Token(rm()), true).unwrap();
        let e = mcp(&tokens, McpCommand::Token(rm()), true).unwrap_err();
        assert!(e.to_string().contains("no token named"));
        assert!(tokens.list().unwrap().is_empty());
    }

    /// The status line the server on `port` answers an MCP `initialize` from `secret` with.
    fn status_for(port: u16, secret: &str) -> String {
        use std::io::{Read, Write};

        let body = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#;
        let mut stream = std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        let timeout = Some(std::time::Duration::from_secs(30));
        stream.set_read_timeout(timeout).unwrap();
        write!(
            stream,
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {secret}\r\n\
             Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).unwrap();
        let answer = String::from_utf8_lossy(&answer);
        answer.lines().next().unwrap_or_default().to_owned()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn serve_answers_the_tokens_there_are_until_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let (client, _) = crate::test_support::client(&dir.path().join("data"));
        let tokens = Tokens::new(dir.path().join("config"));
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let printed = Printed::default();
        let serving = tokio::spawn(printed.during({
            let (client, tokens) = (client.clone(), tokens.clone());
            async move {
                // Port 0: whichever is free, as the line it prints says.
                let stopped = async { stopped.await.unwrap() };
                serve(&client, tokens, Serve { port: 0 }, stopped).await
            }
        }));
        let started = std::time::Instant::now();
        let port: u16 = loop {
            let said = printed.err();
            let url = said.lines().find_map(|line| {
                let line = line.strip_prefix("Serving MCP on http://127.0.0.1:")?;
                line.strip_suffix("/mcp; press Ctrl-C to stop")
            });
            if let Some(port) = url {
                break port.parse().unwrap();
            }
            assert!(!serving.is_finished(), "{said}");
            assert!(started.elapsed().as_secs() < 60, "not serving: {said}");
            tokio::task::yield_now().await;
        };
        assert!(printed.err().starts_with("No MCP tokens yet"));
        assert_eq!(printed.out(), "");

        let status = |secret: String| async move {
            tokio::task::spawn_blocking(move || status_for(port, &secret))
                .await
                .unwrap()
        };
        assert_eq!(
            status("catmail_none".into()).await,
            "HTTP/1.1 401 Unauthorized"
        );
        // A token added while it runs is taken at once.
        let access = Access {
            tier: Tier::Read,
            accounts: None,
        };
        let secret = tokens.add("laptop", access).unwrap().secret;
        assert_eq!(status(secret.clone()).await, "HTTP/1.1 200 OK");

        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    }

    #[test]
    fn a_new_token_comes_with_the_commands_that_use_it() {
        let text = connecting("catmail_00");
        assert!(text.contains(
            "    claude mcp add --transport http catmail http://127.0.0.1:8642/mcp \\\n      \
             --header \"Authorization: Bearer catmail_00\"\n"
        ));
        assert!(text.contains("    export CATMAIL_MCP_TOKEN=catmail_00\n"));
    }
}
