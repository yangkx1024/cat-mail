//! Settings › Accounts without its widgets: what removing an account or a sending address
//! asks, and what the forms for an address start with.

use catmail_core::{Account, AccountAuth, Identity, IdentityId};

use crate::confirm::Confirm;
use crate::i18n::Text;
use crate::mailbox::AccountEntry;

pub fn remove_account(entry: &AccountEntry) -> Confirm {
    let description = match entry.account.auth {
        AccountAuth::Password => Text::key("settings.accounts.remove_account_password_desc"),
        AccountAuth::OAuth(_) => Text::key("settings.accounts.remove_account_oauth_desc"),
    };
    Confirm {
        title: Text::key("settings.accounts.remove_title").arg("email", &entry.account.email),
        description,
        action: Text::key("common.remove"),
    }
}

/// Under the account's address: how it signs in, its IMAP server for a password, which
/// the user doesn't choose with a provider.
pub fn signs_in(account: &Account) -> Text {
    match account.auth {
        AccountAuth::Password => (&account.imap.host).into(),
        AccountAuth::OAuth(provider) => {
            Text::key("settings.accounts.signed_in_with").arg("provider", provider.name())
        }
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
        title: Text::key("settings.accounts.remove_title").arg("email", &identity.email),
        description: Text::key("settings.accounts.remove_address_desc").arg("default", default),
        action: Text::key("common.remove"),
    })
}

pub fn identity(entry: &AccountEntry, id: IdentityId) -> Option<&Identity> {
    entry.identities.iter().find(|i| i.id == id)
}

pub fn rename_title(identity: &Identity) -> Text {
    Text::key("settings.accounts.rename_title").arg("email", &identity.email)
}

pub fn new_identity_title(entry: &AccountEntry) -> Text {
    Text::key("settings.accounts.new_address_title").arg("email", &entry.account.email)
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
