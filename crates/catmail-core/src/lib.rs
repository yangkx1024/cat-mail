//! The catmail engine and the [`MailClient`] facade.
//!
//! Frontends (CLI, GUI) depend on this crate only. Every public async method is
//! executor-agnostic: work runs on a tokio runtime owned by (or handed to) the client,
//! so the futures can be awaited from a UI toolkit's main loop as well as from tokio.

#![forbid(unsafe_code)]

mod accounts;
mod body;
mod client;
pub mod display;
mod drafts;
mod engine;
mod error;
pub mod logging;
mod oauth;
/// Helpers and types that renderers of [`MessageBody::html`] use to resolve and block images.
pub mod html {
    pub use catmail_html::{
        DarkPalette, Image, QUOTE_FOLD_STYLE, QuoteLabels, Served, ServedImage, cid_image_ids,
        embed_inline_images, escape, fold_trailing_quote, plain_text_html, quoted_text_html,
        remote_image_url, serve_images, without_sheet,
    };
    pub use catmail_proto::http::RemoteImage;
}
mod search;
mod send;
mod sync;
mod task;
#[cfg(feature = "test-support")]
pub mod test_support;

pub use accounts::Verify;
pub use body::filename::safe_filename;
pub use body::images::RemoteImageStream;
pub use catmail_proto::TlsConfig;
#[cfg(feature = "test-support")]
pub use catmail_proto::oauth::Registration;
/// Helpers that create user-only files and directories, and remove a file that may be
/// gone already, used for frontend data stored outside the data directory (such as MCP
/// tokens in the config directory).
pub use catmail_store::{create_private_dir, private_file_options, remove_if_exists};
pub use catmail_types::*;
pub use client::backup;
pub use client::{DraftEditor, MailClient, MailClientBuilder};
pub use drafts::addresses::{format_addresses, parse_addresses, split_addresses};
pub use drafts::adopt::{ImportedDraft, Unfinished};
pub use drafts::{EditMark, named_as_image};
pub use engine::config::{APP_ID, Config, DataDirLock};
#[cfg(feature = "test-support")]
pub use engine::oauth::OAuthSetup;
pub use engine::secrets::{MemorySecrets, SecretStore};
pub use engine::settings::{BodyPrefetch, EngineTuning, SyncSchedule};
pub use error::{Error, HttpError, ImapError, OAuthError, Result, SmtpError, StoreError};
pub use logging::version::{VERSION, commit};
pub use oauth::{OAuthGrant, SignIn};
pub use secrecy::{ExposeSecret, SecretString};
pub use send::{DraftRevision, SendPreview};
/// Error returned by [`MailClient::subscribe`]'s receiver when it lags behind or the
/// engine shuts down.
pub use tokio::sync::broadcast::error::RecvError;
