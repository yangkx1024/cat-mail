//! Integration tests against the real servers started by `testenv/dovecot/run.sh`
//! ([`testenv`]): Dovecot IMAP ([`imap`]) and SMTP submission relaying to a mailpit sink
//! ([`submission`]). Tests skip automatically when the servers are not running.

mod imap;
mod submission;
mod testenv;
