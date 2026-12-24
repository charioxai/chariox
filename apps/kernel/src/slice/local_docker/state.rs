use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::error::DaemonError;

use super::{
    broker, disk_admission, docker_command, ensure_host_docker_ready,
    local_docker_container_is_running, local_docker_container_name, run_local_docker_slice_screen,
    LocalDockerSliceOptions,
};
use crate::slice::model::{
    SliceBackendKind, SliceBackupRecord, SliceBackupRestoreAcknowledgementRecord,
    SliceBackupRestoreTransactionRecord, SliceRecord, SliceSavedStateRecord,
};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct LocalDockerDefaultSavedStateRef {
    backend: SliceBackendKind,
    os: String,
    state_id: String,
    manifest_path: String,
    updated_at_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SliceSnapshotQuiesce {
    Container,
    Desktop,
}

#[derive(Debug, Clone)]
pub(crate) struct LocalDockerSavedStateGeneration {
    pub(crate) state: SliceSavedStateRecord,
    replaced_state: Option<SliceSavedStateRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SliceBackupRestoreResolution {
    Restored,
    RolledBack,
}

pub fn save_local_docker_slice_state(
    record: &SliceRecord,
    options: &LocalDockerSliceOptions,
) -> Result<SliceSavedStateRecord, DaemonError> {
    let generation = save_local_docker_slice_state_inner(
        record,
        options,
        SliceSnapshotQuiesce::Container,
        false,
    )?;
    Ok(generation.state)
}

pub fn save_local_docker_slice_state_live(
    record: &SliceRecord,
    options: &LocalDockerSliceOptions,
) -> Result<SliceSavedStateRecord, DaemonError> {
    let generation =
        save_local_docker_slice_state_inner(record, options, SliceSnapshotQuiesce::Desktop, false)?;
    Ok(generation.state)
}

fn save_local_docker_slice_state_inner(
    record: &SliceRecord,
    options: &LocalDockerSliceOptions,
    quiesce: SliceSnapshotQuiesce,
    retain_replaced_state: bool,
) -> Result<LocalDockerSavedStateGeneration, DaemonError> {
    super::capture_preflight::require_verified_layout(record, "slice.state.save")?;
    ensure_local_docker_state_target(record, "slice.state.save")?;
    ensure_host_docker_ready()?;
    let state_id = active_state_id(record);
    let image_ref = active_state_image_ref(&state_id);
    let state_dir = options.root.join("states").join(&state_id);
    let manifest_path = state_dir.join("manifest.json");
    let home_archive_path = active_state_home_archive_path(&state_dir);
    let previous_state = if manifest_path.exists() {
        Some(read_state_manifest::<SliceSavedStateRecord>(
            &manifest_path,
            "slice.state.save",
            "saved state manifest",
        )?)
    } else {
        None
    };
    std::fs::create_dir_all(&state_dir).map_err(|error| DaemonError::LocalTransport {
        operation: "slice.state.save",
        message: format!(
            "failed to create slice state directory {}: {error}",
            state_dir.display()
        ),
    })?;
    disk_admission::with_slice_snapshot_disk_admission(|admission| {
        with_local_docker_slice_snapshot_quiesced(
            record,
            options,
            quiesce,
            "slice.state.save",
            || {
                disk_admission::validate_slice_snapshot_disk_admission(record, options, admission)?;
                docker_commit_container(record, &image_ref, "slice.state.save")?;
                let archive_result = archive_local_docker_home_volume(
                    record,
                    options,
                    &home_archive_path,
                    "state",
                    &state_id,
                    "slice.state.save",
                );
                let (home_archive_path, size_bytes, _) = match archive_result {
                    Ok(captured) => captured,
                    Err(error) => {
                        remove_docker_image_best_effort(&image_ref);
                        return Err(error);
                    }
                };
                let now_ms = crate::session::unix_epoch_ms();
                let state = SliceSavedStateRecord {
                    id: state_id,
                    slice_name: record.name.clone(),
                    source_slice_id: record.id.clone(),
                    backend: record.backend.clone(),
                    os: record.os.clone(),
                    image_ref: image_ref.clone(),
                    home_archive_path: home_archive_path.display().to_string(),
                    manifest_path: manifest_path.display().to_string(),
                    created_at_ms: now_ms,
                    updated_at_ms: now_ms,
                    size_bytes: Some(size_bytes),
                    last_operation: Some("state.save".to_string()),
                    last_operation_status: Some(
                        crate::slice::model::SliceOperationStatus::Completed,
                    ),
                    last_error: None,
                };
                publish_saved_state_generation_with(
                    &manifest_path,
                    &state,
                    (!retain_replaced_state)
                        .then_some(previous_state.as_ref())
                        .flatten(),
                    write_state_manifest,
                )?;
                Ok(LocalDockerSavedStateGeneration {
                    state,
                    replaced_state: previous_state,
                })
            },
        )
    })
}

pub(crate) fn save_local_docker_slice_state_retaining_replaced(
    record: &SliceRecord,
    options: &LocalDockerSliceOptions,
) -> Result<LocalDockerSavedStateGeneration, DaemonError> {
    save_local_docker_slice_state_inner(record, options, SliceSnapshotQuiesce::Container, true)
}

pub fn create_local_docker_slice_backup(
    record: &SliceRecord,
    options: &LocalDockerSliceOptions,
    name: Option<&str>,
) -> Result<SliceBackupRecord, DaemonError> {
    create_local_docker_slice_backup_inner(record, options, name, SliceSnapshotQuiesce::Container)
}

pub fn create_local_docker_slice_backup_live(
    record: &SliceRecord,
    options: &LocalDockerSliceOptions,
    name: Option<&str>,
) -> Result<SliceBackupRecord, DaemonError> {
    create_local_docker_slice_backup_inner(record, options, name, SliceSnapshotQuiesce::Desktop)
}

pub fn validate_local_docker_slice_backup(
    record: &SliceRecord,
    backup: &SliceBackupRecord,
) -> Result<(), DaemonError> {
    validate_local_docker_slice_backup_with_fallbacks(record, backup, &[])
}

pub(crate) fn validate_local_docker_slice_backup_with_fallbacks(
    record: &SliceRecord,
    backup: &SliceBackupRecord,
    fallback_backups: &[SliceBackupRecord],
) -> Result<(), DaemonError> {
    const OPERATION: &str = "slice.backup.restore";
    if record.backend != SliceBackendKind::LocalDocker || record.os != "linux" {
        return Err(DaemonError::LocalTransport {
            operation: OPERATION,
            message: format!("slice `{}` is not a local Docker Linux slice", record.name),
        });
    }
    if backup.source_slice_id != record.id {
        return Err(DaemonError::LocalTransport {
            operation: OPERATION,
            message: format!(
                "backup `{}` belongs to another slice and cannot restore `{}`",
                backup.id, record.name
            ),
        });
    }
    let expected_size = backup.size_bytes.filter(|size| *size > 0);
    let expected_digest = backup
        .home_archive_sha256
        .as_deref()
        .filter(|digest| valid_sha256_digest(digest));
    let expected_image_id = backup
        .image_id
        .as_deref()
        .filter(|image_id| valid_docker_image_id(image_id));
    let (Some(expected_size), Some(expected_digest), Some(expected_image_id)) =
        (expected_size, expected_digest, expected_image_id)
    else {
        return Err(DaemonError::LocalTransport {
            operation: OPERATION,
            message: format!(
                "backup `{}` lacks valid integrity metadata; create a new backup before restoring",
                backup.id
            ),
        });
    };
    let manifest_path = Path::new(&backup.manifest_path);
    let manifest: SliceBackupRecord =
        read_state_manifest(manifest_path, OPERATION, "slice backup manifest")?;
    if manifest != *backup {
        return Err(DaemonError::LocalTransport {
            operation: OPERATION,
            message: format!(
                "backup `{}` manifest does not match its durable record",
                backup.id
            ),
        });
    }
    let archive_path = Path::new(&backup.home_archive_path);
    let verified = broker::verify_home_archive("backup", &backup.id, archive_path)
        .map_err(|error| quarantined_managed_archive_error(&backup.id, archive_path, error))?;
    let (actual_size, actual_digest, broker_managed) = match verified {
        broker::ManagedHomeArchiveVerification::Verified { size_bytes, sha256 } => {
            (size_bytes, sha256, true)
        }
        broker::ManagedHomeArchiveVerification::AlreadyQuarantined => {
            return Err(already_quarantined_backup_error(
                record,
                backup,
                fallback_backups,
            ));
        }
        broker::ManagedHomeArchiveVerification::NotManaged => {
            if local_home_archive_is_quarantined(manifest_path, archive_path) {
                return Err(already_quarantined_backup_error(
                    record,
                    backup,
                    fallback_backups,
                ));
            }
            let (size, digest) = file_sha256(archive_path, OPERATION)?;
            (size, digest, false)
        }
    };
    if actual_size != expected_size || actual_digest != expected_digest {
        return reject_corrupt_home_archive(
            manifest_path,
            archive_path,
            OPERATION,
            &backup.id,
            broker_managed,
        );
    }
    let actual_image_id = docker_image_id(&backup.image_ref, OPERATION)?;
    if actual_image_id != expected_image_id {
        return Err(DaemonError::LocalTransport {
            operation: OPERATION,
            message: format!("backup `{}` image integrity check failed", backup.id),
        });
    }
    Ok(())
}

/// A broker-owned archive that failed verification is quarantined by the broker, the way a local
/// one is below, so it stops being restorable; an archive the broker finds intact stays in place.
fn quarantined_managed_archive_error(
    backup_id: &str,
    archive_path: &Path,
    verify_error: std::io::Error,
) -> DaemonError {
    let message = match broker::quarantine_home_archive("backup", backup_id, archive_path) {
        Ok(Some(quarantined)) => format!(
            "backup `{backup_id}` archive integrity check failed: {verify_error}; corrupt archive quarantined at {}",
            quarantined.display()
        ),
        Ok(None) => format!("backup `{backup_id}` archive integrity check failed: {verify_error}"),
        Err(quarantine_error) => format!(
            "backup `{backup_id}` archive integrity check failed: {verify_error}; {quarantine_error}"
        ),
    };
    DaemonError::LocalTransport {
        operation: "slice.backup.restore",
        message,
    }
}

pub(super) fn reject_corrupt_home_archive(
    manifest_path: &Path,
    archive_path: &Path,
    operation: &'static str,
    backup_id: &str,
    broker_managed: bool,
) -> Result<(), DaemonError> {
    if broker_managed {
        return Err(DaemonError::LocalTransport {
            operation,
            message: format!(
                "backup `{backup_id}` managed archive integrity check failed; broker-owned archive was left unchanged"
            ),
        });
    }
    let quarantined =
        quarantine_corrupt_local_home_archive(manifest_path, archive_path, operation, backup_id)?;
    Err(DaemonError::LocalTransport {
        operation,
        message: format!(
            "backup `{backup_id}` archive integrity check failed; corrupt archive quarantined at {}",
            quarantined.display()
        ),
    })
}

fn quarantine_corrupt_local_home_archive(
    manifest_path: &Path,
    archive_path: &Path,
    operation: &'static str,
    backup_id: &str,
) -> Result<PathBuf, DaemonError> {
    let archive_parent = archive_path.parent();
    let owned_shape = archive_path.file_name() == Some(std::ffi::OsStr::new("home.tar.zst"))
        && manifest_path.file_name() == Some(std::ffi::OsStr::new("manifest.json"))
        && archive_parent.is_some()
        && archive_parent == manifest_path.parent()
        && archive_parent.is_some_and(|parent| {
            std::fs::symlink_metadata(parent).is_ok_and(|metadata| metadata.file_type().is_dir())
        });
    if !owned_shape {
        return Err(DaemonError::LocalTransport {
            operation,
            message: format!(
                "backup `{backup_id}` archive integrity check failed; archive path cannot be quarantined safely"
            ),
        });
    }
    let file_name = archive_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| DaemonError::LocalTransport {
            operation,
            message: format!(
                "backup `{backup_id}` archive integrity check failed; archive path cannot be quarantined"
            ),
        })?;
    let quarantined = archive_path.with_file_name(format!(
        "{file_name}.corrupt-{:016x}",
        rand::random::<u64>()
    ));
    std::fs::rename(archive_path, &quarantined).map_err(|error| {
        DaemonError::LocalTransport {
            operation,
            message: format!(
                "backup `{backup_id}` archive integrity check failed; failed to quarantine corrupt archive: {error}"
            ),
        }
    })?;
    if let Some(parent) = quarantined.parent() {
        sync_manifest_parent(parent).map_err(|error| DaemonError::LocalTransport {
            operation,
            message: format!(
                "backup `{backup_id}` archive integrity check failed; corrupt archive moved to {} but quarantine durability is uncertain: {error}",
                quarantined.display()
            ),
        })?;
    }
    Ok(quarantined)
}

fn backup_display_label(backup: &SliceBackupRecord) -> String {
    if backup.name.is_empty() || backup.name == backup.id {
        format!("`{}`", backup.id)
    } else {
        format!("`{}` (`{}`)", backup.name, backup.id)
    }
}

fn local_home_archive_is_quarantined(manifest_path: &Path, archive_path: &Path) -> bool {
    if archive_path.exists() {
        return false;
    }
    let archive_parent = archive_path.parent();
    let owned_shape = archive_path.file_name() == Some(std::ffi::OsStr::new("home.tar.zst"))
        && manifest_path.file_name() == Some(std::ffi::OsStr::new("manifest.json"))
        && archive_parent.is_some()
        && archive_parent == manifest_path.parent();
    if !owned_shape {
        return false;
    }
    let Some(parent) = archive_parent else {
        return false;
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry.file_name().to_str().is_some_and(|name| {
            name.strip_prefix("home.tar.zst.corrupt-")
                .is_some_and(|suffix| {
                    suffix.len() == 16 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
        })
    })
}

fn candidate_backup_has_valid_metadata(candidate: &SliceBackupRecord) -> bool {
    candidate.size_bytes.is_some_and(|size| size > 0)
        && candidate
            .home_archive_sha256
            .as_deref()
            .is_some_and(valid_sha256_digest)
        && candidate
            .image_id
            .as_deref()
            .is_some_and(valid_docker_image_id)
}

fn last_good_backup_for_slice<'a>(
    target: &SliceBackupRecord,
    fallback_backups: &'a [SliceBackupRecord],
) -> Option<&'a SliceBackupRecord> {
    let mut candidates: Vec<&SliceBackupRecord> = fallback_backups
        .iter()
        .filter(|candidate| {
            candidate.source_slice_id == target.source_slice_id
                && candidate.id != target.id
                && candidate_backup_has_valid_metadata(candidate)
        })
        .collect();
    candidates.sort_by(|left, right| {
        right
            .created_at_ms
            .cmp(&left.created_at_ms)
            .then_with(|| right.id.cmp(&left.id))
    });
    candidates.into_iter().find(|candidate| {
        let manifest_path = Path::new(&candidate.manifest_path);
        let archive_path = Path::new(&candidate.home_archive_path);
        match broker::verify_home_archive("backup", &candidate.id, archive_path) {
            Ok(broker::ManagedHomeArchiveVerification::Verified { size_bytes, sha256 }) => {
                candidate.size_bytes == Some(size_bytes)
                    && candidate.home_archive_sha256.as_deref() == Some(sha256.as_str())
            }
            Ok(broker::ManagedHomeArchiveVerification::NotManaged) => {
                !local_home_archive_is_quarantined(manifest_path, archive_path)
                    && file_sha256(archive_path, "slice.backup.restore").is_ok_and(
                        |(size_bytes, sha256)| {
                            candidate.size_bytes == Some(size_bytes)
                                && candidate.home_archive_sha256.as_deref() == Some(sha256.as_str())
                        },
                    )
            }
            Ok(broker::ManagedHomeArchiveVerification::AlreadyQuarantined) | Err(_) => false,
        }
    })
}

fn already_quarantined_backup_error(
    record: &SliceRecord,
    backup: &SliceBackupRecord,
    fallback_backups: &[SliceBackupRecord],
) -> DaemonError {
    let target = backup_display_label(backup);
    let message = match last_good_backup_for_slice(backup, fallback_backups) {
        Some(good) => format!(
            "backup {target} was set aside as damaged and cannot be restored; restore an earlier good backup instead (last good backup: {})",
            backup_display_label(good)
        ),
        None => format!(
            "backup {target} was set aside as damaged and cannot be restored; no earlier good backup is available for slice `{}`",
            record.name
        ),
    };
    DaemonError::LocalTransport {
        operation: "slice.backup.restore",
        message,
    }
}

pub(crate) fn restore_local_docker_slice_backup(
    record: &SliceRecord,
    options: &LocalDockerSliceOptions,
    backup: &SliceBackupRecord,
    other_backups: &[SliceBackupRecord],
    persist_restore_started: impl FnOnce(
        &SliceBackupRestoreTransactionRecord,
    ) -> Result<(), DaemonError>,
    mut persist_restore_resolution: impl FnMut(
        &SliceBackupRestoreTransactionRecord,
        &SliceSavedStateRecord,
        SliceBackupRestoreResolution,
    ) -> Result<(), DaemonError>,
    mut reconcile_acknowledgement: impl FnMut(&SliceBackupRestoreTransactionRecord),
) -> Result<SliceSavedStateRecord, DaemonError> {
    validate_local_docker_slice_backup_with_fallbacks(record, backup, other_backups)?;
    // Refused here, the slice is still untouched and needs no rollback.
    super::ensure_local_docker_slice_ports_available(record)?;

    let rollback_name = format!("restore-rollback-{:016x}", rand::random::<u64>());
    let rollback = create_local_docker_slice_backup(record, options, Some(&rollback_name))?;
    let previous_saved_state = match active_saved_state_manifest(record, options) {
        Ok(state) => state,
        Err(error) => {
            remove_local_docker_slice_backup_best_effort(&rollback);
            return Err(error);
        }
    };
    let transaction = SliceBackupRestoreTransactionRecord {
        id: format!("restore-{:016x}", rand::random::<u64>()),
        source_slice_id: record.id.clone(),
        target_backup: backup.clone(),
        rollback_backup: rollback.clone(),
        previous_saved_state,
        started_at_ms: crate::session::unix_epoch_ms(),
    };
    if let Err(error) = persist_restore_started(&transaction) {
        remove_local_docker_slice_backup_best_effort(&rollback);
        return Err(error);
    }
    let restore_options = options.clone().with_backup(backup);
    let rollback_options = options.clone().with_backup(&rollback);
    let rolled_back = std::cell::Cell::new(false);
    let generation = restore_local_docker_slice_backup_with_rollback(
        &rollback,
        || {
            super::run_local_docker_slice_action(
                record,
                crate::slice::LocalDockerSliceAction::RestoreState,
                None,
                None,
                None,
                &restore_options,
            )
        },
        || save_local_docker_slice_state_retaining_replaced(record, options),
        |generation, resolution| {
            persist_restore_resolution(&transaction, &generation.state, resolution)?;
            // Publication is committed. The broker acknowledgement is durable
            // and retried; its failure never rolls this resolution back.
            rolled_back.set(resolution == SliceBackupRestoreResolution::RolledBack);
            reconcile_acknowledgement(&transaction);
            Ok(())
        },
        || {
            super::run_local_docker_slice_action(
                record,
                crate::slice::LocalDockerSliceAction::RestoreState,
                None,
                None,
                None,
                &rollback_options,
            )?;
            save_local_docker_slice_state_retaining_replaced(record, options)
        },
        |generation| cleanup_replaced_saved_state_generation(&transaction, generation),
        || {
            // A rolled-back acknowledgement names the rollback archive, so its
            // reconciliation releases the rollback only once acknowledged.
            if !rolled_back.get() {
                remove_local_docker_slice_backup_best_effort(&rollback);
            }
        },
    )?;
    Ok(generation.state)
}

/// Retries owed broker acknowledgements of durably resolved restores, for one
/// slice or all. Failure keeps the record and the archives it references; it
/// never rolls a committed resolution back. Returns the records still owed.
pub(crate) fn reconcile_local_docker_restore_acknowledgements(
    slices: &crate::slice::SliceStore,
    slice_id: Option<&str>,
    mut acknowledge: impl FnMut(
        &SliceRecord,
        &SliceBackupRestoreAcknowledgementRecord,
    ) -> Result<(), DaemonError>,
    mut commit: impl FnMut(&SliceBackupRestoreAcknowledgementRecord) -> Result<(), DaemonError>,
    mut release_rollback: impl FnMut(&SliceBackupRecord),
) -> Result<Vec<SliceBackupRestoreAcknowledgementRecord>, DaemonError> {
    let mut pending = Vec::new();
    for acknowledgement in slices.list_pending_restore_acknowledgements() {
        if slice_id.is_some_and(|slice_id| slice_id != acknowledgement.source_slice_id) {
            continue;
        }
        // A removed slice has no publication left to acknowledge.
        if let Ok(slice) = slices.resolve(&acknowledgement.source_slice_id) {
            if let Err(error) = acknowledge(&slice, &acknowledgement) {
                crate::logging::warn_with_fields(
                    "slice.backup.restore",
                    "managed broker restore acknowledgement remains pending",
                    serde_json::json!({
                        "transaction_id": &acknowledgement.transaction_id,
                        "slice_id": &acknowledgement.source_slice_id,
                        "error": error.to_string(),
                    }),
                );
                pending.push(acknowledgement);
                continue;
            }
        }
        commit(&acknowledgement)?;
        let Some(rollback) = acknowledgement.retained_rollback_backup.as_ref() else {
            continue;
        };
        // Startup recovery publishes the rollback artifacts as the active
        // saved state; release them only when nothing active references them.
        let active = slices
            .active_saved_state_for_slice(&acknowledgement.source_slice_id)
            .ok()
            .flatten();
        if !active.is_some_and(|active| {
            active.image_ref == rollback.image_ref
                || active.home_archive_path == rollback.home_archive_path
        }) {
            release_rollback(rollback);
        }
    }
    Ok(pending)
}

pub(crate) fn acknowledge_protected_home_restore(
    record: &SliceRecord,
    acknowledgement: &SliceBackupRestoreAcknowledgementRecord,
) -> Result<(), DaemonError> {
    broker::resolve_home_restore(
        &local_docker_container_name(record),
        &acknowledgement.home_archive_path,
    )
    .map_err(|error| DaemonError::LocalTransport {
        operation: "slice.backup.restore",
        message: format!("managed broker restore acknowledgement failed: {error}"),
    })
}

pub(super) fn restore_local_docker_slice_backup_with_rollback<T>(
    rollback: &SliceBackupRecord,
    restore: impl FnOnce() -> Result<(), DaemonError>,
    capture_restored_state: impl FnOnce() -> Result<T, DaemonError>,
    mut persist_restored_state: impl FnMut(&T, SliceBackupRestoreResolution) -> Result<(), DaemonError>,
    restore_rollback: impl FnOnce() -> Result<T, DaemonError>,
    cleanup_replaced_state: impl Fn(&T),
    cleanup_rollback: impl FnOnce(),
) -> Result<T, DaemonError> {
    let restore_result = restore()
        .and_then(|()| capture_restored_state())
        .and_then(|state| {
            persist_restored_state(&state, SliceBackupRestoreResolution::Restored)?;
            Ok(state)
        });
    match restore_result {
        Ok(state) => {
            cleanup_replaced_state(&state);
            cleanup_rollback();
            Ok(state)
        }
        Err(error) => {
            match restore_rollback().and_then(|state| {
                persist_restored_state(&state, SliceBackupRestoreResolution::RolledBack)?;
                Ok(state)
            }) {
                Ok(state) => {
                    cleanup_replaced_state(&state);
                    cleanup_rollback();
                    Err(error)
                }
                Err(rollback_error) => Err(DaemonError::LocalTransport {
                    operation: "slice.backup.restore",
                    message: format!(
                        "backup restore failed: {error}; automatic rollback also failed: {rollback_error}; start the slice to try the rollback again; rollback artifacts remain in `{}`",
                        rollback.manifest_path
                    ),
                }),
            }
        }
    }
}

pub(crate) fn recover_pending_local_docker_slice_backup_restore(
    record: &SliceRecord,
    options: &LocalDockerSliceOptions,
    transaction: &SliceBackupRestoreTransactionRecord,
) -> Result<LocalDockerSavedStateGeneration, DaemonError> {
    validate_local_docker_slice_backup(record, &transaction.rollback_backup)?;
    let rollback_options = options.clone().with_backup(&transaction.rollback_backup);
    super::run_local_docker_slice_action(
        record,
        crate::slice::LocalDockerSliceAction::RestoreState,
        None,
        None,
        None,
        &rollback_options,
    )?;
    // Recovery reuses the already verified rollback generation. Recapturing here
    // would quarantine legacy transactions forever under the capture preflight.
    recovered_rollback_generation(record, options, transaction)
}

pub(super) fn recovered_rollback_generation(
    record: &SliceRecord,
    options: &LocalDockerSliceOptions,
    transaction: &SliceBackupRestoreTransactionRecord,
) -> Result<LocalDockerSavedStateGeneration, DaemonError> {
    let rollback = &transaction.rollback_backup;
    let state_id = active_state_id(record);
    let directory = options.root.join("states").join(&state_id);
    std::fs::create_dir_all(&directory).map_err(|error| DaemonError::LocalTransport {
        operation: "slice.backup.restore",
        message: format!("failed to create recovered state directory: {error}"),
    })?;
    let manifest = directory.join("manifest.json");
    let now_ms = crate::session::unix_epoch_ms();
    let state = SliceSavedStateRecord {
        id: state_id,
        slice_name: record.name.clone(),
        source_slice_id: record.id.clone(),
        backend: record.backend.clone(),
        os: record.os.clone(),
        image_ref: rollback.image_ref.clone(),
        home_archive_path: rollback.home_archive_path.clone(),
        manifest_path: manifest.display().to_string(),
        created_at_ms: rollback.created_at_ms,
        updated_at_ms: now_ms,
        size_bytes: rollback.size_bytes,
        last_operation: Some("backup.restore.rolled_back".to_string()),
        last_operation_status: Some(crate::slice::SliceOperationStatus::Failed),
        last_error: Some("interrupted backup restore rolled back".to_string()),
    };
    write_state_manifest(&manifest, &state)?;
    Ok(LocalDockerSavedStateGeneration {
        state,
        replaced_state: None,
    })
}

pub(crate) fn cleanup_replaced_saved_state_generation(
    transaction: &SliceBackupRestoreTransactionRecord,
    generation: &LocalDockerSavedStateGeneration,
) {
    for replaced in [
        generation.replaced_state.as_ref(),
        transaction.previous_saved_state.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        if replaced.image_ref != generation.state.image_ref {
            remove_docker_image_best_effort(&replaced.image_ref);
        }
        if replaced.home_archive_path != generation.state.home_archive_path {
            remove_home_archive_generation_best_effort(
                "state",
                &replaced.id,
                Path::new(&replaced.home_archive_path),
            );
        }
    }
}

fn active_saved_state_manifest(
    record: &SliceRecord,
    options: &LocalDockerSliceOptions,
) -> Result<Option<SliceSavedStateRecord>, DaemonError> {
    let path = options
        .root
        .join("states")
        .join(active_state_id(record))
        .join("manifest.json");
    if !path.exists() {
        return Ok(None);
    }
    read_state_manifest(&path, "slice.backup.restore", "active saved state manifest").map(Some)
}

fn create_local_docker_slice_backup_inner(
    record: &SliceRecord,
    options: &LocalDockerSliceOptions,
    name: Option<&str>,
    quiesce: SliceSnapshotQuiesce,
) -> Result<SliceBackupRecord, DaemonError> {
    super::capture_preflight::require_verified_layout(record, "slice.backup.create")?;
    ensure_local_docker_state_target(record, "slice.backup.create")?;
    ensure_host_docker_ready()?;
    let backup_id = backup_id(record, name);
    let state_id = active_state_id(record);
    let image_ref = format!("chariox-slice-backup:{backup_id}");
    let backup_dir = options.root.join("backups").join(&backup_id);
    let manifest_path = backup_dir.join("manifest.json");
    std::fs::create_dir_all(&backup_dir).map_err(|error| DaemonError::LocalTransport {
        operation: "slice.backup.create",
        message: format!(
            "failed to create slice backup directory {}: {error}",
            backup_dir.display()
        ),
    })?;
    let created = disk_admission::with_slice_snapshot_disk_admission(|admission| {
        with_local_docker_slice_snapshot_quiesced(
            record,
            options,
            quiesce,
            "slice.backup.create",
            || {
                disk_admission::validate_slice_snapshot_disk_admission(record, options, admission)?;
                docker_commit_container(record, &image_ref, "slice.backup.create")?;
                let archive_result = archive_local_docker_home_volume(
                    record,
                    options,
                    &backup_dir.join("home.tar.zst"),
                    "backup",
                    &backup_id,
                    "slice.backup.create",
                );
                let (home_archive_path, size_bytes, home_archive_sha256) = match archive_result {
                    Ok(captured) => captured,
                    Err(error) => {
                        remove_docker_image_best_effort(&image_ref);
                        return Err(error);
                    }
                };
                let image_id = match docker_image_id(&image_ref, "slice.backup.create") {
                    Ok(image_id) => image_id,
                    Err(error) => {
                        remove_home_archive_generation_best_effort(
                            "backup",
                            &backup_id,
                            &home_archive_path,
                        );
                        remove_docker_image_best_effort(&image_ref);
                        return Err(error);
                    }
                };
                let now_ms = crate::session::unix_epoch_ms();
                let backup = SliceBackupRecord {
                    id: backup_id,
                    name: name
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .unwrap_or(&record.name)
                        .to_string(),
                    source_slice_id: record.id.clone(),
                    source_state_id: state_id,
                    image_ref: image_ref.clone(),
                    home_archive_path: home_archive_path.display().to_string(),
                    manifest_path: manifest_path.display().to_string(),
                    created_at_ms: now_ms,
                    size_bytes: Some(size_bytes),
                    home_archive_sha256: Some(home_archive_sha256),
                    image_id: Some(image_id),
                };
                if let Err(error) = write_state_manifest(&manifest_path, &backup) {
                    remove_home_archive_generation_best_effort(
                        "backup",
                        &backup.id,
                        &home_archive_path,
                    );
                    remove_docker_image_best_effort(&image_ref);
                    return Err(error);
                }
                Ok(backup)
            },
        )
    });
    if created.is_err() {
        // A failed capture leaves no half-made backup: the directory is only ever empty here, and
        // a restore rollback that failed would otherwise leave an empty `restore-rollback-*`.
        let _ = std::fs::remove_dir(&backup_dir);
    }
    created
}

pub fn remove_local_docker_saved_state(state: &SliceSavedStateRecord) -> Result<(), DaemonError> {
    let _ = docker_command()
        .args(["image", "rm", "-f", &state.image_ref])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .bounded_status();
    let manifest_path = PathBuf::from(&state.manifest_path);
    if let Some(dir) = manifest_path.parent() {
        if dir.exists() {
            std::fs::remove_dir_all(dir).map_err(|error| DaemonError::LocalTransport {
                operation: "slice.state.reset",
                message: format!(
                    "failed to remove slice saved state directory {}: {error}",
                    dir.display()
                ),
            })?;
        }
    }
    broker::remove_home_archive("state", &state.id).map_err(|error| {
        DaemonError::LocalTransport {
            operation: "slice.state.reset",
            message: format!("failed to remove managed home archive: {error}"),
        }
    })?;
    Ok(())
}

pub(crate) fn remove_local_docker_slice_backup_best_effort(backup: &SliceBackupRecord) {
    remove_docker_image_best_effort(&backup.image_ref);
    let manifest_path = PathBuf::from(&backup.manifest_path);
    if let Some(dir) = manifest_path.parent() {
        if let Err(error) = std::fs::remove_dir_all(dir) {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(
                    backup_id = %backup.id,
                    directory = %dir.display(),
                    %error,
                    "failed to remove temporary slice rollback manifest"
                );
            }
        }
    }
    if let Err(error) = broker::remove_home_archive("backup", &backup.id) {
        tracing::warn!(
            backup_id = %backup.id,
            %error,
            "failed to remove temporary managed slice rollback archive"
        );
    }
}

pub fn set_local_docker_default_saved_state(
    state: &SliceSavedStateRecord,
    options: &LocalDockerSliceOptions,
) -> Result<(), DaemonError> {
    let default_ref = LocalDockerDefaultSavedStateRef {
        backend: state.backend.clone(),
        os: state.os.clone(),
        state_id: state.id.clone(),
        manifest_path: state.manifest_path.clone(),
        updated_at_ms: crate::session::unix_epoch_ms(),
    };
    let path = default_saved_state_path(options, &state.backend, &state.os);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| DaemonError::LocalTransport {
            operation: "slice.state.default.set",
            message: format!(
                "failed to create slice default directory {}: {error}",
                parent.display()
            ),
        })?;
    }
    write_state_manifest(&path, &default_ref).map(|_| ())
}

pub fn default_local_docker_saved_state(
    options: &LocalDockerSliceOptions,
    backend: SliceBackendKind,
    os: &str,
) -> Result<Option<SliceSavedStateRecord>, DaemonError> {
    let path = default_saved_state_path(options, &backend, os);
    if !path.exists() {
        return Ok(None);
    }
    let default_ref: LocalDockerDefaultSavedStateRef = read_state_manifest(
        &path,
        "slice.state.default.get",
        "default saved state reference",
    )?;
    if default_ref.backend != backend || default_ref.os != os {
        return Err(DaemonError::LocalTransport {
            operation: "slice.state.default.get",
            message: format!(
                "default saved state {} targets {:?}/{} but requested {:?}/{}",
                path.display(),
                default_ref.backend,
                default_ref.os,
                backend,
                os
            ),
        });
    }
    let manifest_path = PathBuf::from(&default_ref.manifest_path);
    if !manifest_path.exists() {
        return Err(DaemonError::LocalTransport {
            operation: "slice.state.default.get",
            message: format!(
                "default saved state `{}` manifest is missing at {}; create with --clean or save another default state",
                default_ref.state_id,
                manifest_path.display()
            ),
        });
    }
    let state: SliceSavedStateRecord = read_state_manifest(
        &manifest_path,
        "slice.state.default.get",
        "saved state manifest",
    )?;
    Ok(Some(state))
}

fn ensure_local_docker_state_target(
    record: &SliceRecord,
    operation: &'static str,
) -> Result<(), DaemonError> {
    if record.backend != SliceBackendKind::LocalDocker {
        return Err(DaemonError::LocalTransport {
            operation,
            message: format!("slice `{}` is not a local Docker slice", record.name),
        });
    }
    if record.os != "linux" {
        return Err(DaemonError::LocalTransport {
            operation,
            message: format!(
                "local Docker saved state only supports linux slices, got `{}`",
                record.os
            ),
        });
    }
    if !container_exists_by_name(&local_docker_container_name(record)) {
        return Err(DaemonError::LocalTransport {
            operation,
            message: format!(
                "slice container `{}` does not exist; start the slice before saving state",
                local_docker_container_name(record)
            ),
        });
    }
    Ok(())
}

fn container_exists_by_name(container_name: &str) -> bool {
    docker_command()
        .args(["container", "inspect", container_name])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .bounded_status()
        .is_ok_and(|status| status.success())
}

fn stop_local_docker_container_if_running(record: &SliceRecord) -> Result<(), DaemonError> {
    if !local_docker_container_is_running(record) {
        return Ok(());
    }
    let container = local_docker_container_name(record);
    run_local_docker_slice_screen(record, "stop", "slice.state.stop_desktop")?;
    let status = docker_command()
        .args(["stop", &container])
        .bounded_status()
        .map_err(|error| DaemonError::LocalTransport {
            operation: "slice.state.stop",
            message: format!("failed to stop slice container `{container}`: {error}"),
        })?;
    if status.success() {
        Ok(())
    } else {
        Err(DaemonError::LocalTransport {
            operation: "slice.state.stop",
            message: format!("docker stop `{container}` failed with status {status}"),
        })
    }
}

fn with_local_docker_slice_snapshot_quiesced<T>(
    record: &SliceRecord,
    options: &LocalDockerSliceOptions,
    quiesce: SliceSnapshotQuiesce,
    operation: &'static str,
    snapshot: impl FnOnce() -> Result<T, DaemonError>,
) -> Result<T, DaemonError> {
    super::snapshot_pause::recover(record, options)?;
    match quiesce {
        SliceSnapshotQuiesce::Container => {
            stop_local_docker_container_if_running(record)?;
            super::snapshot_pause::begin(record, options, false)?;
        }
        SliceSnapshotQuiesce::Desktop => {
            stop_local_docker_slice_desktop_for_snapshot(record, options)?
        }
    }
    let result = snapshot();
    let resume_result = super::snapshot_pause::recover(record, options);
    match (result, resume_result) {
        (Ok(value), Ok(())) => Ok(value),
        (Ok(_), Err(error)) => Err(error),
        (Err(error), Ok(())) => Err(error),
        (Err(error), Err(resume_error)) => {
            tracing::warn!(
                operation,
                resume_error = %resume_error,
                "failed to resume slice desktop after snapshot error"
            );
            Err(error)
        }
    }
}

fn stop_local_docker_slice_desktop_for_snapshot(
    record: &SliceRecord,
    options: &LocalDockerSliceOptions,
) -> Result<(), DaemonError> {
    if !local_docker_container_is_running(record) {
        return super::snapshot_pause::begin(record, options, false);
    }
    // Publish the resume obligation durably before stopping the desktop or
    // freezing the worker. Startup can finish it even after SIGKILL here.
    super::snapshot_pause::begin(record, options, true)?;
    let paused = (|| {
        run_local_docker_slice_screen(record, "stop", "slice.screen.stop_for_snapshot")?;
        let container = local_docker_container_name(record);
        let status = docker_command()
            .args(["pause", &container])
            .bounded_status()
            .map_err(|error| DaemonError::LocalTransport {
                operation: "slice.state.pause_for_snapshot",
                message: format!("failed to pause slice container `{container}`: {error}"),
            })?;
        if !status.success() {
            return Err(DaemonError::LocalTransport {
                operation: "slice.state.pause_for_snapshot",
                message: format!("docker pause `{container}` failed with status {status}"),
            });
        }
        Ok(())
    })();
    if let Err(error) = paused {
        // Also repair ordinary command failures. A failed repair retains the
        // durable obligation for startup or a subsequent explicit recovery.
        let _ = super::snapshot_pause::recover(record, options);
        return Err(error);
    }
    Ok(())
}

fn docker_commit_container(
    record: &SliceRecord,
    image_ref: &str,
    operation: &'static str,
) -> Result<(), DaemonError> {
    super::capture_preflight::require_verified_layout(record, operation)?;
    let container = local_docker_container_name(record);
    // Saved images stay below Docker's layer limit across restore/clone and save cycles.
    super::capture_depth::commit_container_bounded(&container, image_ref, operation)
}

fn archive_local_docker_home_volume(
    record: &SliceRecord,
    options: &LocalDockerSliceOptions,
    archive_path: &Path,
    archive_scope: &str,
    archive_id: &str,
    operation: &'static str,
) -> Result<(PathBuf, u64, String), DaemonError> {
    super::capture_preflight::require_verified_layout(record, operation)?;
    let volume = format!("{}-home", local_docker_container_name(record));
    let helper = format!(
        "{}-home-archive-{}",
        local_docker_container_name(record),
        rand::random::<u64>()
    );
    super::snapshot_pause::create_helper(record, options, &helper)?;
    let result = archive_local_docker_home_volume_with_helper(
        &helper,
        &volume,
        archive_path,
        archive_scope,
        archive_id,
        operation,
    );
    let _ = docker_command()
        .args(["rm", "-f", &helper])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .bounded_status();
    let (archive_path, size, sha256) = result?;
    if size > 0 {
        Ok((archive_path, size, sha256))
    } else {
        Err(DaemonError::LocalTransport {
            operation,
            message: format!(
                "home volume archive `{}` was not created or is empty",
                archive_path.display()
            ),
        })
    }
}

fn archive_local_docker_home_volume_with_helper(
    helper: &str,
    _volume: &str,
    archive_path: &Path,
    archive_scope: &str,
    archive_id: &str,
    operation: &'static str,
) -> Result<(PathBuf, u64, String), DaemonError> {
    let status = docker_command()
        .args(["start", helper])
        .bounded_status()
        .map_err(|error| DaemonError::LocalTransport {
            operation,
            message: format!("failed to start home archive helper `{helper}`: {error}"),
        })?;
    if !status.success() {
        return Err(DaemonError::LocalTransport {
            operation,
            message: format!("docker start home archive helper `{helper}` failed with {status}"),
        });
    }
    // A configured broker owns protected home capture; never fall back to an
    // unprotected in-container archive.
    if broker::configured() {
        return broker::capture_home_archive(helper, archive_scope, archive_id)
            .map_err(|_| DaemonError::LocalTransport {
                operation,
                message: "protected slice home capture failed; existing saved state is preserved"
                    .to_string(),
            })?
            .ok_or_else(|| DaemonError::LocalTransport {
                operation,
                message: "protected slice home capture is unavailable".to_string(),
            });
    }
    super::home_archive_capture::capture(helper, archive_path, operation)
}

fn file_sha256(path: &Path, operation: &'static str) -> Result<(u64, String), DaemonError> {
    super::home_archive_verify::digest(path, operation)
}

pub(super) fn valid_sha256_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn valid_docker_image_id(value: &str) -> bool {
    value
        .strip_prefix("sha256:")
        .is_some_and(valid_sha256_digest)
}

fn docker_image_id(image_ref: &str, operation: &'static str) -> Result<String, DaemonError> {
    let output = docker_command()
        .args(["image", "inspect", "--format", "{{.Id}}", image_ref])
        .bounded_output()
        .map_err(|error| DaemonError::LocalTransport {
            operation,
            message: format!("failed to inspect slice image `{image_ref}`: {error}"),
        })?;
    let image_id = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if !output.status.success() || !image_id.starts_with("sha256:") {
        return Err(DaemonError::LocalTransport {
            operation,
            message: format!("slice image `{image_ref}` is missing or has an invalid id"),
        });
    }
    Ok(image_id)
}

fn active_state_id(record: &SliceRecord) -> String {
    sanitize_state_component(&record.name)
}

fn active_state_image_ref(state_id: &str) -> String {
    format!(
        "chariox-slice-state:{state_id}-{:016x}",
        rand::random::<u64>()
    )
}

pub(super) fn active_state_home_archive_path(state_dir: &Path) -> PathBuf {
    state_dir.join(format!("home-{:016x}.tar.zst", rand::random::<u64>()))
}

fn backup_id(record: &SliceRecord, name: Option<&str>) -> String {
    let label = name
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(&record.name);
    format!(
        "{}-{}-{:016x}",
        sanitize_state_component(label),
        crate::session::unix_epoch_ms(),
        rand::random::<u64>()
    )
}

fn sanitize_state_component(value: &str) -> String {
    let sanitized = value
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '-'
            }
        })
        .collect::<String>();
    if sanitized.is_empty() {
        "slice".to_string()
    } else {
        sanitized
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ManifestPublication {
    Durable,
    PublishedDurabilityUncertain { message: String },
}

pub(super) fn write_state_manifest<T: serde::Serialize>(
    path: &Path,
    value: &T,
) -> Result<ManifestPublication, DaemonError> {
    write_state_manifest_with(path, value, sync_manifest_parent)
}

pub(super) fn write_state_manifest_with<T, F>(
    path: &Path,
    value: &T,
    sync_parent: F,
) -> Result<ManifestPublication, DaemonError>
where
    T: serde::Serialize,
    F: FnOnce(&Path) -> std::io::Result<()>,
{
    let payload =
        serde_json::to_vec_pretty(value).map_err(|error| DaemonError::LocalTransport {
            operation: "slice.state.manifest",
            message: format!("failed to encode saved state manifest: {error}"),
        })?;
    let parent = path.parent().ok_or_else(|| DaemonError::LocalTransport {
        operation: "slice.state.manifest",
        message: format!("saved state manifest {} has no parent", path.display()),
    })?;
    let temporary = parent.join(format!(
        ".{}.tmp-{}-{:016x}",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("manifest"),
        std::process::id(),
        rand::random::<u64>()
    ));
    let result = (|| -> std::io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        file.write_all(&payload)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, path)?;
        Ok(())
    })();
    if let Err(error) = result {
        let _ = std::fs::remove_file(&temporary);
        return Err(DaemonError::LocalTransport {
            operation: "slice.state.manifest",
            message: format!(
                "failed to atomically write saved state manifest {}: {error}",
                path.display()
            ),
        });
    }
    if let Err(error) = sync_parent(parent) {
        tracing::warn!(
            manifest = %path.display(),
            message = %error,
            "saved state manifest was published but parent directory durability is uncertain"
        );
        return Ok(ManifestPublication::PublishedDurabilityUncertain {
            message: error.to_string(),
        });
    }
    Ok(ManifestPublication::Durable)
}

fn sync_manifest_parent(parent: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::fs::File::open(parent)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = parent;
        Ok(())
    }
}

pub(super) fn publish_saved_state_generation_with<F>(
    manifest_path: &Path,
    state: &SliceSavedStateRecord,
    previous_state: Option<&SliceSavedStateRecord>,
    publish_manifest: F,
) -> Result<(), DaemonError>
where
    F: FnOnce(&Path, &SliceSavedStateRecord) -> Result<ManifestPublication, DaemonError>,
{
    match publish_manifest(manifest_path, state) {
        Err(error) => {
            remove_home_archive_generation_best_effort(
                "state",
                &state.id,
                Path::new(&state.home_archive_path),
            );
            remove_docker_image_best_effort(&state.image_ref);
            return Err(error);
        }
        Ok(ManifestPublication::PublishedDurabilityUncertain { message }) => {
            tracing::warn!(
                manifest = %manifest_path.display(),
                %message,
                "retaining both saved state generations after uncertain manifest durability"
            );
            return Ok(());
        }
        Ok(ManifestPublication::Durable) => {}
    }
    if let Some(previous) = previous_state {
        if previous.home_archive_path != state.home_archive_path {
            remove_home_archive_generation_best_effort(
                "state",
                &previous.id,
                Path::new(&previous.home_archive_path),
            );
        }
        if previous.image_ref != state.image_ref {
            remove_docker_image_best_effort(&previous.image_ref);
        }
    }
    Ok(())
}

fn remove_home_archive_generation_best_effort(scope: &str, id: &str, path: &Path) {
    match broker::remove_home_archive_path(scope, id, path) {
        Ok(true) => return,
        Ok(false) => {}
        Err(error) => {
            tracing::warn!(
                scope,
                id,
                archive = %path.display(),
                %error,
                "failed to remove obsolete managed home archive generation"
            );
            return;
        }
    }
    if let Err(error) = std::fs::remove_file(path) {
        if error.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(
                scope,
                id,
                archive = %path.display(),
                %error,
                "failed to remove obsolete local home archive generation"
            );
        }
    }
}

fn remove_docker_image_best_effort(image_ref: &str) {
    let _ = docker_command()
        .args(["image", "rm", "-f", image_ref])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .bounded_status();
}

pub(super) fn read_state_manifest<T: serde::de::DeserializeOwned>(
    path: &Path,
    operation: &'static str,
    label: &str,
) -> Result<T, DaemonError> {
    let payload = std::fs::read(path).map_err(|error| DaemonError::LocalTransport {
        operation,
        message: format!("failed to read {label} {}: {error}", path.display()),
    })?;
    serde_json::from_slice(&payload).map_err(|error| DaemonError::LocalTransport {
        operation,
        message: format!("failed to decode {label} {}: {error}", path.display()),
    })
}

fn default_saved_state_path(
    options: &LocalDockerSliceOptions,
    backend: &SliceBackendKind,
    os: &str,
) -> PathBuf {
    let backend = match backend {
        SliceBackendKind::LocalDocker => "local_docker",
        SliceBackendKind::SshDocker => "ssh_docker",
    };
    options
        .root
        .join("defaults")
        .join(format!("{}-{}.json", backend, sanitize_state_component(os)))
}

#[cfg(all(test, unix))]
#[path = "home_archive_capture_tests.rs"]
mod home_archive_capture_tests;
