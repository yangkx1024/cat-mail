use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use keyring_core::api::CredentialStore;
use secrecy::{ExposeSecret, SecretString};

use crate::{Error, Result};

/// Storage for account passwords. Calls may block.
pub trait SecretStore: Send + Sync {
    fn set(&self, key: &str, secret: &SecretString) -> Result<()>;
    fn get(&self, key: &str) -> Result<Option<SecretString>>;
    /// Deleting a missing key is not an error.
    fn delete(&self, key: &str) -> Result<()>;
}

/// The OS credential store: Secret Service on Linux, Keychain on macOS,
/// Credential Manager on Windows.
pub(crate) struct KeyringSecrets {
    service: String,
    /// The OS's store, opened by the first call that needs it. A failure isn't kept, so the
    /// next call finds a Secret Service provider that has started since.
    store: Mutex<Option<Arc<CredentialStore>>>,
}

impl KeyringSecrets {
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
            store: Mutex::default(),
        }
    }

    fn entry(&self, key: &str) -> Result<keyring_core::Entry> {
        self.store()?
            .build(&self.service, key, None)
            .map_err(keyring_error)
    }

    fn store(&self) -> Result<Arc<CredentialStore>> {
        let mut store = self.store.lock().unwrap();
        if let Some(store) = &*store {
            return Ok(store.clone());
        }
        let opened = open_store().map_err(|e| Error::Secrets(format!("{e}{NO_PROVIDER}")))?;
        Ok(store.insert(opened).clone())
    }
}

/// Opens the OS's credential store, the one the `keyring` crate picks.
fn open_store() -> keyring_core::Result<Arc<CredentialStore>> {
    #[cfg(target_os = "macos")]
    let store = apple_native_keyring_store::keychain::Store::new()?;
    #[cfg(windows)]
    let store = windows_native_keyring_store::Store::new()?;
    #[cfg(all(unix, not(target_os = "macos")))]
    let store = zbus_secret_service_keyring_store::Store::new()?;
    Ok(store)
}

impl Default for KeyringSecrets {
    fn default() -> Self {
        Self::new("catmail")
    }
}

impl SecretStore for KeyringSecrets {
    fn set(&self, key: &str, secret: &SecretString) -> Result<()> {
        self.entry(key)?
            .set_password(secret.expose_secret())
            .map_err(keyring_error)
    }

    fn get(&self, key: &str) -> Result<Option<SecretString>> {
        match self.entry(key)?.get_password() {
            Ok(secret) => Ok(Some(secret.into())),
            Err(keyring_core::Error::NoEntry) => Ok(None),
            Err(e) => Err(keyring_error(e)),
        }
    }

    fn delete(&self, key: &str) -> Result<()> {
        match self.entry(key)?.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
            Err(e) => Err(keyring_error(e)),
        }
    }
}

const NO_PROVIDER: &str =
    " (is a Secret Service provider such as gnome-keyring or KeePassXC running?)";

fn keyring_error(e: keyring_core::Error) -> Error {
    let hint = match e {
        keyring_core::Error::NoStorageAccess(_) => NO_PROVIDER,
        _ => "",
    };
    Error::Secrets(format!("{e}{hint}"))
}

/// In-process secret store. Nothing is persisted; meant for tests.
#[derive(Default)]
pub struct MemorySecrets {
    secrets: Mutex<HashMap<String, SecretString>>,
}

impl SecretStore for MemorySecrets {
    fn set(&self, key: &str, secret: &SecretString) -> Result<()> {
        self.secrets
            .lock()
            .unwrap()
            .insert(key.into(), secret.clone());
        Ok(())
    }

    fn get(&self, key: &str) -> Result<Option<SecretString>> {
        Ok(self.secrets.lock().unwrap().get(key).cloned())
    }

    fn delete(&self, key: &str) -> Result<()> {
        self.secrets.lock().unwrap().remove(key);
        Ok(())
    }
}
