//! Owner-scoped per-installation voice provider bindings for voice-capable Apps (P3 Duplex).
//!
//! Binding an App installation to a voice provider records the owner's choice for that
//! installation without mutating the kernel's global read-aloud TTS selection.
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use super::VOICE_PROVIDERS;
use crate::error::DaemonError;

const BINDINGS_FILE_NAME: &str = "app-bindings.json";
const MAX_INSTALLATION_ID_LEN: usize = 128;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct PersistedBindings {
    /// `owner_id -> installation_id -> provider_id`
    #[serde(default)]
    owners: BTreeMap<String, BTreeMap<String, String>>,
}

/// Persistent, owner-isolated store mapping App `installation_id`s to registered voice providers.
pub struct AppVoiceBindings {
    dir: PathBuf,
    state: Mutex<PersistedBindings>,
}

fn refuse(code: &str, message: impl Into<String>, retryable: bool) -> DaemonError {
    DaemonError::RelayTransport {
        operation: "voice",
        code: code.to_string(),
        message: message.into(),
        retryable,
    }
}

pub fn validate_installation_id(installation_id: &str) -> Result<(), DaemonError> {
    let trimmed = installation_id.trim();
    if trimmed.is_empty()
        || trimmed != installation_id
        || trimmed.len() > MAX_INSTALLATION_ID_LEN
        || trimmed == "."
        || trimmed == ".."
        || !trimmed
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err(refuse(
            "voice_installation_invalid",
            "App installation id must be 1..=128 ASCII letters, digits, '.', '_', or '-'.",
            false,
        ));
    }
    Ok(())
}

pub fn validate_provider_id(provider_id: &str) -> Result<&'static str, DaemonError> {
    VOICE_PROVIDERS
        .iter()
        .find(|descriptor| descriptor.id == provider_id)
        .map(|descriptor| descriptor.id)
        .ok_or_else(|| {
            refuse(
                "voice_provider_unknown",
                format!("Voice provider `{provider_id}` is not registered on this kernel."),
                false,
            )
        })
}

impl AppVoiceBindings {
    pub fn new(dir: PathBuf) -> Arc<Self> {
        let persisted = std::fs::read(dir.join(BINDINGS_FILE_NAME))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Arc::new(Self {
            dir,
            state: Mutex::new(persisted),
        })
    }

    fn lock(&self) -> MutexGuard<'_, PersistedBindings> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn save(&self, state: &PersistedBindings) -> Result<(), DaemonError> {
        let bytes = serde_json::to_vec(state).map_err(|_| {
            refuse(
                "voice_binding_save_failed",
                "Cannot encode App voice provider bindings. Try again.",
                false,
            )
        })?;
        std::fs::create_dir_all(&self.dir)
            .and_then(|()| {
                crate::config::write_private_file(&self.dir.join(BINDINGS_FILE_NAME), &bytes)
            })
            .map_err(|_| {
                refuse(
                    "voice_binding_save_failed",
                    "Cannot save App voice provider bindings. Check disk space and permissions, then try again.",
                    true,
                )
            })
    }

    /// Binds `provider_id` to `installation_id` for `owner` and persists atomically.
    pub fn bind(
        &self,
        owner: &str,
        installation_id: &str,
        provider_id: &str,
    ) -> Result<(), DaemonError> {
        if owner.trim().is_empty() {
            return Err(refuse(
                "voice_owner_invalid",
                "A signed-in owner is required to bind a voice provider.",
                false,
            ));
        }
        validate_installation_id(installation_id)?;
        let canonical_provider = validate_provider_id(provider_id)?;

        let mut guard = self.lock();
        let mut next = guard.clone();
        next.owners
            .entry(owner.to_string())
            .or_default()
            .insert(installation_id.to_string(), canonical_provider.to_string());
        self.save(&next)?;
        *guard = next;
        Ok(())
    }

    /// Returns the voice provider bound to `installation_id` for `owner`, if any.
    pub fn get(&self, owner: &str, installation_id: &str) -> Option<String> {
        self.lock()
            .owners
            .get(owner)
            .and_then(|installs| installs.get(installation_id))
            .cloned()
    }

    /// Removes the binding for `installation_id` owned by `owner`.
    pub fn remove(&self, owner: &str, installation_id: &str) -> Result<bool, DaemonError> {
        let mut guard = self.lock();
        let mut next = guard.clone();
        let removed = next
            .owners
            .get_mut(owner)
            .and_then(|installs| installs.remove(installation_id))
            .is_some();
        if !removed {
            return Ok(false);
        }
        if next.owners.get(owner).is_some_and(BTreeMap::is_empty) {
            next.owners.remove(owner);
        }
        self.save(&next)?;
        *guard = next;
        Ok(true)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn path(&self) -> PathBuf {
        self.dir.join(BINDINGS_FILE_NAME)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_temp_dir::TestTempDir;

    #[test]
    fn bindings_isolate_owners_validate_inputs_and_persist_across_reload() {
        let temp = TestTempDir::new("voice-app-bindings");
        let dir = temp.path().join("voice");
        let store = AppVoiceBindings::new(dir.clone());

        assert!(store.bind("alice", "", "openai").is_err());
        assert!(store.bind("alice", "../escape", "openai").is_err());
        assert!(store.bind("alice", "app-1", "unknown-vendor").is_err());

        store.bind("alice", "app-1", "openai").unwrap();
        assert_eq!(store.get("alice", "app-1").as_deref(), Some("openai"));
        assert_eq!(store.get("bob", "app-1"), None);
        assert!(store.path().is_file());

        let reloaded = AppVoiceBindings::new(dir);
        assert_eq!(reloaded.get("alice", "app-1").as_deref(), Some("openai"));
        assert_eq!(reloaded.get("bob", "app-1"), None);

        assert!(reloaded.remove("alice", "app-1").unwrap());
        assert_eq!(reloaded.get("alice", "app-1"), None);
    }
}
