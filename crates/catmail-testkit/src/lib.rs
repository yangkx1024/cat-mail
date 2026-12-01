//! Protocol test environment for catmail.
//!
//! [`FakeImap`] is a small in-process IMAP server with mutable mailboxes and fault
//! injection (dropped connections, duplicate or reordered responses, missing CONDSTORE,
//! UIDVALIDITY changes, plaintext injection after STARTTLS, refused or unanswered
//! APPENDs). It implements just enough of IMAP4rev1 for the sync engine, body downloads
//! (BODYSTRUCTURE and body sections are derived from each message's raw form) and
//! saving sent messages. [`FakeSmtp`] does the same for submission: it records what it
//! delivers and can refuse, stall or lose the confirmation of a message. [`FakeHttp`]
//! serves remote images, answering or holding each request as the test says.
//! [`FakeTokenEndpoint`] stands in for an OAuth provider: it approves sign-ins and hands
//! out tokens, checking the client, the redirect and the PKCE verifier. All run on
//! every CI platform. Real-server tests against Dovecot live in `testenv/`.

#![forbid(unsafe_code)]

mod graph;
mod http;
mod imap;
mod oauth;
mod sasl;
mod smtp;
mod tls;

pub use graph::{FakeGraph, GraphState};
pub use http::{FakeHttp, Reply, Request, response};
pub use imap::{FakeImap, FakeMailbox, FakeMessage, Faults, LoggedCommand, Previews, ServerState};
pub use oauth::{FakeTokenEndpoint, TokenState, browse, form_value};
pub use smtp::{FakeSmtp, ReceivedMessage, SmtpFaults, SmtpState};
pub use tls::TestCert;
