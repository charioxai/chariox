use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use crate::error::DaemonError;

mod cleanup;
mod model;
mod owner_history;
pub mod policy;
mod rollback_storage;
pub mod storage;

pub use model::{
    ArmManagedContextTransfer, ArmedManagedContextTransfer, ManagedContextImportClaim,
    ManagedContextTransferCaller, ManagedContextTransferPhase, ManagedContextTransferStatus,
    ReadyManagedContextImport,
};
use policy::{
    admit_archive, authorization_error, authorize_entry, current_time_ms,
    disposable_consumed_contexts, random_identifier, reserved_disposable_contexts, sha256_bytes,
    status, transfer_error, validate_arm_request, validate_persisted_state, validate_sha256,
};
use storage::{
    create_or_validate_empty_archive, ensure_private_directory, open_private_archive,
    read_private_state_file, remove_archive_if_present, sha256_file, transfer_io_error,
    write_private_state_file, MAX_STATE_FILE_BYTES,
};

// MP-07: the admitted protocol-491 rollback must still read the main index.
pub const TRANSFER_STATE_SCHEMA_VERSION: u32 = 5;
pub const MAX_ACTIVE_TRANSFERS: usize = 64;
pub const MAX_TRANSFER_RECORDS: usize = 256;
pub const MAX_TRANSFER_CHUNK_BYTES: usize = 512 * 1024;
const MAX_IDENTIFIER_BYTES: usize = 4096;
const MAX_DESTINATION_BYTES: usize = 16 * 1024;
const MAX_TRANSFER_TTL_MS: u64 = 30 * 60 * 1_000;
const REPAIR_REQUIRED_MARKER: &str = "repair-required.json";
pub const COMPLETED_TRANSFER_RETENTION_MS: u64 = 24 * 60 * 60 * 1_000;
/// One import receipt holds a publication receipt per Project and 64 KiB for everything else.
pub const fn max_import_receipt_bytes(projects: usize) -> usize {
    let projects = if projects == 0 { 1 } else { projects };
    64 * 1024 + projects * crate::managed_context::development::MAX_PUBLICATION_RECEIPT_BYTES
}
const fn max_persisted_import_bytes(projects: usize) -> usize {
    max_import_receipt_bytes(projects) * 3 + 16 * 1024
}
/// Size guards for a receipt of any admissible plan; capacity reservations use the plan's own Project count.
pub const MAX_IMPORT_RECEIPT_BYTES: usize =
    max_import_receipt_bytes(crate::managed_context::package::MAX_MANAGED_CONTEXT_PROJECTS);
pub const MAX_PERSISTED_IMPORT_BYTES: usize =
    max_persisted_import_bytes(crate::managed_context::package::MAX_MANAGED_CONTEXT_PROJECTS);
pub const STATE_CAPACITY_MARGIN_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedTransferState {
    pub schema_version: u32,
    pub entries: BTreeMap<String, PersistedTransfer>,
    #[serde(default)]
    pub consumed_context_ids: BTreeSet<String>,
    #[serde(default)]
    pub applied_contexts: BTreeMap<String, crate::local::ManagedContextLaunchTarget>,
    #[serde(default)]
    pub owner_context_authorities: BTreeMap<String, OwnerContextAuthority>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerContextAuthority {
    pub owner_user_id: String,
    pub realm_id: String,
    pub target_key_thumbprint: String,
}

impl Default for PersistedTransferState {
    fn default() -> Self {
        Self {
            schema_version: TRANSFER_STATE_SCHEMA_VERSION,
            entries: BTreeMap::new(),
            consumed_context_ids: BTreeSet::new(),
            applied_contexts: BTreeMap::new(),
            owner_context_authorities: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedTransfer {
    capability_sha256: String,
    pub plan: crate::managed_context::package::ManagedContextPlanBinding,
    target_environment_id: String,
    target_kernel_id: String,
    target_key_thumbprint: String,
    source_kernel_id: String,
    source_key_thumbprint: String,
    pub owner_user_id: String,
    realm_id: String,
    archive_sha256: String,
    pub archive_size_bytes: u64,
    pub destination_root: PathBuf,
    expires_at_ms: u64,
    pub phase: ManagedContextTransferPhase,
    pub accepted_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub import_receipt_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub import_receipt_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub import_started_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_code: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ManagedContextLaunchRecoveryBinding {
    pub environment_id: String,
    pub kernel_id: String,
    pub plan: crate::managed_context::package::ManagedContextPlanBinding,
}

pub struct ManagedContextTransferChunk<'a> {
    pub offset: u64,
    pub bytes: &'a [u8],
    pub sha256: &'a str,
}

#[derive(Clone)]
pub struct ManagedContextTransferStore {
    root: PathBuf,
    state: Arc<Mutex<PersistedTransferState>>,
    active_imports: Arc<Mutex<HashSet<String>>>,
    disabled_reason: Option<Arc<String>>,
}

impl ManagedContextTransferStore {
    /// An interrupted upload remains work until its existing capability expires.
    /// Do not wait on a file operation's registry lock while sampling activity.
    pub fn has_pending_transfer(&self, now_ms: u64) -> bool {
        let Ok(state) = self.state.try_lock() else {
            return true;
        };
        state.entries.values().any(|entry| {
            entry.expires_at_ms > now_ms
                && matches!(
                    entry.phase,
                    ManagedContextTransferPhase::Armed
                        | ManagedContextTransferPhase::Receiving
                        | ManagedContextTransferPhase::ReadyToImport
                        | ManagedContextTransferPhase::Importing
                )
        })
    }

    pub fn has_incomplete_import(&self) -> bool {
        if self.disabled_reason.is_some() {
            return true;
        }
        self.lock_state().entries.values().any(|entry| {
            matches!(
                entry.phase,
                ManagedContextTransferPhase::Armed
                    | ManagedContextTransferPhase::Receiving
                    | ManagedContextTransferPhase::ReadyToImport
                    | ManagedContextTransferPhase::Importing
            )
        })
    }

    pub fn disabled_reason(&self) -> Option<&str> {
        self.disabled_reason.as_deref().map(String::as_str)
    }

    fn ensure_enabled(&self) -> Result<(), DaemonError> {
        if let Some(reason) = &self.disabled_reason {
            return Err(transfer_error(format!(
                "incoming managed context transfers are disabled until the damaged transfer list is repaired: {reason}"
            )));
        }
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn open(root: PathBuf) -> Result<Self, DaemonError> {
        Self::open_with_launch_recovery(root, None)
    }

    pub fn open_with_launch_recovery(
        root: PathBuf,
        recovery: Option<&ManagedContextLaunchRecoveryBinding>,
    ) -> Result<Self, DaemonError> {
        if let Some(reason) = read_repair_required_marker(&root) {
            return Err(transfer_error(format!(
                "incoming managed context transfers are disabled until the damaged transfer list is repaired: {reason}"
            )));
        }
        ensure_private_directory(&root)?;
        let state = rollback_storage::read_state(&root)?;
        let store = Self {
            root,
            state: Arc::new(Mutex::new(state)),
            active_imports: Arc::new(Mutex::new(HashSet::new())),
            disabled_reason: None,
        };
        if store.lock_state().schema_version != TRANSFER_STATE_SCHEMA_VERSION {
            store.migrate_legacy_state(recovery)?;
        }
        {
            let mut state = store.lock_state();
            validate_persisted_state(&state)?;
            store.externalize_owner_history(&mut state)?;
            // Also split legacy active owner transfers, which have no completed
            // authority to externalize yet, before an admitted rollback can run.
            store.persist_locked(&state)?;
        }
        store.cleanup_failed_transfers();
        store.prune_expired_transfers(current_time_ms())?;
        store.cleanup_interrupted_import_staging()?;
        store.cleanup_consumed_archives()?;
        store.reconcile_archive_lengths()?;
        Ok(store)
    }

    /// Startup variant: when `allow_isolated_recovery` is true (an ordinary kernel with no
    /// managed launch recovery binding), keep only the damaged transfer index file(s) beside,
    /// leave any healthy sibling file and staging/archive files untouched, and disable incoming
    /// transfer operations until isolated local repair runs.
    pub fn open_for_startup(
        root: PathBuf,
        recovery: Option<&ManagedContextLaunchRecoveryBinding>,
        allow_isolated_recovery: bool,
    ) -> Result<Self, DaemonError> {
        Self::open_for_startup_with_marker_writer(
            root,
            recovery,
            allow_isolated_recovery,
            write_repair_required_marker,
        )
    }

    #[cfg(test)]
    pub(crate) fn open_for_startup_with_marker_writer_for_test<F>(
        root: PathBuf,
        recovery: Option<&ManagedContextLaunchRecoveryBinding>,
        allow_isolated_recovery: bool,
        write_marker: F,
    ) -> Result<Self, DaemonError>
    where
        F: Fn(&std::path::Path, &str) -> Result<(), DaemonError>,
    {
        Self::open_for_startup_with_marker_writer(
            root,
            recovery,
            allow_isolated_recovery,
            write_marker,
        )
    }

    fn open_for_startup_with_marker_writer<F>(
        root: PathBuf,
        recovery: Option<&ManagedContextLaunchRecoveryBinding>,
        allow_isolated_recovery: bool,
        write_marker: F,
    ) -> Result<Self, DaemonError>
    where
        F: Fn(&std::path::Path, &str) -> Result<(), DaemonError>,
    {
        if allow_isolated_recovery {
            if let Some(reason) = read_repair_required_marker(&root) {
                crate::logging::warn_with_fields(
                    "daemon.managed_context_transfer",
                    "The saved list of incoming transfers is still marked damaged; keeping incoming transfers disabled until it is repaired.",
                    serde_json::json!({
                        "root": root.display().to_string(),
                        "error": reason,
                    }),
                );
                return Ok(Self {
                    root,
                    state: Arc::new(Mutex::new(PersistedTransferState::default())),
                    active_imports: Arc::new(Mutex::new(HashSet::new())),
                    disabled_reason: Some(Arc::new(reason)),
                });
            }
        }
        match Self::open_with_launch_recovery(root.clone(), recovery) {
            Ok(store) => Ok(store),
            Err(error) if allow_isolated_recovery => {
                let reason = error.to_string();
                let mut kept_beside = Vec::new();
                let mut marker_error: Option<String> = None;
                if fs::symlink_metadata(&root).is_ok_and(|meta| !meta.is_dir()) {
                    if let Some(backup) = keep_damaged_transfer_entry_beside(&root) {
                        match write_marker(&root, &reason) {
                            Ok(()) => kept_beside.push(backup.display().to_string()),
                            Err(err) => {
                                marker_error = Some(err.to_string());
                                // Restore the blocking entry so the next startup cannot mistake
                                // an empty directory for a fresh transfer store.
                                let _ = fs::remove_dir(&root);
                                let _ = fs::rename(&backup, &root);
                            }
                        }
                    } else {
                        marker_error = Some(
                            "could not move blocking incoming transfer entry aside".to_string(),
                        );
                    }
                } else {
                    // Persist the repair marker before quarantining any damaged index so that if
                    // marker persistence fails (e.g. full disk), the damaged index stays in place
                    // and the next startup cannot treat the store as fresh.
                    match write_marker(&root, &reason) {
                        Ok(()) => {
                            if !rollback_storage::state_file_is_readable(&root) {
                                if let Some(backup) =
                                    keep_damaged_transfer_entry_beside(&root.join("state.json"))
                                {
                                    kept_beside.push(backup.display().to_string());
                                }
                            }
                            if !rollback_storage::owner_transfers_file_is_readable(&root) {
                                if let Some(backup) = keep_damaged_transfer_entry_beside(
                                    &root.join("owner-transfers.json"),
                                ) {
                                    kept_beside.push(backup.display().to_string());
                                }
                            }
                        }
                        Err(err) => {
                            marker_error = Some(err.to_string());
                        }
                    }
                }
                crate::logging::warn_with_fields(
                    "daemon.managed_context_transfer",
                    "The saved list of incoming transfers could not be read; disabled incoming transfers until it is repaired.",
                    serde_json::json!({
                        "root": root.display().to_string(),
                        "kept_beside": kept_beside,
                        "marker_error": marker_error,
                        "error": reason,
                    }),
                );
                Ok(Self {
                    root,
                    state: Arc::new(Mutex::new(PersistedTransferState::default())),
                    active_imports: Arc::new(Mutex::new(HashSet::new())),
                    disabled_reason: Some(Arc::new(reason)),
                })
            }
            Err(error) => Err(error),
        }
    }

    pub fn arm(
        &self,
        request: ArmManagedContextTransfer,
        now_ms: u64,
    ) -> Result<ArmedManagedContextTransfer, DaemonError> {
        self.ensure_enabled()?;
        validate_arm_request(&request, now_ms)?;
        ensure_private_directory(&request.destination_parent)?;
        let canonical_destination_parent = fs::canonicalize(&request.destination_parent)
            .map_err(|error| transfer_io_error("resolve managed context destination", error))?;
        self.prune_expired_transfers(now_ms)?;
        let mut state = self.lock_state();
        if state
            .consumed_context_ids
            .contains(&request.plan.context_id)
            || self.owner_history(&request.plan.context_id)?.is_some()
        {
            return Err(transfer_error(
                "managed context launch authorization has already been consumed",
            ));
        }
        let capability_sha256 = sha256_bytes(request.capability.as_bytes());
        if let Some((transfer_id, entry)) = state
            .entries
            .iter()
            .find(|(_, entry)| entry.plan.context_id == request.plan.context_id)
        {
            if entry.phase == ManagedContextTransferPhase::Failed {
                return Err(transfer_error(
                    "failed managed context transfer authorization cannot be reused",
                ));
            }
            if entry.plan == request.plan
                && entry.target_environment_id == request.target_environment_id
                && entry.target_kernel_id == request.target_kernel_id
                && entry.target_key_thumbprint == request.target_key_thumbprint
                && entry.source_kernel_id == request.source_kernel_id
                && entry.source_key_thumbprint == request.source_key_thumbprint
                && entry.owner_user_id == request.owner_user_id
                && entry.realm_id == request.realm_id
                && entry.archive_sha256 == request.archive_sha256.to_ascii_lowercase()
                && entry.archive_size_bytes == request.archive_size_bytes
                && entry.capability_sha256 == capability_sha256
            {
                return Ok(ArmedManagedContextTransfer {
                    transfer_id: transfer_id.clone(),
                    capability: request.capability,
                    expires_at_ms: entry.expires_at_ms,
                });
            }
            return Err(transfer_error(
                "managed context launch authorization conflicts with an existing transfer",
            ));
        }
        // MP-07 / MP-08: owner completion bindings remain authoritative after
        // receipt retention; they do not consume a disposable-target lifetime slot.
        if request.plan.destination.is_none()
            && reserved_disposable_contexts(&state) >= MAX_TRANSFER_RECORDS
        {
            return Err(transfer_error(
                "managed context consumed authorization capacity is full",
            ));
        }
        if state
            .entries
            .values()
            .filter(|entry| {
                !matches!(
                    entry.phase,
                    ManagedContextTransferPhase::Consumed | ManagedContextTransferPhase::Failed
                )
            })
            .count()
            >= MAX_ACTIVE_TRANSFERS
        {
            return Err(transfer_error("managed context transfer capacity is full"));
        }
        if state.entries.len() >= MAX_TRANSFER_RECORDS {
            return Err(transfer_error(
                "managed context transfer record capacity is full",
            ));
        }
        admit_archive(&request, &self.root)?;
        let transfer_id = random_identifier("ctx");
        let capability = request.capability;
        state.entries.insert(
            transfer_id.clone(),
            PersistedTransfer {
                capability_sha256,
                plan: request.plan,
                target_environment_id: request.target_environment_id,
                target_kernel_id: request.target_kernel_id,
                target_key_thumbprint: request.target_key_thumbprint,
                source_kernel_id: request.source_kernel_id,
                source_key_thumbprint: request.source_key_thumbprint,
                owner_user_id: request.owner_user_id,
                realm_id: request.realm_id,
                archive_sha256: request.archive_sha256.to_ascii_lowercase(),
                archive_size_bytes: request.archive_size_bytes,
                destination_root: canonical_destination_parent.join(&transfer_id),
                expires_at_ms: request.expires_at_ms,
                phase: ManagedContextTransferPhase::Armed,
                accepted_bytes: 0,
                import_receipt_sha256: None,
                import_receipt_json: None,
                completed_at_ms: None,
                import_started_at_ms: None,
                failure_code: None,
            },
        );
        if let Err(error) = ensure_state_capacity_with_receipt_reservations(&state) {
            state.entries.remove(&transfer_id);
            return Err(error);
        }
        if let Err(error) = self.persist_locked(&state) {
            state.entries.remove(&transfer_id);
            return Err(error);
        }
        Ok(ArmedManagedContextTransfer {
            transfer_id,
            capability,
            expires_at_ms: request.expires_at_ms,
        })
    }

    pub fn begin(
        &self,
        transfer_id: &str,
        capability: &str,
        caller: &ManagedContextTransferCaller,
        now_ms: u64,
    ) -> Result<ManagedContextTransferStatus, DaemonError> {
        self.ensure_enabled()?;
        let mut state = self.lock_state();
        let (result, changed) = {
            let entry = authorize_entry(&mut state, transfer_id, capability, caller, now_ms)?;
            let mut changed = false;
            if entry.phase == ManagedContextTransferPhase::Armed {
                let archive_path = self.archive_path(transfer_id);
                create_or_validate_empty_archive(&archive_path)?;
                entry.phase = ManagedContextTransferPhase::Receiving;
                changed = true;
            }
            (status(transfer_id, entry), changed)
        };
        if changed {
            if let Err(error) = self.persist_locked(&state) {
                if let Some(entry) = state.entries.get_mut(transfer_id) {
                    entry.phase = ManagedContextTransferPhase::Armed;
                }
                return Err(error);
            }
        }
        Ok(result)
    }

    pub fn upload_chunk(
        &self,
        transfer_id: &str,
        capability: &str,
        caller: &ManagedContextTransferCaller,
        chunk: ManagedContextTransferChunk<'_>,
        now_ms: u64,
    ) -> Result<ManagedContextTransferStatus, DaemonError> {
        self.ensure_enabled()?;
        let ManagedContextTransferChunk {
            offset,
            bytes,
            sha256: chunk_sha256,
        } = chunk;
        if bytes.is_empty() || bytes.len() > MAX_TRANSFER_CHUNK_BYTES {
            return Err(transfer_error(format!(
                "managed context chunk must contain between 1 and {MAX_TRANSFER_CHUNK_BYTES} bytes"
            )));
        }
        validate_sha256(chunk_sha256, "chunk")?;
        if sha256_bytes(bytes) != chunk_sha256.to_ascii_lowercase() {
            return Err(transfer_error(
                "managed context chunk digest does not match",
            ));
        }
        let mut state = self.lock_state();
        let entry = authorize_entry(&mut state, transfer_id, capability, caller, now_ms)?;
        if entry.phase != ManagedContextTransferPhase::Receiving {
            return Err(transfer_error(
                "managed context transfer is not receiving chunks",
            ));
        }
        let end = offset.saturating_add(bytes.len() as u64);
        if end > entry.archive_size_bytes {
            return Err(transfer_error(
                "managed context chunk exceeds the declared archive size",
            ));
        }
        let archive_path = self.archive_path(transfer_id);
        let mut archive = open_private_archive(&archive_path)?;
        let length = archive
            .metadata()
            .map_err(|error| transfer_io_error("inspect managed context archive", error))?
            .len();
        if length != entry.accepted_bytes {
            return Err(transfer_error(
                "managed context archive length does not match its durable offset",
            ));
        }
        if offset < entry.accepted_bytes {
            if end > entry.accepted_bytes {
                return Err(transfer_error(
                    "managed context chunk overlaps the accepted offset",
                ));
            }
            let mut existing = vec![0_u8; bytes.len()];
            archive
                .seek(SeekFrom::Start(offset))
                .and_then(|_| archive.read_exact(&mut existing))
                .map_err(|error| transfer_io_error("read accepted managed context chunk", error))?;
            if existing != bytes {
                return Err(transfer_error(
                    "managed context chunk retry conflicts with accepted bytes",
                ));
            }
            return Ok(status(transfer_id, entry));
        }
        if offset != entry.accepted_bytes {
            return Err(transfer_error(format!(
                "managed context chunk offset must equal {}",
                entry.accepted_bytes
            )));
        }
        archive
            .seek(SeekFrom::End(0))
            .and_then(|_| archive.write_all(bytes))
            .and_then(|_| archive.sync_all())
            .map_err(|error| transfer_io_error("append managed context chunk", error))?;
        entry.accepted_bytes = end;
        let result = status(transfer_id, entry);
        if let Err(error) = self.persist_locked(&state) {
            self.reconcile_uncertain_chunk_persist(&mut state, transfer_id, offset, end, &archive)?;
            return Err(error);
        }
        Ok(result)
    }

    pub fn prepare_and_claim_import(
        &self,
        transfer_id: &str,
        capability: &str,
        caller: &ManagedContextTransferCaller,
        now_ms: u64,
    ) -> Result<ManagedContextImportClaim, DaemonError> {
        self.ensure_enabled()?;
        let mut state = self.lock_state();
        {
            let entry = authorize_entry(&mut state, transfer_id, capability, caller, now_ms)?;
            if matches!(
                entry.phase,
                ManagedContextTransferPhase::Failed | ManagedContextTransferPhase::Consumed
            ) {
                return Ok(ManagedContextImportClaim::Terminal(status(
                    transfer_id,
                    entry,
                )));
            }
        }
        ensure_state_capacity_with_receipt_reservations(&state)?;
        let entry = state
            .entries
            .get_mut(transfer_id)
            .ok_or_else(|| transfer_error("managed context transfer disappeared"))?;
        let mut active_imports = self.lock_active_imports();
        if entry.phase == ManagedContextTransferPhase::Importing {
            if active_imports.contains(transfer_id) {
                return Ok(ManagedContextImportClaim::InProgress(status(
                    transfer_id,
                    entry,
                )));
            }
            active_imports.insert(transfer_id.to_string());
            return Ok(ManagedContextImportClaim::Claimed(Box::new(ready_import(
                &self.archive_path(transfer_id),
                transfer_id,
                entry,
            ))));
        }
        if !matches!(
            entry.phase,
            ManagedContextTransferPhase::Receiving | ManagedContextTransferPhase::ReadyToImport
        ) {
            return Err(transfer_error(
                "managed context transfer is not ready to import",
            ));
        }
        if entry.accepted_bytes != entry.archive_size_bytes {
            return Err(transfer_error("managed context archive is incomplete"));
        }
        let archive_path = self.archive_path(transfer_id);
        if sha256_file(&archive_path)? != entry.archive_sha256 {
            return Err(transfer_error(
                "managed context archive digest does not match",
            ));
        }
        let prior_phase = entry.phase;
        entry.phase = ManagedContextTransferPhase::Importing;
        entry.import_started_at_ms = Some(now_ms);
        active_imports.insert(transfer_id.to_string());
        let ready = ready_import(&archive_path, transfer_id, entry);
        if let Err(error) = self.persist_locked(&state) {
            if let Some(entry) = state.entries.get_mut(transfer_id) {
                entry.phase = prior_phase;
                entry.import_started_at_ms = None;
            }
            active_imports.remove(transfer_id);
            return Err(error);
        }
        Ok(ManagedContextImportClaim::Claimed(Box::new(ready)))
    }

    pub fn release_import(&self, transfer_id: &str) -> Result<(), DaemonError> {
        self.ensure_enabled()?;
        self.lock_active_imports().remove(transfer_id);
        Ok(())
    }

    pub fn retire_import(
        &self,
        transfer_id: &str,
        failure_code: &str,
        now_ms: u64,
    ) -> Result<(), DaemonError> {
        self.ensure_enabled()?;
        if failure_code.is_empty() || failure_code.len() > 128 {
            return Err(transfer_error(
                "managed context import failure code is invalid",
            ));
        }
        let mut state = self.lock_state();
        let destination_root = {
            let entry = state
                .entries
                .get_mut(transfer_id)
                .ok_or_else(|| transfer_error("managed context transfer does not exist"))?;
            if entry.phase != ManagedContextTransferPhase::Importing {
                return Err(transfer_error("managed context transfer is not importing"));
            }
            entry.phase = ManagedContextTransferPhase::Failed;
            entry.failure_code = Some(failure_code.to_string());
            entry.completed_at_ms = Some(now_ms);
            entry.destination_root.clone()
        };
        let persist_result = self.persist_locked(&state);
        self.lock_active_imports().remove(transfer_id);
        if let Err(error) = persist_result {
            if let Some(entry) = state.entries.get_mut(transfer_id) {
                entry.phase = ManagedContextTransferPhase::Importing;
                entry.failure_code = None;
                entry.completed_at_ms = None;
            }
            return Err(error);
        }
        drop(state);
        crate::managed_context::development::cleanup_development_context_staging_units(
            &destination_root,
            transfer_id,
        )?;
        crate::managed_context::development::cleanup_present_development_context_publications(
            &destination_root,
            transfer_id,
        )?;
        self.cleanup_transfer_artifacts(transfer_id)
    }

    pub fn commit_import(
        &self,
        transfer_id: &str,
        import_receipt_json: &str,
        now_ms: u64,
    ) -> Result<(), DaemonError> {
        self.ensure_enabled()?;
        if import_receipt_json.is_empty() || import_receipt_json.len() > MAX_IMPORT_RECEIPT_BYTES {
            return Err(transfer_error(
                "managed context import receipt size is invalid",
            ));
        }
        serde_json::from_str::<serde_json::Value>(import_receipt_json)
            .map_err(|_| transfer_error("managed context import receipt is invalid JSON"))?;
        let import_receipt = serde_json::from_str::<
            crate::managed_context::package::ManagedContextPackageImportReceipt,
        >(import_receipt_json)
        .ok();
        let receipt_sha256 = sha256_bytes(import_receipt_json.as_bytes());
        let mut state = self.lock_state();
        let existing = state
            .entries
            .get(transfer_id)
            .ok_or_else(|| transfer_error("managed context transfer does not exist"))?;
        let launch_target = import_receipt
            .as_ref()
            .map(|receipt| launch_target_from_receipt(transfer_id, existing, receipt))
            .transpose()?;
        let owner_target = if existing.plan.destination.is_some() {
            self.owner_history(&existing.plan.context_id)?
                .map(|record| record.target)
        } else {
            None
        };
        if existing.phase == ManagedContextTransferPhase::Consumed {
            return if existing.import_receipt_sha256.as_deref() == Some(receipt_sha256.as_str())
                && existing.import_receipt_json.as_deref() == Some(import_receipt_json)
                && launch_target.as_ref().is_none_or(|target| {
                    state.applied_contexts.get(&existing.plan.context_id) == Some(target)
                        || owner_target.as_ref() == Some(target)
                }) {
                if existing.plan.destination.is_some() {
                    self.persist_locked(&state)?;
                }
                drop(state);
                self.cleanup_transfer_artifacts(transfer_id)
            } else {
                Err(transfer_error(
                    "managed context import receipt conflicts with the consumed transfer",
                ))
            };
        }
        if existing.phase != ManagedContextTransferPhase::Importing {
            return Err(transfer_error(
                "managed context transfer is not ready to commit",
            ));
        }
        if existing.plan.destination.is_some()
            && (import_receipt.is_none() || launch_target.is_none())
        {
            return Err(transfer_error(
                "owner-managed import requires an authoritative typed receipt",
            ));
        }
        if existing.plan.destination.is_none()
            && disposable_consumed_contexts(&state) >= MAX_TRANSFER_RECORDS
        {
            return Err(transfer_error(
                "managed context consumed authorization capacity is full",
            ));
        }
        if existing.plan.destination.is_none()
            && launch_target.is_some()
            && !state
                .applied_contexts
                .contains_key(&existing.plan.context_id)
            && state
                .applied_contexts
                .values()
                .filter(|target| target.destination.is_none())
                .count()
                >= MAX_TRANSFER_RECORDS
        {
            return Err(transfer_error(
                "managed context launch target capacity is full",
            ));
        }
        if existing.plan.destination.is_some() {
            return self.commit_owner_import(
                &mut state,
                transfer_id,
                launch_target.expect("validated owner launch target"),
                import_receipt_json,
                now_ms,
            );
        }
        let context_id = existing.plan.context_id.clone();
        let entry = state
            .entries
            .get_mut(transfer_id)
            .ok_or_else(|| transfer_error("managed context transfer disappeared"))?;
        entry.phase = ManagedContextTransferPhase::Consumed;
        entry.import_receipt_sha256 = Some(receipt_sha256);
        entry.import_receipt_json = Some(import_receipt_json.to_string());
        entry.completed_at_ms = Some(now_ms);
        state.consumed_context_ids.insert(context_id.clone());
        let launch_target_changed = launch_target.is_some();
        let prior_launch_target = launch_target
            .and_then(|target| state.applied_contexts.insert(context_id.clone(), target));
        if let Err(error) = self.persist_locked(&state) {
            if let Some(entry) = state.entries.get_mut(transfer_id) {
                entry.phase = ManagedContextTransferPhase::Importing;
                entry.import_receipt_sha256 = None;
                entry.import_receipt_json = None;
                entry.completed_at_ms = None;
            }
            state.consumed_context_ids.remove(&context_id);
            if launch_target_changed {
                if let Some(target) = prior_launch_target {
                    state.applied_contexts.insert(context_id, target);
                } else {
                    state.applied_contexts.remove(&context_id);
                }
            }
            return Err(error);
        }
        self.lock_active_imports().remove(transfer_id);
        drop(state);
        self.cleanup_transfer_artifacts(transfer_id)
    }

    pub fn get_status(
        &self,
        transfer_id: &str,
        capability: &str,
        caller: &ManagedContextTransferCaller,
        now_ms: u64,
    ) -> Result<ManagedContextTransferStatus, DaemonError> {
        self.ensure_enabled()?;
        let mut state = self.lock_state();
        let entry = authorize_entry(&mut state, transfer_id, capability, caller, now_ms)?;
        Ok(status(transfer_id, entry))
    }

    pub fn launch_target_for_import_receipt(
        &self,
        transfer_id: &str,
        receipt: &crate::managed_context::package::ManagedContextPackageImportReceipt,
    ) -> Result<crate::local::ManagedContextLaunchTarget, DaemonError> {
        self.ensure_enabled()?;
        let state = self.lock_state();
        let entry = state
            .entries
            .get(transfer_id)
            .ok_or_else(|| transfer_error("managed context transfer does not exist"))?;
        if entry.phase != ManagedContextTransferPhase::Importing {
            return Err(transfer_error("managed context transfer is not importing"));
        }
        launch_target_from_receipt(transfer_id, entry, receipt)
    }

    pub fn launch_target(
        &self,
        context_id: &str,
        plan_digest: &str,
    ) -> Result<crate::local::ManagedContextLaunchTarget, DaemonError> {
        self.ensure_enabled()?;
        let state = self.lock_state();
        let historical = self.owner_history(context_id)?;
        let Some(target) = state
            .applied_contexts
            .get(context_id)
            .or_else(|| historical.as_ref().map(|record| &record.target))
        else {
            if state.entries.values().any(|entry| {
                entry.plan.context_id == context_id && entry.plan.plan_digest == plan_digest
            }) {
                return Err(DaemonError::ManagedContext {
                    code: "managed_context_launch_target_unavailable",
                    operation: "get managed context launch target",
                    message: "managed context launch target is not committed yet".to_string(),
                    retryable: true,
                });
            }
            return Err(transfer_error(
                "managed context launch target is unavailable",
            ));
        };
        if target.plan_digest != plan_digest {
            return Err(transfer_error(
                "managed context launch target plan digest does not match",
            ));
        }
        Ok(target.clone())
    }

    pub fn authorize_owner_launch_target(
        &self,
        context_id: &str,
        owner: &str,
        realm: &str,
        target_key: &str,
    ) -> Result<(), DaemonError> {
        self.ensure_enabled()?;
        let state = self.lock_state();
        let historical = self.owner_history(context_id)?;
        let authority = state
            .owner_context_authorities
            .get(context_id)
            .or_else(|| historical.as_ref().map(|record| &record.authority))
            .ok_or_else(|| {
                authorization_error("owner context has no authoritative completion binding")
            })?;
        if authority.owner_user_id != owner
            || authority.realm_id != realm
            || authority.target_key_thumbprint != target_key
        {
            return Err(authorization_error(
                "owner context receipt belongs to another owner, realm or target key",
            ));
        }
        Ok(())
    }

    pub fn archive_path(&self, transfer_id: &str) -> PathBuf {
        self.root.join(format!("{transfer_id}.archive"))
    }

    fn cleanup_transfer_artifacts(&self, transfer_id: &str) -> Result<(), DaemonError> {
        let archive_path = self.archive_path(transfer_id);
        crate::managed_context::package::cleanup_package_components(&archive_path)?;
        remove_archive_if_present(&archive_path)
    }

    fn migrate_legacy_state(
        &self,
        recovery: Option<&ManagedContextLaunchRecoveryBinding>,
    ) -> Result<(), DaemonError> {
        let mut state = self.lock_state();
        if state.schema_version == TRANSFER_STATE_SCHEMA_VERSION {
            return Ok(());
        }
        let legacy_version = state.schema_version;
        if legacy_version < 5 {
            let mut applied_contexts = Vec::new();
            for (transfer_id, entry) in &state.entries {
                if entry.phase != ManagedContextTransferPhase::Consumed {
                    continue;
                }
                let receipt_json = entry.import_receipt_json.as_deref().ok_or_else(|| {
                    transfer_error("consumed managed context transfer has no import receipt")
                })?;
                let receipt = serde_json::from_str::<
                    crate::managed_context::package::ManagedContextPackageImportReceipt,
                >(receipt_json)
                .map_err(|_| transfer_error("stored managed context import receipt is invalid"))?;
                applied_contexts.push((
                    entry.plan.context_id.clone(),
                    launch_target_from_receipt(transfer_id, entry, &receipt)?,
                ));
            }
            for (context_id, target) in applied_contexts {
                state.applied_contexts.insert(context_id, target);
            }
            if let Some(recovery) = recovery.filter(|recovery| {
                state
                    .consumed_context_ids
                    .contains(&recovery.plan.context_id)
                    && !state
                        .applied_contexts
                        .contains_key(&recovery.plan.context_id)
            }) {
                let target = recover_launch_target_from_publication(&self.root, recovery)?;
                state
                    .applied_contexts
                    .insert(recovery.plan.context_id.clone(), target);
            }
            if legacy_version == 4 {
                for (context_id, target) in &mut state.applied_contexts {
                    if let crate::local::ManagedContextDevelopmentLaunchTarget::Empty {
                        workspace_path,
                    } = &mut target.development
                    {
                        if workspace_path.is_empty() {
                            *workspace_path = crate::managed_context::empty::
                                managed_user_empty_context_workspace_path(context_id)?
                                .to_string_lossy()
                                .into_owned();
                        }
                    }
                }
            }
        }
        state.schema_version = TRANSFER_STATE_SCHEMA_VERSION;
        validate_persisted_state(&state)?;
        self.externalize_owner_history(&mut state)?;
        let removed = compact_consumed_entries_for_state_capacity(&mut state)?;
        for transfer_id in removed {
            self.cleanup_transfer_artifacts(&transfer_id)?;
        }
        self.persist_locked(&state)
    }

    pub fn persist_locked(&self, state: &PersistedTransferState) -> Result<(), DaemonError> {
        self.ensure_enabled()?;
        ensure_state_file_capacity(state)?;
        rollback_storage::persist_state(&self.root, state)
    }

    pub fn reconcile_uncertain_chunk_persist(
        &self,
        state: &mut PersistedTransferState,
        transfer_id: &str,
        prior_offset: u64,
        appended_offset: u64,
        archive: &std::fs::File,
    ) -> Result<(), DaemonError> {
        self.ensure_enabled()?;
        let durable = rollback_storage::read_state(&self.root)?;
        if durable.schema_version != TRANSFER_STATE_SCHEMA_VERSION {
            return Err(transfer_error(
                "durable managed context transfer state version changed",
            ));
        }
        validate_persisted_state(&durable)?;
        let durable_offset = durable
            .entries
            .get(transfer_id)
            .ok_or_else(|| transfer_error("durable managed context transfer disappeared"))?
            .accepted_bytes;
        match durable_offset {
            offset if offset == appended_offset => {}
            offset if offset == prior_offset => {
                archive
                    .set_len(prior_offset)
                    .and_then(|_| archive.sync_all())
                    .map_err(|error| {
                        transfer_io_error("roll back uncommitted managed context chunk", error)
                    })?;
            }
            _ => {
                return Err(transfer_error(
                    "durable managed context transfer offset is inconsistent",
                ))
            }
        }
        *state = durable;
        Ok(())
    }

    fn reconcile_archive_lengths(&self) -> Result<(), DaemonError> {
        let state = self.lock_state();
        for (transfer_id, entry) in &state.entries {
            if matches!(
                entry.phase,
                ManagedContextTransferPhase::Armed
                    | ManagedContextTransferPhase::Failed
                    | ManagedContextTransferPhase::Consumed
            ) {
                continue;
            }
            let path = self.archive_path(transfer_id);
            let file = open_private_archive(&path)?;
            let length = file
                .metadata()
                .map_err(|error| transfer_io_error("inspect managed context archive", error))?
                .len();
            if length < entry.accepted_bytes {
                return Err(transfer_error(format!(
                    "managed context transfer `{transfer_id}` lost accepted bytes"
                )));
            }
            if length > entry.accepted_bytes {
                file.set_len(entry.accepted_bytes)
                    .and_then(|_| file.sync_all())
                    .map_err(|error| {
                        transfer_io_error("reconcile managed context archive", error)
                    })?;
            }
        }
        Ok(())
    }

    fn cleanup_interrupted_import_staging(&self) -> Result<(), DaemonError> {
        let state = self.lock_state();
        for (transfer_id, entry) in &state.entries {
            if entry.phase == ManagedContextTransferPhase::Importing {
                crate::managed_context::package::cleanup_package_components(
                    &self.archive_path(transfer_id),
                )?;
                crate::managed_context::development::cleanup_development_context_staging_units(
                    &entry.destination_root,
                    transfer_id,
                )?;
            }
        }
        Ok(())
    }

    fn cleanup_consumed_archives(&self) -> Result<(), DaemonError> {
        let state = self.lock_state();
        for (transfer_id, entry) in &state.entries {
            if entry.phase == ManagedContextTransferPhase::Consumed {
                self.cleanup_transfer_artifacts(transfer_id)?;
            }
        }
        Ok(())
    }

    pub fn lock_state(&self) -> MutexGuard<'_, PersistedTransferState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lock_active_imports(&self) -> MutexGuard<'_, HashSet<String>> {
        self.active_imports
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn launch_target_from_receipt(
    transfer_id: &str,
    entry: &PersistedTransfer,
    receipt: &crate::managed_context::package::ManagedContextPackageImportReceipt,
) -> Result<crate::local::ManagedContextLaunchTarget, DaemonError> {
    use crate::local::{ManagedContextDevelopmentLaunchTarget, ManagedContextLaunchTarget};
    use crate::managed_context::package::ManagedContextImportedDevelopment;

    if receipt.transfer_id != transfer_id
        || receipt.destination != entry.plan.destination
        || receipt.plan_digest != entry.plan.plan_digest
        || receipt.package_sha256 != entry.archive_sha256
    {
        return Err(transfer_error(
            "managed context import receipt does not match the transfer",
        ));
    }
    let development = match &receipt.development {
        ManagedContextImportedDevelopment::Empty => {
            if !matches!(
                entry.plan.development,
                crate::managed_context::package::ManagedContextDevelopmentSelection::Empty
            ) {
                return Err(transfer_error(
                    "managed context import receipt omits selected development context",
                ));
            }
            if entry.plan.destination.is_some() {
                let workspace = entry.destination_root.join("workspace");
                ensure_private_directory(&entry.destination_root)?;
                ensure_private_directory(&workspace)?;
                return Ok(ManagedContextLaunchTarget {
                    destination: entry.plan.destination.clone(),
                    environment_id: String::new(),
                    kernel_id: entry.target_kernel_id.clone(),
                    context_id: entry.plan.context_id.clone(),
                    plan_digest: entry.plan.plan_digest.clone(),
                    development: ManagedContextDevelopmentLaunchTarget::Empty {
                        workspace_path: workspace.to_string_lossy().into_owned(),
                    },
                });
            }
            ManagedContextDevelopmentLaunchTarget::Empty {
                workspace_path:
                    crate::managed_context::empty::managed_user_empty_context_workspace_path(
                        &entry.plan.context_id,
                    )?
                    .to_string_lossy()
                    .into_owned(),
            }
        }
        ManagedContextImportedDevelopment::FromSource { projects } => {
            let crate::managed_context::package::ManagedContextDevelopmentSelection::SourceProjects {
                projects: expected_projects,
            } = &entry.plan.development
            else {
                return Err(transfer_error(
                    "managed context import receipt contains unexpected development context",
                ));
            };
            if projects.len() != expected_projects.len()
                || projects
                    .iter()
                    .zip(expected_projects)
                    .any(|(imported, expected)| {
                        imported.project_id != expected.project_id
                            || imported.receipt.project_id != expected.project_id
                    })
            {
                return Err(transfer_error(
                    "managed context import receipt project does not match",
                ));
            }
            let targets = projects
                .iter()
                .enumerate()
                .map(|(index, imported)| {
                    // MP-07 / MP-08: each owner copy publishes a fresh transfer
                    // directory, so every Project becomes its own target Project
                    // instead of conflicting with an earlier copy of the same
                    // source Project.
                    let target_project_id = if entry.plan.destination.is_some() {
                        format!("copy-{}-{index}", entry.plan.context_id)
                    } else {
                        imported.project_id.clone()
                    };
                    let copy_origin = entry.plan.destination.as_ref().map(|_| {
                        crate::session::ProjectCopyOrigin {
                            kernel_id: entry.source_kernel_id.clone(),
                            project_id: imported.project_id.clone(),
                        }
                    });
                    development_launch_target(&target_project_id, copy_origin, &imported.receipt)
                })
                .collect::<Result<Vec<_>, DaemonError>>()?;
            ManagedContextDevelopmentLaunchTarget::FromSource { projects: targets }
        }
    };
    Ok(ManagedContextLaunchTarget {
        destination: entry.plan.destination.clone(),
        environment_id: entry.target_environment_id.clone(),
        kernel_id: entry.target_kernel_id.clone(),
        context_id: entry.plan.context_id.clone(),
        plan_digest: entry.plan.plan_digest.clone(),
        development,
    })
}

fn development_launch_target(
    project_id: &str,
    copy_origin: Option<crate::session::ProjectCopyOrigin>,
    receipt: &crate::managed_context::development::DevelopmentContextPublicationReceipt,
) -> Result<crate::local::ManagedContextProjectLaunchTarget, DaemonError> {
    let destination_root = receipt
        .repositories
        .first()
        .and_then(|repository| repository.destination_path.parent())
        .ok_or_else(|| transfer_error("managed context destination has no repository parent"))?;
    if receipt
        .repositories
        .iter()
        .any(|repository| repository.destination_path.parent() != Some(destination_root))
    {
        return Err(transfer_error(
            "managed context repositories do not share a destination root",
        ));
    }
    let destination_root = destination_root
        .to_str()
        .ok_or_else(|| transfer_error("managed context destination is not UTF-8"))?
        .to_string();
    let repositories = receipt
        .repositories
        .iter()
        .map(|repository| {
            Ok(crate::local::ManagedContextRepositoryLaunchTarget {
                workspace_kind: repository.workspace_kind,
                repository_id: repository.repository_id.clone(),
                role: repository.role,
                target_directory: repository.target_directory.clone(),
                workspace_path: repository
                    .destination_path
                    .to_str()
                    .ok_or_else(|| transfer_error("managed context Workspace path is not UTF-8"))?
                    .to_string(),
                head_sha: repository.head_sha.clone(),
            })
        })
        .collect::<Result<Vec<_>, DaemonError>>()?;
    Ok(crate::local::ManagedContextProjectLaunchTarget {
        project_id: project_id.to_string(),
        copy_origin,
        destination_root,
        primary_repository_id: receipt.primary_repository_id.clone(),
        repositories,
    })
}

fn recover_launch_target_from_publication(
    transfer_root: &std::path::Path,
    recovery: &ManagedContextLaunchRecoveryBinding,
) -> Result<crate::local::ManagedContextLaunchTarget, DaemonError> {
    let development = match &recovery.plan.development {
        crate::managed_context::package::ManagedContextDevelopmentSelection::Empty => {
            let workspace_path =
                crate::managed_context::empty::managed_user_empty_context_workspace_path(
                    &recovery.plan.context_id,
                )?
                .to_string_lossy()
                .into_owned();
            crate::local::ManagedContextDevelopmentLaunchTarget::Empty { workspace_path }
        }
        development @ crate::managed_context::package::ManagedContextDevelopmentSelection::SourceProjects { .. } => {
            let (project_id, repositories) = development.single_source_project().ok_or_else(|| {
                transfer_error("schema-3 managed context publication recovery supports one Project")
            })?;
            let workspace_parent = transfer_root
                .parent()
                .ok_or_else(|| transfer_error("managed context transfer root has no parent"))?
                .join("managed-context-workspaces");
            let receipt = crate::managed_context::development::recover_pruned_development_context_publication(
                &workspace_parent,
                project_id,
                repositories,
            )?
            .ok_or_else(|| {
                transfer_error("schema-3 managed context publication could not be recovered")
            })?;
            crate::local::ManagedContextDevelopmentLaunchTarget::FromSource {
                projects: vec![development_launch_target(project_id, None, &receipt)?],
            }
        }
    };
    Ok(crate::local::ManagedContextLaunchTarget {
        destination: None,
        environment_id: recovery.environment_id.clone(),
        kernel_id: recovery.kernel_id.clone(),
        context_id: recovery.plan.context_id.clone(),
        plan_digest: recovery.plan.plan_digest.clone(),
        development,
    })
}

fn compact_consumed_entries_for_state_capacity(
    state: &mut PersistedTransferState,
) -> Result<Vec<String>, DaemonError> {
    let mut removed = Vec::new();
    while ensure_state_capacity_with_receipt_reservations(state).is_err() {
        let Some(transfer_id) = state
            .entries
            .iter()
            .filter(|(_, entry)| entry.phase == ManagedContextTransferPhase::Consumed)
            .min_by_key(|(_, entry)| entry.completed_at_ms.unwrap_or(0))
            .map(|(transfer_id, _)| transfer_id.clone())
        else {
            return Err(transfer_error(
                "managed context transfer state cannot fit the migrated launch targets",
            ));
        };
        state.entries.remove(&transfer_id);
        removed.push(transfer_id);
    }
    Ok(removed)
}

pub fn persisted_state_size(state: &PersistedTransferState) -> Result<usize, DaemonError> {
    serde_json::to_vec(state)
        .map(|bytes| bytes.len())
        .map_err(|error| {
            transfer_error(format!(
                "serialize managed context transfer state for capacity check: {error}"
            ))
        })
}

pub fn ensure_state_capacity_with_receipt_reservations(
    state: &PersistedTransferState,
) -> Result<(), DaemonError> {
    let future_receipts = state
        .entries
        .values()
        .filter(|entry| {
            !matches!(
                entry.phase,
                ManagedContextTransferPhase::Consumed | ManagedContextTransferPhase::Failed
            )
        })
        .map(|entry| max_persisted_import_bytes(entry.plan.development.source_project_count()))
        .fold(0usize, usize::saturating_add);
    let required = persisted_state_size(state)?
        .saturating_add(future_receipts)
        .saturating_add(STATE_CAPACITY_MARGIN_BYTES);
    if required > MAX_STATE_FILE_BYTES as usize {
        return Err(transfer_error(
            "managed context transfer state has no capacity for another import receipt",
        ));
    }
    Ok(())
}

fn ensure_state_file_capacity(state: &PersistedTransferState) -> Result<(), DaemonError> {
    if persisted_state_size(state)? > MAX_STATE_FILE_BYTES as usize {
        return Err(transfer_error(
            "managed context transfer state exceeds its file capacity",
        ));
    }
    Ok(())
}

fn ready_import(
    archive_path: &std::path::Path,
    transfer_id: &str,
    entry: &PersistedTransfer,
) -> ReadyManagedContextImport {
    ReadyManagedContextImport {
        transfer_id: transfer_id.to_string(),
        archive_path: archive_path.to_path_buf(),
        plan: entry.plan.clone(),
        archive_sha256: entry.archive_sha256.clone(),
        destination_root: entry.destination_root.clone(),
        target_environment_id: entry.target_environment_id.clone(),
        target_kernel_id: entry.target_kernel_id.clone(),
        target_key_thumbprint: entry.target_key_thumbprint.clone(),
        source_kernel_id: entry.source_kernel_id.clone(),
        source_key_thumbprint: entry.source_key_thumbprint.clone(),
    }
}

fn keep_damaged_transfer_entry_beside(path: &std::path::Path) -> Option<PathBuf> {
    if fs::symlink_metadata(path).is_err() {
        return None;
    }
    let file_name = path.file_name()?.to_string_lossy();
    let stamp = current_time_ms();
    for attempt in 0..1000_u32 {
        let candidate_name = if attempt == 0 {
            format!("{file_name}.damaged-{stamp}")
        } else {
            format!("{file_name}.damaged-{stamp}-{attempt}")
        };
        let candidate = path.with_file_name(candidate_name);
        if fs::symlink_metadata(&candidate).is_err() {
            if fs::rename(path, &candidate).is_ok() {
                return Some(candidate);
            }
            return None;
        }
    }
    None
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedTransferRepairMarker {
    reason: String,
}

fn read_repair_required_marker(root: &std::path::Path) -> Option<String> {
    let path = root.join(REPAIR_REQUIRED_MARKER);
    if fs::symlink_metadata(&path).is_err() {
        return None;
    }
    match read_private_state_file(&path)
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<PersistedTransferRepairMarker>(&bytes).ok())
    {
        Some(marker) if !marker.reason.trim().is_empty() => Some(marker.reason),
        _ => Some("incoming transfer repair marker is present but unreadable".to_string()),
    }
}

fn write_repair_required_marker(root: &std::path::Path, reason: &str) -> Result<(), DaemonError> {
    ensure_private_directory(root)?;
    let marker = PersistedTransferRepairMarker {
        reason: reason.to_string(),
    };
    let bytes = serde_json::to_vec(&marker).map_err(|error| {
        transfer_error(format!(
            "serialize managed context transfer repair marker: {error}"
        ))
    })?;
    write_private_state_file(&root.join(REPAIR_REQUIRED_MARKER), &bytes)
}
