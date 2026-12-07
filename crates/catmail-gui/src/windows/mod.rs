//! Secondary windows, dialogs, and full-window flows for the application:
//!
//! - [`backup`]: Back up and restore local mail data and settings.
//! - [`composer`]: Compose, reply to, and forward messages in dedicated windows.
//! - [`login`]: Sign in to accounts, reauthorize providers, and add sending addresses.
//! - [`rules`]: Manage mail sorting rules, blocked senders, and rule review dialogs.
//! - [`settings`]: Configure general, appearance, account, reading, rule, and agent preferences.

pub(crate) mod backup;
pub(crate) mod composer;
pub(crate) mod login;
pub(crate) mod rules;
pub(crate) mod settings;
