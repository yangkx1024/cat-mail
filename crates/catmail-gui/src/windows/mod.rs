//! What the main window opens over it or shows in its place: a composer's window, the
//! settings dialog, the rules that sort arriving mail with their dialog, and the login
//! forms (the sign-in page while there is no account, and another address an account
//! sends as); and backing up and restoring, which Settings and the sign-in page start.

pub(crate) mod backup;
pub(crate) mod composer;
pub(crate) mod login;
pub(crate) mod rules;
pub(crate) mod settings;
