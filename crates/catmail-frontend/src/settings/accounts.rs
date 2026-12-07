//! View helpers for Settings › Accounts: removal prompts, auth subtitles, and identity
//! form defaults.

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

/// Returns the subtitle under an account address: the IMAP host for password auth, or the
/// OAuth provider name.
pub fn signs_in(account: &Account) -> Text {
    match account.auth {
        AccountAuth::Password => (&account.imap.host).into(),
        AccountAuth::OAuth(provider) => {
            Text::key("settings.accounts.signed_in_with").arg("provider", provider.name())
        }
    }
}

/// Builds a confirmation prompt to remove an identity, or `None` if it no longer exists.
pub fn remove_identity(entry: &AccountEntry, id: IdentityId) -> Option<Confirm> {
    let identity = identity(entry, id)?;
    // Default identity is listed first.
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

/// Returns the default identity's display name to prefill a new identity.
pub fn new_identity_name(entry: &AccountEntry) -> Option<String> {
    entry
        .identities
        .iter()
        .find(|i| i.is_default)
        .and_then(|i| i.display_name.clone())
}
