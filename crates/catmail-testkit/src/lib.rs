//! In-process protocol test servers for catmail.
//!
//! [`FakeImap`] is an in-process IMAP server with mutable mailboxes and fault injection.
//! It can drop connections, duplicate or reorder responses, omit CONDSTORE, change
//! UIDVALIDITY, inject plaintext after STARTTLS, and refuse or ignore APPEND commands.
//! It implements enough of IMAP4rev1 for the sync engine, body downloads, and saving
//! sent messages, deriving BODYSTRUCTURE and body sections from each raw message.
//! [`FakeSmtp`] simulates SMTP submission: it records delivered messages and can refuse,
//! stall, or drop the confirmation of a message. [`FakeHttp`] serves remote images and
//! answers or holds each request as configured. [`FakeTokenEndpoint`] simulates an OAuth
//! provider: it approves sign-ins and issues tokens while verifying the client, redirect
//! URI, and PKCE verifier. All servers run on every CI platform; real-server tests
//! against Dovecot live in `testenv/`.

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
