//! secrets — Location for the connection's API key (issue #38 H3).
//!
//! settings.json is in plain text and goes out in the synchronization/backup/dotfiles repository. Just put the key here.
//! The item name is `mycoder.connection.<connection id>` ([`service_name`]) and the account is `api-key`.
//!
//! Linux is not yet connected to persistent keychain (Secret Service) (requires build dependency of D-Bus) =
//! Returns [`KeychainUnavailable`] to indicate that it cannot be saved. keychain of macOS that was connected in the past /
//! Windows's credential manager was removed by specializing Linux.
//!
//! Use [`MemoryStore`] to test and launch isolated offscreen (do not touch real keychain).
//! Which one to use is determined by caller (starting the app) — this crate does not go to keychain by default.

use anyhow::Result;
use std::collections::BTreeMap;
use std::sync::Mutex;

/// key storage.
pub trait SecretStore: Send + Sync {
    /// Do you have a key? **I want to confirm without reading the contents** (without displaying a permission dialog).
    fn contains(&self, connection_id: &str) -> Result<bool>;
    /// Read the key (if not, `None`). Called only to wake up the agent (from the background thread).
    fn get(&self, connection_id: &str) -> Result<Option<String>>;
    /// Write the key (replace it if you have it).
    fn set(&self, connection_id: &str, secret: &str) -> Result<()>;
    /// Delete the key (successful even without it).
    fn delete(&self, connection_id: &str) -> Result<()>;
}

/// keychain item name (service name).
pub fn service_name(connection_id: &str) -> String {
    format!("mycoder.connection.{connection_id}")
}

/// Account name of the keychain item (the same for every connection; connections are distinguished by the service name).
pub const ACCOUNT: &str = "api-key";

/// Keys cannot be stored in the keychain on this OS (Linux is not yet connected). The UI uses this to show a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeychainUnavailable;

impl std::fmt::Display for KeychainUnavailable {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "Keychain is not yet supported on this OS")
    }
}

impl std::error::Error for KeychainUnavailable {}

/// Keychain (everything returns [`KeychainUnavailable`] on Linux, which is not yet connected).
#[derive(Debug, Default, Clone, Copy)]
pub struct Keychain;

impl SecretStore for Keychain {
    fn contains(&self, _connection_id: &str) -> Result<bool> {
        Err(KeychainUnavailable.into())
    }

    fn get(&self, _connection_id: &str) -> Result<Option<String>> {
        Err(KeychainUnavailable.into())
    }

    fn set(&self, _connection_id: &str, _secret: &str) -> Result<()> {
        Err(KeychainUnavailable.into())
    }

    fn delete(&self, _connection_id: &str) -> Result<()> {
        Ok(())
    }
}

/// Memory-only store (for tests and isolated offscreen runs; disappears when the process exits).
#[derive(Debug, Default)]
pub struct MemoryStore {
    secrets: Mutex<BTreeMap<String, String>>,
}

impl MemoryStore {
    fn secrets(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, String>> {
        // Even if a previous owner panicked inside, the value (just a copy) is still usable.
        self.secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl SecretStore for MemoryStore {
    fn contains(&self, connection_id: &str) -> Result<bool> {
        Ok(self.secrets().contains_key(connection_id))
    }

    fn get(&self, connection_id: &str) -> Result<Option<String>> {
        Ok(self.secrets().get(connection_id).cloned())
    }

    fn set(&self, connection_id: &str, secret: &str) -> Result<()> {
        self.secrets()
            .insert(connection_id.to_string(), secret.to_string());
        Ok(())
    }

    fn delete(&self, connection_id: &str) -> Result<()> {
        self.secrets().remove(connection_id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_memory_store_keeps_keys_per_connection() {
        let store = MemoryStore::default();
        assert!(!store.contains("glm").expect("check succeeded"));
        store.set("glm", "zk-1").expect("I can write");
        store.set("glm", "zk-2").expect("can replace");
        store.set("ds", "sk").expect("I can write");
        assert!(store.contains("glm").expect("check succeeded"));
        assert_eq!(store.get("glm").expect("Can read").as_deref(), Some("zk-2"));
        store.delete("glm").expect("can delete");
        store.delete("glm").expect("success even when missing");
        assert_eq!(store.get("glm").expect("Can read"), None);
        assert_eq!(store.get("ds").expect("Can read").as_deref(), Some("sk"));
    }

    #[test]
    fn keychain_items_are_named_per_connection() {
        assert_eq!(service_name("glm"), "mycoder.connection.glm");
    }
}
