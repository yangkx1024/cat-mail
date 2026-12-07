//! Connection snippets for adding the catmail MCP server to Claude Code and Codex,
//! shown in the app's Settings › Agents and by `catmail mcp token add`.

use std::net::Ipv4Addr;

use crate::http::PATH;

/// Environment variable from which Codex reads the bearer token (Codex does not accept
/// bearer tokens on the command line or in its config file).
pub const CODEX_TOKEN_VAR: &str = "CATMAIL_MCP_TOKEN";

/// Placeholder shown in connection examples when the raw token secret is not available.
pub const TOKEN_PLACEHOLDER: &str = "<token>";

/// Server name registered in agent configurations.
const NAME: &str = "catmail";

/// Guidance for connecting from another device instead of using [`local_url`].
pub const REMOTE_NOTE: &str =
    "On another device, use the HTTPS address tailscale serve or the tunnel gives instead.";

pub fn local_url(port: u16) -> String {
    format!("http://{}:{port}{PATH}", Ipv4Addr::LOCALHOST)
}

/// Connection instructions for adding the server to a specific agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Example {
    pub agent: &'static str,
    /// POSIX shell commands, with long commands wrapped between options using `\`.
    pub commands: String,
    /// Optional additional setup note for the agent.
    pub note: Option<&'static str>,
}

/// Builds connection examples for Claude Code and Codex targeting `url` with `token`.
pub fn examples(url: &str, token: &str) -> [Example; 2] {
    [
        Example {
            agent: "Claude Code",
            commands: format!(
                "claude mcp add --transport http {NAME} {url} \\\n  \
                 --header \"Authorization: Bearer {token}\""
            ),
            note: None,
        },
        Example {
            agent: "Codex",
            commands: format!(
                "codex mcp add {NAME} --url {url} \\\n  \
                 --bearer-token-env-var {CODEX_TOKEN_VAR}\n\
                 export {CODEX_TOKEN_VAR}={token}"
            ),
            note: Some(
                "Codex reads the token from CATMAIL_MCP_TOKEN: set it wherever Codex runs, \
                 such as in your shell's profile.",
            ),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn examples_carry_the_address_and_token() {
        let url = local_url(8642);
        assert_eq!(url, "http://127.0.0.1:8642/mcp");
        let [claude, codex] = examples(&url, "catmail_00");
        assert_eq!(
            claude.commands,
            r#"claude mcp add --transport http catmail http://127.0.0.1:8642/mcp \
  --header "Authorization: Bearer catmail_00""#
        );
        assert_eq!(
            codex.commands,
            r#"codex mcp add catmail --url http://127.0.0.1:8642/mcp \
  --bearer-token-env-var CATMAIL_MCP_TOKEN
export CATMAIL_MCP_TOKEN=catmail_00"#
        );
        assert!(codex.note.unwrap().contains(CODEX_TOKEN_VAR));
    }
}
