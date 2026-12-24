//! Brings a slice back to its state before a backup restore that neither
//! finished nor could be rolled back at once.

use super::{
    LocalDockerSliceOptions, SliceBackupRestoreResolution, SliceBackupRestoreTransactionRecord,
    SliceOperationStatus, SliceStatus, SliceStore,
};
use crate::durable_state::DurableKernelStateStore;
use crate::error::DaemonError;

/// Rolls one pending restore back. `Some` is the reason, for the person, why
/// the slice still waits: its durable intent and rollback artifacts are kept.
/// `Err` is a failure of the durable store itself.
pub(crate) fn roll_back_pending_backup_restore(
    slices: &SliceStore,
    durable_state: &DurableKernelStateStore,
    options: &LocalDockerSliceOptions,
    transaction: &SliceBackupRestoreTransactionRecord,
) -> Result<Option<String>, DaemonError> {
    let slice = slices.resolve(&transaction.source_slice_id)?;
    let recovery = super::recover_local_docker_snapshot_pause(&slice, options).and_then(|()| {
        super::recover_pending_local_docker_slice_backup_restore(&slice, options, transaction)
    });
    let generation = match recovery {
        Ok(generation) => generation,
        Err(error) => {
            let reason = format!(
                "a backup restore did not finish and its rollback is pending; check Docker, the archive and the slice's ports, then start the slice to try the rollback again. Cause: {error}"
            );
            let now_ms = crate::session::unix_epoch_ms();
            slices.set_status(&slice.id, SliceStatus::Unhealthy, now_ms)?;
            let slice = slices.set_operation_diagnostics(
                &slice.id,
                "slice.backup.restore",
                SliceOperationStatus::Failed,
                Some(&reason),
                now_ms,
            )?;
            durable_state.append_event(
                "slice.updated",
                Some(slice.id.clone()),
                serde_json::json!({ "slice": &slice }),
            )?;
            crate::logging::warn_with_fields(
                "slice.backup.restore",
                "slice rollback remains pending",
                serde_json::json!({
                    "transaction_id": transaction.id,
                    "slice_id": slice.id,
                    "error": slice.last_error,
                }),
            );
            return Ok(Some(reason));
        }
    };
    durable_state.with_projection_transition_lock(|| {
        slices.resolve_backup_restore_transactionally(
            &transaction.id,
            &transaction.source_slice_id,
            generation.state.clone(),
            crate::session::unix_epoch_ms(),
            SliceBackupRestoreResolution::RolledBack,
            Some("interrupted backup restore rolled back".to_string()),
            |slice, state, acknowledgement| {
                durable_state
                    .append_event(
                        "slice.backup.restore.rolled_back",
                        Some(transaction.id.clone()),
                        serde_json::json!({
                            "transaction_id": &transaction.id,
                            "slice": slice,
                            "state": state,
                            "acknowledgement": acknowledgement,
                        }),
                    )
                    .map(|_| ())
            },
        )
    })?;
    // The slice now references the existing rollback artifacts: retain them
    // and prior generations rather than deleting live state. Acknowledgement
    // reconciliation releases an unreferenced rollback.
    if generation.state.image_ref != transaction.rollback_backup.image_ref
        || generation.state.home_archive_path != transaction.rollback_backup.home_archive_path
    {
        super::cleanup_replaced_saved_state_generation(transaction, &generation);
    }
    crate::logging::warn_with_fields(
        "slice.backup.restore",
        "rolled back an interrupted slice backup restore",
        serde_json::json!({
            "transaction_id": transaction.id,
            "slice_id": transaction.source_slice_id,
        }),
    );
    Ok(None)
}
