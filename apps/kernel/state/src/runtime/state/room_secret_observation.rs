//! MP-08/MP-10/MP-11: Room-scoped observation protection, below every client.
//! Values use zeroizing memory and a private runtime-identity-sealed registry.
//! Retired values are scrub-only for the Room lifetime; last-owner deletion wipes them.
//! Vault values never inserted into the Room are scrub-only and never fence streams.
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use serde::{de::DeserializeOwned, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

pub mod browser_state;
pub mod lifecycle;
pub mod revocation;
pub mod snapshot;
pub mod spelling;
mod storage;

#[cfg(test)]
use self::spelling::redact_split_values;
use self::spelling::{secret_spellings, Redactor};
use super::KernelRuntimeState;
use crate::error::DaemonError;
use crate::transport::room_browser_controller::{
    RoomBrowserControllerCommand as Command, RoomBrowserControllerResult as Response,
    SecretObservationDisposition as Disposition,
};

#[derive(Clone)]
pub struct RoomSecretObservations {
    root: PathBuf,
    public_history: Option<crate::history::OperationalHistoryStore>,
    identity: Option<Arc<Zeroizing<String>>>,
    worker_room: Option<String>,
    migration_failed: bool,
    rooms: Arc<Mutex<BTreeMap<String, Protection>>>,
    barriers: Arc<Mutex<BTreeMap<String, Arc<tokio::sync::RwLock<()>>>>>,
    vault_lifecycle: Arc<tokio::sync::RwLock<()>>,
    revocation_delivery: Arc<Mutex<BTreeMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>>,
    pub epoch: u64,
    #[cfg(any(test, feature = "test-support"))]
    pub history_retention_checks: Arc<std::sync::atomic::AtomicUsize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreviousValueState {
    Absent,
    Live,
    Retired,
    Stored,
}

/// Exact delta added by one `register_credential_value` call so rollback undoes only
/// what that save itself added without removing pre-existing or concurrent protection.
#[derive(Clone)]
pub struct AddedCredentialObservation {
    key_added: Option<String>,
    key_reg_gen: u64,
    value_hash: String,
    value_added: Option<Zeroizing<String>>,
    value_reg_gen: u64,
    prev_state: PreviousValueState,
}

impl std::fmt::Debug for AddedCredentialObservation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AddedCredentialObservation")
            .field("key_added", &self.key_added)
            .field("key_reg_gen", &self.key_reg_gen)
            .field("value_hash", &self.value_hash)
            .field(
                "value_added",
                &self.value_added.as_ref().map(|_| "[redacted]"),
            )
            .field("value_reg_gen", &self.value_reg_gen)
            .field("prev_state", &self.prev_state)
            .finish()
    }
}

fn secret_value_hash(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}

#[derive(Default)]
struct Protection {
    values: Vec<Zeroizing<String>>,
    retired_values: Vec<Zeroizing<String>>,
    stored_values: Vec<Zeroizing<String>>,
    vault_keys: BTreeSet<String>,
    value_registrations: BTreeMap<String, u64>,
    key_registrations: BTreeMap<String, u64>,
    provenance_known: bool,
    unknown: bool,
    targets: Vec<serde_json::Value>,
    revision: u64,
    recovered_artifacts: bool,
    history_before_ms: u64,
    /// Built on first use after each change of the value lists; a change clears it.
    redactor: Option<Arc<Redactor>>,
}

impl Protection {
    fn value_count(&self) -> usize {
        self.values.len() + self.retired_values.len() + self.stored_values.len()
    }

    fn redactor(&mut self) -> Arc<Redactor> {
        self.redactor
            .get_or_insert_with(|| {
                Arc::new(Redactor::new([
                    &self.values,
                    &self.retired_values,
                    &self.stored_values,
                ]))
            })
            .clone()
    }
}

impl RoomSecretObservations {
    pub fn with_public_history(mut self, store: crate::history::OperationalHistoryStore) -> Self {
        let protection = self.clone();
        store.set_public_history_boundary(Arc::new(move |event| {
            event.session_id.as_deref().map_or(usize::MAX, |room| {
                protection.public_history_boundary_bytes(room)
            })
        }));
        self.public_history = Some(store);
        self
    }

    // Lock order: public projection -> observation registry -> SQLite. Held
    // through mutation, so pending sanitized writes cannot reinsert stale tokens.
    fn invalidate_public_history(
        &self,
        room: &str,
    ) -> Result<Option<std::sync::MutexGuard<'_, ()>>, DaemonError> {
        if let Some(store) = &self.public_history {
            let guard = store.lock_public_history()?;
            store.invalidate_public_history_locked(if self.worker_room.is_some() {
                None
            } else {
                Some(room)
            })?;
            Ok(Some(guard))
        } else {
            Ok(None)
        }
    }

    pub fn new(root: PathBuf, recovered: BTreeSet<String>) -> Self {
        let mut store = Self {
            root,
            public_history: None,
            identity: None,
            worker_room: None,
            migration_failed: false,
            rooms: Default::default(),
            barriers: Default::default(),
            vault_lifecycle: Default::default(),
            revocation_delivery: Default::default(),
            epoch: crate::session::unix_epoch_ms(),
            #[cfg(any(test, feature = "test-support"))]
            history_retention_checks: Default::default(),
        };
        store.migration_failed = store.migrate_legacy_rooms(recovered).is_err()
            || store.migrate_flat_revocations().is_err();
        store
    }

    // A provisioner-bound slice executes only this home Room, even when its
    // provider runs and transcripts carry worker-local session identifiers.
    pub fn with_worker_room(mut self, room: Option<String>) -> Self {
        self.worker_room = room;
        self
    }

    fn room_key<'a>(&'a self, room: &'a str) -> &'a str {
        self.worker_room.as_deref().unwrap_or(room)
    }

    pub fn barrier(&self, room: &str) -> Result<Arc<tokio::sync::RwLock<()>>, DaemonError> {
        let room = self.room_key(room);
        Ok(self
            .barriers
            .lock()
            .map_err(|_| protection_error())?
            .entry(room.into())
            .or_default()
            .clone())
    }

    fn marker(&self, room: &str) -> PathBuf {
        let room = self.room_key(room);
        self.root
            .join(format!("{:x}", Sha256::digest(room.as_bytes())))
    }

    fn initial(&self, room: &str) -> Result<Protection, DaemonError> {
        if self.migration_failed {
            return Err(protection_error());
        }
        // Missing is the only clean disk state. Permission and I/O failures close observations.
        let marked = match std::fs::symlink_metadata(self.marker(room)) {
            Ok(_) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => return Err(protection_error()),
        };
        if marked {
            match self.restore_registry(room) {
                Ok(Some(restored)) => return Ok(restored),
                Ok(None) => {}
                Err(_) => return Ok(self.retire_unreadable_registry(room)),
            }
        } else if let Some(history_before_ms) = self.legacy_history_cutoff(room)? {
            // Migration withholds old artifacts, without blocking fresh observations.
            return Ok(Protection {
                recovered_artifacts: true,
                history_before_ms,
                ..Default::default()
            });
        }
        let unknown = marked;
        Ok(Protection {
            unknown,
            recovered_artifacts: unknown,
            history_before_ms: if unknown { self.epoch } else { 0 },
            ..Default::default()
        })
    }

    // MP-08 / MP-10 / MP-11: cache only a length, never another secret copy.
    // Registration resets it; restored/reset registries start uncached.
    fn public_history_boundary_bytes(&self, room: &str) -> usize {
        let room = self.room_key(room);
        if self.blocked(room, false).is_err() {
            return usize::MAX;
        }
        let Ok(mut rooms) = self.rooms.lock() else {
            return usize::MAX;
        };
        let Some(protection) = rooms.get_mut(room) else {
            return usize::MAX;
        };
        protection.redactor().boundary_bytes()
    }

    pub fn register_credential_source(
        &self,
        room: &str,
        key: Option<&str>,
    ) -> Result<(), DaemonError> {
        let room = self.room_key(room);
        self.blocked(room, false)?;
        let mut rooms = self.rooms.lock().map_err(|_| protection_error())?;
        let protection = rooms.get_mut(room).ok_or_else(protection_error)?;
        if let Some(key) = key.map(str::trim).filter(|key| !key.is_empty()) {
            if protection.vault_keys.len() >= 256 && !protection.vault_keys.contains(key) {
                return Err(protection_error());
            }
            protection.vault_keys.insert(key.to_string());
            let entry = protection
                .key_registrations
                .entry(key.to_string())
                .or_insert(0);
            *entry = entry.saturating_add(1);
        }
        if protection.values.is_empty() && !protection.unknown {
            protection.provenance_known = true;
        }
        self.persist_marker(room, protection)
    }

    pub fn uses_vault_key(&self, room: &str, key: &str) -> Result<bool, DaemonError> {
        let key = key.trim();
        if key.is_empty() {
            return Ok(false);
        }
        let room = self.room_key(room);
        self.blocked(room, false)?;
        let rooms = self.rooms.lock().map_err(|_| protection_error())?;
        let protection = &rooms[room];
        // Registries from the unshipped predecessor lack provenance. Revoke them
        // conservatively rather than leaving an untracked value on disk.
        Ok(!protection.values.is_empty()
            && (!protection.provenance_known || protection.vault_keys.contains(key)))
    }

    pub fn register(&self, room: &str, value: &str) -> Result<(), DaemonError> {
        let room = self.room_key(room);
        let _history_guard = self
            .public_history
            .as_ref()
            .map(|store| store.lock_public_history())
            .transpose()?;
        self.register_with_locked_public_history(room, value, true)
    }

    // MP-08 / MP-10 / MP-11: the Vault mutation caller holds this store's
    // public-history mutex across storage and registration, with no await gap.
    // A stored value has not entered the Room, so it is scrub-only and the
    // session stream stays visible. Retire matching public messages only.
    pub fn register_stored_with_locked_public_history(
        &self,
        room: &str,
        value: &str,
    ) -> Result<(), DaemonError> {
        let room = self.room_key(room);
        self.register_with_locked_public_history(room, value, false)
    }

    fn register_with_locked_public_history(
        &self,
        room: &str,
        value: &str,
        live: bool,
    ) -> Result<(), DaemonError> {
        if let Some(store) = &self.public_history {
            store.flush_public_history_appends_locked()?;
        }
        let registered = self.register_value(room, value, live);
        if let Some(store) = &self.public_history {
            // JSON source uses escaped forms; use the same variants as scrub_value.
            let candidates: Vec<_> = secret_spellings(value)
                .iter()
                .map(|variant| {
                    let encoded =
                        serde_json::to_string(variant.as_str()).expect("encode secret variant");
                    Zeroizing::new(encoded[1..encoded.len() - 1].to_owned())
                })
                .collect();
            store.retain_public_history_locked(
                if self.worker_room.is_some() {
                    None
                } else {
                    Some(room)
                },
                registered.as_ref().ok().map(|_| &candidates[..]),
                &|document| {
                    #[cfg(any(test, feature = "test-support"))]
                    self.history_retention_checks
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    self.scrub(room, document.clone())
                        .is_ok_and(|clean| clean == *document)
                },
            )?;
        }
        registered
    }

    fn register_value(&self, room: &str, value: &str, live: bool) -> Result<(), DaemonError> {
        let mut rooms = self.rooms.lock().map_err(|_| protection_error())?;
        if !rooms.contains_key(room) {
            rooms.insert(room.into(), self.initial(room)?);
        }
        let protection = rooms.get_mut(room).ok_or_else(protection_error)?;
        let has = |values: &[Zeroizing<String>]| values.iter().any(|v| v.as_str() == value);
        let live_known = has(&protection.values);
        let known = live_known || has(&protection.retired_values) || has(&protection.stored_values);
        let invalid = value.is_empty() || (!known && protection.value_count() >= 256);
        if invalid || (live && !live_known) || (!live && !known) {
            protection.redactor = None;
            // Fence actual changes before persistence; a repeated value keeps prepared handoffs valid.
            protection.revision = protection.revision.saturating_add(1);
        }
        if invalid {
            protection.unknown = true;
            return Err(protection_error());
        }
        let hash = secret_value_hash(value);
        let reg = protection.value_registrations.entry(hash).or_insert(0);
        *reg = reg.saturating_add(1);
        if live && !live_known {
            protection.retired_values.retain(|v| v.as_str() != value);
            protection.stored_values.retain(|v| v.as_str() != value);
            protection.values.push(Zeroizing::new(value.to_string()));
        } else if !live && !known {
            protection
                .stored_values
                .push(Zeroizing::new(value.to_string()));
        }
        self.persist_marker(room, protection)?;
        Ok(())
    }

    fn persist_marker(&self, room: &str, protection: &Protection) -> Result<(), DaemonError> {
        use std::io::Write;
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.root)
            .map_err(|_| protection_error())?;
        let marker = self.marker(room);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&marker)
        {
            Ok(mut file) => {
                file.write_all(b"protected observations\n")
                    .map_err(|_| protection_error())?;
                file.sync_all().map_err(|_| protection_error())?;
                std::fs::File::open(&self.root)
                    .and_then(|dir| dir.sync_all())
                    .map_err(|_| protection_error())?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                let file = std::fs::OpenOptions::new()
                    .write(true)
                    .custom_flags(libc::O_NOFOLLOW)
                    .open(&marker)
                    .map_err(|_| protection_error())?;
                if !file.metadata().map_err(|_| protection_error())?.is_file() {
                    return Err(protection_error());
                }
                file.sync_all().map_err(|_| protection_error())?;
                std::fs::File::open(&self.root)
                    .and_then(|dir| dir.sync_all())
                    .map_err(|_| protection_error())?;
            }
            Err(_) => return Err(protection_error()),
        }
        self.persist_registry(room, protection)
    }

    pub fn blocked(&self, room: &str, _pixels: bool) -> Result<bool, DaemonError> {
        let room = self.room_key(room);
        let mut rooms = self.rooms.lock().map_err(|_| protection_error())?;
        if !rooms.contains_key(room) {
            rooms.insert(room.into(), self.initial(room)?);
        }
        let protection = &rooms[room];
        Ok(protection.unknown)
    }

    pub fn require(&self, room: &str, pixels: bool) -> Result<(), DaemonError> {
        if self.blocked(room, pixels)? {
            return Err(fenced_observation_error());
        }
        Ok(())
    }

    pub fn with_identity(mut self, key: &str) -> Self {
        self.identity = Some(Arc::new(Zeroizing::new(key.to_string())));
        self
    }

    // Called under the exclusive input barrier, before any physical insertion.
    pub fn register_command(&self, room: &str, command: &Command) -> Result<(), DaemonError> {
        if let Some(secret) = command_secret(command) {
            let target = match command {
                Command::Action {
                    target_id,
                    document_id,
                    node_ref,
                    ..
                }
                | Command::RecoverAction {
                    target_id,
                    document_id,
                    node_ref,
                    ..
                } => {
                    serde_json::json!({"kind":"browser", "target_id":target_id, "document_id":document_id, "node_ref":node_ref})
                }
                Command::ComputerInput {
                    action:
                        crate::transport::room_browser_controller::RoomComputerInputAction::SecretText {
                            expected_target,
                            ..
                        },
                    ..
                } => serde_json::json!({"kind":"native", "target":expected_target}),
                _ => return Err(protection_error()),
            };
            self.register_target(room, secret, target)?;
        }
        Ok(())
    }

    /// Atomically register a Vault credential key and its live protected value.
    /// If validation or persistence fails, restores only what this call itself added
    /// so pre-existing protection (including single-field masks whose Vault value differs)
    /// and any concurrent fill remain intact.
    pub fn register_credential_value(
        &self,
        room: &str,
        key: &str,
        value: &str,
    ) -> Result<AddedCredentialObservation, DaemonError> {
        let room = self.room_key(room);
        let _history_guard = self
            .public_history
            .as_ref()
            .map(|store| store.lock_public_history())
            .transpose()?;
        if let Some(store) = &self.public_history {
            store.flush_public_history_appends_locked()?;
        }
        let added = {
            let mut rooms = self.rooms.lock().map_err(|_| protection_error())?;
            if !rooms.contains_key(room) {
                rooms.insert(room.into(), self.initial(room)?);
            }
            let protection = rooms.get_mut(room).ok_or_else(protection_error)?;
            let trimmed_key = key.trim();
            let key_was_present =
                !trimmed_key.is_empty() && protection.vault_keys.contains(trimmed_key);
            if !trimmed_key.is_empty() && !key_was_present && protection.vault_keys.len() >= 256 {
                return Err(protection_error());
            }
            let has = |values: &[Zeroizing<String>]| values.iter().any(|v| v.as_str() == value);
            let prev_state = if has(&protection.values) {
                PreviousValueState::Live
            } else if has(&protection.retired_values) {
                PreviousValueState::Retired
            } else if has(&protection.stored_values) {
                PreviousValueState::Stored
            } else {
                PreviousValueState::Absent
            };
            let invalid = value.is_empty()
                || (prev_state == PreviousValueState::Absent && protection.value_count() >= 256);
            if invalid {
                protection.unknown = true;
                protection.redactor = None;
                protection.revision = protection.revision.saturating_add(1);
                return Err(protection_error());
            }

            let prev_provenance_known = protection.provenance_known;
            let mut key_added = None;
            let mut key_reg_gen = 0;
            if !trimmed_key.is_empty() {
                if !key_was_present {
                    protection.vault_keys.insert(trimmed_key.to_string());
                    key_added = Some(trimmed_key.to_string());
                }
                let entry = protection
                    .key_registrations
                    .entry(trimmed_key.to_string())
                    .or_insert(0);
                *entry = entry.saturating_add(1);
                key_reg_gen = *entry;
            }
            if protection.values.is_empty() && !protection.unknown {
                protection.provenance_known = true;
            }
            let hash = secret_value_hash(value);
            let reg = protection
                .value_registrations
                .entry(hash.clone())
                .or_insert(0);
            *reg = reg.saturating_add(1);
            let value_reg_gen = *reg;
            let mut value_added = None;
            if prev_state != PreviousValueState::Live {
                protection.retired_values.retain(|v| v.as_str() != value);
                protection.stored_values.retain(|v| v.as_str() != value);
                protection.values.push(Zeroizing::new(value.to_string()));
                value_added = Some(Zeroizing::new(value.to_string()));
                protection.redactor = None;
                protection.revision = protection.revision.saturating_add(1);
            }
            if let Err(error) = self.persist_marker(room, protection) {
                if let Some(ref added_key) = key_added {
                    protection.vault_keys.remove(added_key);
                }
                protection.provenance_known = prev_provenance_known;
                if let Some(ref added_val) = value_added {
                    protection
                        .values
                        .retain(|known| known.as_str() != added_val.as_str());
                    match prev_state {
                        PreviousValueState::Retired => {
                            protection.retired_values.push(added_val.clone())
                        }
                        PreviousValueState::Stored => {
                            protection.stored_values.push(added_val.clone())
                        }
                        PreviousValueState::Absent | PreviousValueState::Live => {}
                    }
                    protection.redactor = None;
                }
                return Err(error);
            }
            AddedCredentialObservation {
                key_added,
                key_reg_gen,
                value_hash: hash,
                value_added,
                value_reg_gen,
                prev_state,
            }
        };

        if let Some(store) = &self.public_history {
            let candidates: Vec<_> = secret_spellings(value)
                .iter()
                .map(|variant| {
                    let encoded =
                        serde_json::to_string(variant.as_str()).expect("encode secret variant");
                    Zeroizing::new(encoded[1..encoded.len() - 1].to_owned())
                })
                .collect();
            if let Err(error) = store.retain_public_history_locked(
                if self.worker_room.is_some() {
                    None
                } else {
                    Some(room)
                },
                Some(&candidates[..]),
                &|document| {
                    #[cfg(any(test, feature = "test-support"))]
                    self.history_retention_checks
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    self.scrub(room, document.clone())
                        .is_ok_and(|clean| clean == *document)
                },
            ) {
                let _ = self.undo_credential_value_locked_history(room, &added);
                return Err(error);
            }
        }
        Ok(added)
    }

    /// Undo only what `added` itself inserted, preserving any pre-existing protection
    /// and anything added by another fill or target registration in between.
    pub fn undo_credential_value(
        &self,
        room: &str,
        added: &AddedCredentialObservation,
    ) -> Result<bool, DaemonError> {
        let room = self.room_key(room);
        let _history_guard = self
            .public_history
            .as_ref()
            .map(|store| store.lock_public_history())
            .transpose()?;
        self.undo_credential_value_locked_history(room, added)
    }

    fn undo_credential_value_locked_history(
        &self,
        room: &str,
        added: &AddedCredentialObservation,
    ) -> Result<bool, DaemonError> {
        let mut rooms = self.rooms.lock().map_err(|_| protection_error())?;
        if !rooms.contains_key(room) {
            if std::fs::symlink_metadata(self.marker(room)).is_err() {
                return Ok(false);
            }
            rooms.insert(room.into(), self.initial(room)?);
        }
        let protection = rooms.get_mut(room).ok_or_else(protection_error)?;
        let mut changed = false;
        if let Some(ref added_key) = added.key_added {
            if protection.key_registrations.get(added_key) == Some(&added.key_reg_gen)
                && protection.vault_keys.remove(added_key)
            {
                changed = true;
            }
        }
        if let Some(ref added_val) = added.value_added {
            let untouched_since_save = protection.value_registrations.get(&added.value_hash)
                == Some(&added.value_reg_gen)
                && !protection
                    .targets
                    .iter()
                    .any(|target| target["value_hash"] == added.value_hash);
            if untouched_since_save {
                let before = protection.values.len();
                protection
                    .values
                    .retain(|known| known.as_str() != added_val.as_str());
                if protection.values.len() != before {
                    match added.prev_state {
                        PreviousValueState::Retired => {
                            protection.retired_values.push(added_val.clone())
                        }
                        PreviousValueState::Stored => {
                            protection.stored_values.push(added_val.clone())
                        }
                        PreviousValueState::Absent | PreviousValueState::Live => {}
                    }
                    changed = true;
                }
            }
        }
        if !changed {
            return Ok(false);
        }
        protection.redactor = None;
        protection.revision = protection.revision.saturating_add(1);
        self.persist_marker(room, protection)?;
        Ok(true)
    }

    /// Remove this key's provenance. Another key owning the same bytes keeps
    /// the value and target protection; the last removal undoes the capture.
    pub fn drop_value(
        &self,
        room: &str,
        key: &str,
        value: &str,
        retained: bool,
    ) -> Result<bool, DaemonError> {
        let room = self.room_key(room);
        let _history_guard = self
            .public_history
            .as_ref()
            .map(|store| store.lock_public_history())
            .transpose()?;
        let mut rooms = self.rooms.lock().map_err(|_| protection_error())?;
        // A Room not loaded since the restart still has its sealed registry on disk.
        if !rooms.contains_key(room) {
            if std::fs::symlink_metadata(self.marker(room)).is_err() {
                return Ok(false);
            }
            rooms.insert(room.into(), self.initial(room)?);
        }
        let protection = rooms.get_mut(room).ok_or_else(protection_error)?;
        let hash = format!("{:x}", Sha256::digest(value.as_bytes()));
        let known = protection.value_count();
        let (targets, keys) = (protection.targets.len(), protection.vault_keys.len());
        if !retained {
            for values in [
                &mut protection.values,
                &mut protection.retired_values,
                &mut protection.stored_values,
            ] {
                values.retain(|known| known.as_str() != value);
            }
            protection
                .targets
                .retain(|target| target["value_hash"] != hash);
        }
        protection.vault_keys.remove(key.trim());
        if (known, targets, keys)
            == (
                protection.value_count(),
                protection.targets.len(),
                protection.vault_keys.len(),
            )
        {
            return Ok(false);
        }
        protection.redactor = None;
        protection.revision = protection.revision.saturating_add(1);
        self.persist_marker(room, protection)?;
        Ok(true)
    }

    // VAUDIT S3: a value the kernel read from a page node (a revealed key) is
    // protected like a fill of that node, under the same exclusive barrier.
    pub fn register_capture(
        &self,
        room: &str,
        target_id: &str,
        document_id: &str,
        node_ref: &str,
        value: &str,
    ) -> Result<(), DaemonError> {
        self.register_target(
            room,
            value,
            serde_json::json!({"kind":"browser", "target_id":target_id, "document_id":document_id, "node_ref":node_ref}),
        )
    }

    fn register_target(
        &self,
        room: &str,
        secret: &str,
        mut target: serde_json::Value,
    ) -> Result<(), DaemonError> {
        self.register(room, secret)?;
        let room = self.room_key(room);
        let mut rooms = self.rooms.lock().map_err(|_| protection_error())?;
        let protection = rooms.get_mut(room).ok_or_else(protection_error)?;
        target["value_hash"] =
            serde_json::json!(format!("{:x}", Sha256::digest(secret.as_bytes())));
        target["fill_revision"] = serde_json::json!(protection.revision);
        protection.targets.retain(|previous| {
            if previous["kind"] != target["kind"] {
                return true;
            }
            if target["kind"] == "browser" {
                previous["target_id"] != target["target_id"]
                    || (previous["document_id"] == target["document_id"]
                        && previous["node_ref"] != target["node_ref"])
            } else {
                previous["target"] != target["target"]
            }
        });
        if !protection.targets.contains(&target) {
            if protection.targets.len() >= 256 {
                return Err(protection_error());
            }
            protection.targets.push(target);
        }
        self.persist_registry(room, protection)
    }

    pub fn capture_policy(&self, room: &str) -> Result<Zeroizing<String>, DaemonError> {
        let room = self.room_key(room);
        self.blocked(room, false)?;
        let rooms = self.rooms.lock().map_err(|_| protection_error())?;
        let protection = &rooms[room];
        serde_json::to_string(&serde_json::json!({
            "unknown": protection.unknown,
            "targets": protection.targets,
            "values": protection.values.iter().chain(&protection.retired_values).chain(&protection.stored_values).map(|value| value.as_str()).collect::<Vec<_>>(),
        })).map(Zeroizing::new).map_err(|_| protection_error())
    }

    // Called with the capture/input barrier held; the private helper reports
    // only confirmed dead native XIDs, never page text or secret values.
    pub fn prune_native_targets(&self, room: &str, ids: &[u64]) -> Result<(), DaemonError> {
        let room = self.room_key(room);
        let mut rooms = self.rooms.lock().map_err(|_| protection_error())?;
        let protection = rooms.get_mut(room).ok_or_else(protection_error)?;
        let before = protection.targets.len();
        protection.targets.retain(|target| {
            target["kind"] != "native"
                || target["target"]["focus_window"]
                    .as_u64()
                    .is_none_or(|id| !ids.contains(&id))
        });
        if protection.targets.len() != before {
            self.persist_registry(room, protection)?;
        }
        Ok(())
    }

    pub fn controller_values(&self, room: &str) -> Result<Vec<Zeroizing<String>>, DaemonError> {
        let room = self.room_key(room);
        self.require(room, false)?;
        let rooms = self.rooms.lock().map_err(|_| protection_error())?;
        let protection = &rooms[room];
        Ok(protection
            .values
            .iter()
            .chain(&protection.retired_values)
            .chain(&protection.stored_values)
            .cloned()
            .collect())
    }

    pub fn revision(&self, room: &str) -> Result<u64, DaemonError> {
        let room = self.room_key(room);
        self.blocked(room, false)?;
        Ok(self.rooms.lock().map_err(|_| protection_error())?[room].revision)
    }

    pub fn scrub_error(&self, room: &str, error: DaemonError) -> DaemonError {
        self.scrub_error_inner(room, error, true)
    }

    pub fn scrub_runtime_error(&self, room: &str, error: DaemonError) -> DaemonError {
        self.scrub_error_inner(room, error, false)
    }

    fn scrub_error_inner(&self, room: &str, error: DaemonError, observation: bool) -> DaemonError {
        if matches!(error, DaemonError::UserDomainRefused { .. }) {
            return error;
        }
        let original = error.to_string();
        match if observation {
            self.scrub(room, original.clone())
        } else {
            self.scrub_runtime_result(room, original.clone())
        } {
            Ok(message) if message == original => error,
            Ok(message) => DaemonError::LocalTransport {
                operation: "room.observation",
                message,
            },
            Err(error) => error,
        }
    }

    pub fn scrub_text_or_withhold(&self, room: &str, text: &str) -> String {
        self.scrub(room, text.to_string())
            .unwrap_or_else(|_| "[sensitive Room observation withheld]".into())
    }

    pub fn protects_bytes(&self, room: &str) -> bool {
        let room = self.room_key(room);
        if self.blocked(room, false).is_err() {
            return true;
        }
        self.rooms
            .lock()
            .map(|rooms| {
                let protection = &rooms[room];
                protection.unknown
                    || !protection.values.is_empty()
                    || !protection.retired_values.is_empty()
            })
            .unwrap_or(true)
    }

    pub fn scrub<T: Serialize + DeserializeOwned>(
        &self,
        room: &str,
        input: T,
    ) -> Result<T, DaemonError> {
        let room = self.room_key(room);
        self.require(room, false)?;
        self.scrub_values(room, input, true)
    }

    /// MP-08 / MP-10 / MP-11: callers hold the Room barrier through handoff.
    /// The prompt is the user's own text and passes as typed; hidden context
    /// and attachments are scrubbed. Base64 substrings depend on their byte
    /// offset; scrub decoded attachment text with the other inputs, then
    /// restore the provider's wire encoding.
    pub fn scrub_prompt_inputs(
        &self,
        room: &str,
        (hidden, attachments): (String, Vec<crate::session::PromptAttachment>),
    ) -> Result<(String, Vec<crate::session::PromptAttachment>), DaemonError> {
        let texts: Vec<_> = attachments
            .iter()
            .map(crate::session::PromptAttachment::text_contents)
            .collect();
        let (hidden, mut attachments, texts) = self.scrub(room, (hidden, attachments, texts))?;
        for (attachment, text) in attachments.iter_mut().zip(texts) {
            if let Some(text) = text {
                *attachment = attachment
                    .clone()
                    .with_contents_base64(base64::engine::general_purpose::STANDARD.encode(text));
            }
        }
        Ok((hidden, attachments))
    }

    // A missing-value fence restricts observations, not workflow, messaging or
    // credential mutations. Their results still scrub every available known value.
    pub fn scrub_runtime_result<T: Serialize + DeserializeOwned>(
        &self,
        room: &str,
        input: T,
    ) -> Result<T, DaemonError> {
        self.scrub_values(room, input, false)
    }

    fn scrub_values<T: Serialize + DeserializeOwned>(
        &self,
        room: &str,
        input: T,
        observation: bool,
    ) -> Result<T, DaemonError> {
        let room = self.room_key(room);
        self.blocked(room, false)?;
        // Snapshot the values under the lock and redact outside it: one Room's
        // long history must not hold every other Room's scrubs and registrations.
        let redactor = {
            let mut rooms = self.rooms.lock().map_err(|_| protection_error())?;
            let protection = rooms.get_mut(room).ok_or_else(protection_error)?;
            // Recheck under the value lock: another mutation can follow admission.
            if observation && protection.unknown {
                return Err(fenced_observation_error());
            }
            if protection.value_count() == 0 {
                return Ok(input);
            }
            protection.redactor()
        };
        let mut value = serde_json::to_value(input).map_err(|_| protection_error())?;
        redactor.scrub_value(&mut value);
        serde_json::from_value(value).map_err(|_| protection_error())
    }

    pub fn protect_transcript_entry(
        &self,
        mut entry: crate::history::SessionHistoryEntry,
    ) -> crate::history::SessionHistoryEntry {
        if self.withholds_history(&entry.session_id, entry.timestamp_ms) {
            entry.text = "[recovered sensitive Room history withheld]".into();
            entry.attachments.clear();
            return entry;
        }
        match self.scrub(&entry.session_id, entry.clone()) {
            Ok(entry) => entry,
            Err(_) => {
                entry.text = "[sensitive Room observation withheld]".into();
                entry.attachments.clear();
                entry
            }
        }
    }

    pub fn scrub_cached_result<T: Serialize + DeserializeOwned>(
        &self,
        room: &str,
        value: T,
    ) -> Result<T, DaemonError> {
        let room = self.room_key(room);
        self.require(room, false)?;
        if self.rooms.lock().map_err(|_| protection_error())?[room].recovered_artifacts {
            return Err(DaemonError::LocalTransport {
                operation: "room.observation.replay",
                message:
                    "Recovered observation caches cannot be replayed. Request a fresh invocation."
                        .into(),
            });
        }
        self.scrub(room, value)
    }

    pub fn scrub_response(
        &self,
        room: &str,
        mut response: Response,
    ) -> Result<Response, DaemonError> {
        let room = self.room_key(room);
        match &mut response {
            Response::Snapshot { snapshot } => {
                if let Some(value) = snapshot.take() {
                    *snapshot = Some(self.scrub_snapshot(room, value)?);
                } else {
                    self.require(room, false)?;
                }
                Ok(response)
            }
            Response::ComputerInputApplied { .. }
            | Response::ComputerSecretTarget { .. }
            | Response::SecretObservationCleared
            | Response::Process { .. }
            | Response::RecoveryRequired { .. }
            | Response::ActionCancelled { .. }
            | Response::CancellationRequested { .. }
            | Response::CookieImportRecovered
            | Response::CookieImportRolledBack => Ok(response),
            Response::Reconciled { reconciliation } if self.blocked(room, false)? => {
                // Recovery still needs physical identities; page-controlled metadata
                // must not enter the durable Room registry without a known registry.
                if let Some(reconciliation) = reconciliation {
                    for tab in &mut reconciliation.browser.tabs {
                        tab.url.clear();
                        tab.title = "[withheld]".into();
                    }
                }
                Ok(response)
            }
            _ => self.scrub(room, response),
        }
    }

    pub fn protect_history_events(
        &self,
        mut events: Vec<crate::history::HistoryEvent>,
    ) -> Vec<crate::history::HistoryEvent> {
        for event in &mut events {
            let Some(room) = event.session_id.clone() else {
                continue;
            };
            let room = self.room_key(&room);
            if self.withholds_history(room, event.timestamp_ms) {
                event.content = Some("[recovered sensitive Room history withheld]".into());
                event.content_ref = None;
                event.metadata.clear();
            } else if let Ok(scrubbed) = self.scrub(room, event.clone()) {
                *event = scrubbed;
            } else {
                event.content = Some("[sensitive Room history withheld]".into());
                event.content_ref = None;
                event.metadata.clear();
            }
        }
        self.scrub_split_values(&mut events);
        events
    }

    /// A value streamed in several chunks is stored as several consecutive events
    /// of one run; scrubbing each alone would miss it. Scan each run's joined text.
    fn scrub_split_values(&self, events: &mut [crate::history::HistoryEvent]) {
        let mut start = 0;
        while start < events.len() {
            let head = &events[start];
            let end = start
                + events[start..]
                    .iter()
                    .take_while(|event| {
                        event.kind == head.kind
                            && event.session_id == head.session_id
                            && event.agent_id == head.agent_id
                            && event.provider_run_id == head.provider_run_id
                    })
                    .count();
            let streamed = matches!(
                head.kind,
                crate::history::HistoryEventKind::ProviderOutput
                    | crate::history::HistoryEventKind::ProviderReasoning
            );
            if let (true, true, Some(redactor)) = (
                streamed,
                end - start > 1,
                head.session_id
                    .as_deref()
                    .and_then(|room| self.redactor_of(room)),
            ) {
                let mut parts: Vec<String> = events[start..end]
                    .iter()
                    .map(|event| event.content.clone().unwrap_or_default())
                    .collect();
                if redactor.redact_split(&mut parts) {
                    for (event, part) in events[start..end].iter_mut().zip(parts) {
                        event.content = Some(part);
                    }
                }
            }
            start = end;
        }
    }

    fn redactor_of(&self, room: &str) -> Option<Arc<Redactor>> {
        let room = self.room_key(room);
        // A Room whose registry failed to initialize has no entry; its events are already withheld.
        let mut rooms = self.rooms.lock().ok()?;
        let protection = rooms.get_mut(room)?;
        (protection.value_count() > 0).then(|| protection.redactor())
    }

    pub fn withholds_history(&self, room: &str, timestamp_ms: u64) -> bool {
        let room = self.room_key(room);
        if self.blocked(room, false).is_err() {
            return true;
        }
        self.rooms
            .lock()
            .map(|rooms| {
                let protection = &rooms[room];
                protection.recovered_artifacts && timestamp_ms <= protection.history_before_ms
            })
            .unwrap_or(true)
    }
}

fn fenced_observation_error() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "room.secret_observation.fenced",
        message: "Room observation state is fenced: the secret registry is unavailable. Prior echoes remain withheld until a clean environment is reprovisioned; capture retries cannot clear this state.".into(),
    }
}

pub fn protection_error() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "room.secret_observation",
        message: "Room observation protection state is unavailable; observations remain withheld."
            .into(),
    }
}

pub fn command_secret(command: &Command) -> Option<&str> {
    match command {
        Command::Action {
            action:
                crate::runtime::browser_controller_action::BrowserLocatorAction::Fill {
                    text,
                    expected_document_url: Some(_),
                    ..
                },
            ..
        }
        | Command::RecoverAction {
            action:
                crate::runtime::browser_controller_action::BrowserLocatorAction::Fill {
                    text,
                    expected_document_url: Some(_),
                    ..
                },
            ..
        } => Some(text),
        Command::ComputerInput {
            action:
                crate::transport::room_browser_controller::RoomComputerInputAction::SecretText {
                    input,
                    ..
                },
            ..
        } => Some(input.as_str()),
        _ => None,
    }
}

impl KernelRuntimeState {
    pub fn protect_semantic_recall_candidates(
        &self,
        mut candidates: Vec<crate::local::SemanticRecallMatch>,
    ) -> Vec<crate::local::SemanticRecallMatch> {
        for candidate in &mut candidates {
            let protected = self
                .owned
                .room_secret_observations
                .protect_history_events(vec![candidate.event.clone()]);
            if protected[0] != candidate.event {
                candidate.chunk_text = None;
                candidate.reason = None;
            }
            candidate.event = protected[0].clone();
            if let Some(room) = candidate.event.session_id.as_deref() {
                candidate.chunk_text = candidate.chunk_text.as_deref().map(|text| {
                    self.owned
                        .room_secret_observations
                        .scrub_text_or_withhold(room, text)
                });
                candidate.reason = candidate.reason.as_deref().map(|text| {
                    self.owned
                        .room_secret_observations
                        .scrub_text_or_withhold(room, text)
                });
            }
        }
        candidates
    }

    // MP-08/MP-10/MP-11: compatibility preflight has no interaction or wait.
    pub async fn ensure_room_observation_ready(
        &self,
        room: &str,
        _agent: &str,
        pixels: bool,
    ) -> Result<(), DaemonError> {
        self.owned.room_secret_observations.require(room, pixels)
    }
}

#[cfg(test)]
mod tests;
