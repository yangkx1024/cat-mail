//! The crate's integration tests, against the fake servers of `catmail-testkit` and, in
//! [`dovecot`], real ones. One test binary: each one links the whole engine, and they
//! share [`common`].

mod bodies;
mod common;
mod dovecot;
mod drafts;
mod folders;
mod gmail;
mod identities;
mod lifecycle;
mod oauth;
mod ops;
mod prefetch;
mod search;
mod send;
mod sync;
mod watch;
