//! Settings › Accounts without its widgets: what removing an account or a sending address
//! asks, and what the forms for an address start with.

use catmail_core::{Account, AccountAuth, Identity, IdentityId};

use crate::confirm::Confirm;
use crate::mailbox::AccountEntry;

pub fn remove_account(entry: &AccountEntry) -> Confirm {
    let secret = match entry.account.auth {
        AccountAuth::Password => "password",
        AccountAuth::OAuth(_) => "sign-in",
    };
    Confirm {
        title: format!("Remove “{}”?", entry.account.email),
        description: format!(
            "Its mail, drafts and outbox are deleted from this computer, and its {secret} \
             from the keyring. Nothing changes on the server."
        ),
        action: "Remove",
    }
}

/// Under the account's address: how it signs in, its IMAP server for a password, which
/// the user doesn't choose with a provider.
pub fn signs_in(account: &Account) -> String {
    match account.auth {
        AccountAuth::Password => account.imap.host.clone(),
        AccountAuth::OAuth(provider) => format!("Signed in with {}", provider.name()),
    }
}

/// Removing one of the account's addresses, asked first; `None` if it is gone.
pub fn remove_identity(entry: &AccountEntry, id: IdentityId) -> Option<Confirm> {
    let identity = identity(entry, id)?;
    // The default is listed first.
    let default = entry
        .identities
        .first()
        .map_or(&entry.account.email, |i| &i.email);
    Some(Confirm {
        title: format!("Remove “{}”?", identity.email),
        description: format!(
            "Drafts from it will be sent from {default} instead, and its password is deleted \
             from the keyring."
        ),
        action: "Remove",
    })
}

pub fn identity(entry: &AccountEntry, id: IdentityId) -> Option<&Identity> {
    entry.identities.iter().find(|i| i.id == id)
}

pub fn rename_title(identity: &Identity) -> String {
    format!("Name for {}", identity.email)
}

pub fn new_identity_title(entry: &AccountEntry) -> String {
    format!("New address for {}", entry.account.email)
}

/// The name a new address of the account starts with: the default's, most often the
/// user's own.
pub fn new_identity_name(entry: &AccountEntry) -> Option<String> {
    entry
        .identities
        .iter()
        .find(|i| i.is_default)
        .and_then(|i| i.display_name.clone())
}
