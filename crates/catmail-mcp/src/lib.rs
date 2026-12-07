//! MCP server for catmail: the tools AI agents call, token authentication, and the
//! local Streamable HTTP server. Hosted by whichever process owns the engine
//! (`catmail serve` or the desktop app), requiring only a
//! [`MailClient`](catmail_core::MailClient). See `docs/architecture/mcp.md`.

#![forbid(unsafe_code)]

pub mod connect;
mod http;
mod limits;
mod output;
#[cfg(test)]
mod tests;
mod tokens;
mod tools;
mod uploads;

pub use http::{DEFAULT_PORT, McpServer, ServeOptions};
pub use limits::TokenLimits;
pub use tokens::{Access, NewToken, Tier, Token, TokenError, Tokens};

/// Generates an opaque handle (16 random bytes, hex-encoded) for client round-trips such
/// as `requestState` and upload URLs, making handles unguessable capabilities.
pub(crate) fn random_handle() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("random bytes");
    hex::encode(bytes)
}

/// Tracing filter directive for the server's own lifecycle and auth logs (listening,
/// stopped, rejected tokens).
pub const LOG_FILTER: &str = "catmail_mcp=info";
