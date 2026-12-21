//! Where the device token lives on this computer (plan, section 8; SYNC.md,
//! section 8). The Rust core keeps it; Electron never holds it.
//!
//! - [`KeyringStore`]: the system keyring through `keyring-core`, under
//!   service `Crewline` (the name before Teambrew) and account `device-token:<instance_id>`. On Linux the
//!   store is the Secret Service over D-Bus (`zbus-secret-service-keyring-store`,
//!   behind the `keyring-secret-service` feature). Tests use keyring-core's
//!   mock store and never touch a real keyring.
//! - With no usable keyring ([`probe`] fails), the person picks one of two:
//!   - "Sign in each time Teambrew opens": [`SessionStore`], memory only.
//!   - "Save on this computer without encryption": [`FileStore`],
//!     `sync/<instance_id>.token`, 0600, readable by anything running as this
//!     OS user (the Settings screen says so).
//!
//! The keyring spike (S1, 2026-12-18, Ubuntu with gnome-keyring): keyring-core
//! 1.1.0 with zbus-secret-service-keyring-store 1.0.1 (feature
//! rt-tokio-crypto-rust) passes [`probe`] and a set, get and delete round trip
//! against a private Secret Service: gnome-keyring-daemon unlocked with a
//! throwaway password in its own `dbus-run-session`, with a throwaway HOME and
//! runtime folder, so no real keyring is touched. The ignored test
//! `keyring_spike_secret_service_round_trip` in `tests/sync-s1_device.rs`
//! re-runs it. oo7 0.7.3 (the route to the Secret portal inside a strict
//! snap) declares rust-version 1.95, above the workspace's 1.90, so it is
//! not a dependency yet. Not tested: the snap's portal, KDE, Windows and the
//! MSIX; the two no-keyring choices cover them until they are.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use keyring_core::{CredentialStore, Entry};
use serde::{Deserialize, Serialize};

use super::Paths;
use crate::error::{Error, Result};

/// The keychain service name. It keeps the name from before the rename to
/// Teambrew, so the device tokens saved by earlier versions are still found.
pub const SERVICE: &str = "Crewline";

pub trait SecretStore: Send + Sync {
    fn get(&self, instance_id: &str) -> Result<Option<String>>;
    fn set(&self, instance_id: &str, token: &str) -> Result<()>;
    fn delete(&self, instance_id: &str) -> Result<()>;
}

/// The person's choice, kept in the copy's settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenStorage {
    #[default]
    Keyring,
    /// "Sign in each time Teambrew opens".
    Session,
    /// "Save on this computer without encryption".
    File,
}

fn account(instance_id: &str) -> String {
    format!("device-token:{instance_id}")
}

/// Memory only: after a restart the copy stays readable and the state is
/// `signin_needed`.
#[derive(Default)]
pub struct SessionStore {
    tokens: Mutex<HashMap<String, String>>,
}

impl SecretStore for SessionStore {
    fn get(&self, instance_id: &str) -> Result<Option<String>> {
        Ok(self.tokens.lock().unwrap_or_else(|e| e.into_inner()).get(instance_id).cloned())
    }
    fn set(&self, instance_id: &str, token: &str) -> Result<()> {
        self.tokens.lock().unwrap_or_else(|e| e.into_inner()).insert(instance_id.into(), token.into());
        Ok(())
    }
    fn delete(&self, instance_id: &str) -> Result<()> {
        self.tokens.lock().unwrap_or_else(|e| e.into_inner()).remove(instance_id);
        Ok(())
    }
}

/// `sync/<instance_id>.token`, 0600, written atomically.
pub struct FileStore {
    dir: std::path::PathBuf,
}

impl FileStore {
    pub fn new(dir: &std::path::Path) -> FileStore {
        FileStore { dir: dir.to_path_buf() }
    }
}

impl SecretStore for FileStore {
    fn get(&self, instance_id: &str) -> Result<Option<String>> {
        let p = Paths::new(&self.dir, instance_id)?.token_file();
        match std::fs::read_to_string(&p) {
            Ok(s) => Ok(Some(s.trim().to_string()).filter(|s| !s.is_empty())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    fn set(&self, instance_id: &str, token: &str) -> Result<()> {
        let paths = Paths::new(&self.dir, instance_id)?;
        paths.ensure_dirs()?;
        super::write_atomic(&paths.token_file(), token.as_bytes())
    }
    fn delete(&self, instance_id: &str) -> Result<()> {
        let p = Paths::new(&self.dir, instance_id)?.token_file();
        match std::fs::remove_file(p) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

/// The system keyring, through one keyring-core store.
pub struct KeyringStore {
    store: Arc<CredentialStore>,
}

fn keyring_err(e: keyring_core::Error) -> Error {
    Error::Refused(format!("the system keyring answered: {e}"))
}

impl KeyringStore {
    pub fn new(store: Arc<CredentialStore>) -> KeyringStore {
        KeyringStore { store }
    }

    /// This platform's keyring, when this build has one.
    pub fn platform() -> Result<KeyringStore> {
        #[cfg(feature = "keyring-secret-service")]
        {
            let store = zbus_secret_service_keyring_store::Store::new().map_err(keyring_err)?;
            Ok(KeyringStore::new(store))
        }
        #[cfg(not(feature = "keyring-secret-service"))]
        {
            Err(Error::Refused("this build has no system keyring store".into()))
        }
    }

    fn entry(&self, instance_id: &str) -> Result<Entry> {
        Entry::new_in_store(&self.store, SERVICE, &account(instance_id)).map_err(keyring_err)
    }
}

impl SecretStore for KeyringStore {
    fn get(&self, instance_id: &str) -> Result<Option<String>> {
        match self.entry(instance_id)?.get_password() {
            Ok(t) => Ok(Some(t)),
            Err(keyring_core::Error::NoEntry) => Ok(None),
            Err(e) => Err(keyring_err(e)),
        }
    }
    fn set(&self, instance_id: &str, token: &str) -> Result<()> {
        self.entry(instance_id)?.set_password(token).map_err(keyring_err)
    }
    fn delete(&self, instance_id: &str) -> Result<()> {
        match self.entry(instance_id)?.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
            Err(e) => Err(keyring_err(e)),
        }
    }
}

/// Sets, reads and deletes a random entry. When this fails at sign-in, the
/// form asks the two no-keyring questions.
pub fn probe(store: &dyn SecretStore) -> Result<()> {
    let id = format!("probe-{}", crate::clock::new_id());
    let token = super::super::authority::device::new_token();
    store.set(&id, &token)?;
    let back = store.get(&id)?;
    store.delete(&id)?;
    if back.as_deref() != Some(token.as_str()) {
        return Err(Error::Refused("the system keyring did not give the token back".into()));
    }
    if store.get(&id)?.is_some() {
        return Err(Error::Refused("the system keyring did not delete the probe".into()));
    }
    Ok(())
}

/// The store for a choice. `Keyring` falls back to an error the form turns
/// into the two questions.
pub fn store_for(dir: &std::path::Path, storage: TokenStorage) -> Result<Arc<dyn SecretStore>> {
    Ok(match storage {
        TokenStorage::Keyring => Arc::new(KeyringStore::platform()?),
        TokenStorage::Session => Arc::new(SessionStore::default()),
        TokenStorage::File => Arc::new(FileStore::new(dir)),
    })
}
