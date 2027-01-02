// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use crate::durable_state::DurableKernelStateStore;
use crate::error::DaemonError;

use super::{
    cleanup_replaced_saved_state_generation, recover_local_docker_snapshot_pause,
    recover_pending_local_docker_slice_backup_restore, LocalDockerSliceOptions,
    SliceBackupRestoreResolution, SliceBackupRestoreTransactionRecord, SliceOperationStatus,
    SliceStatus, SliceStore,
};

/// Rolls back one pending backup restore for both kernel startup and in-kernel
/// retries. Durable-store errors propagate; a backend failure keeps the pending
/// transaction and returns the diagnostic text for the caller.
pub fn roll_back_pending_backup_restore(
    slices: &SliceStore,
    durable_state: &DurableKernelStateStore,
    options: &LocalDockerSliceOptions,
    transaction: &SliceBackupRestoreTransactionRecord,
) -> Result<Option<String>, DaemonError> {
    let Some(_in_flight) = slices.try_begin_backup_restore_rollback(&transaction.source_slice_id)
    else {
        return Ok(Some(
            "This slice is still finishing an earlier restore rollback. Try again in a moment."
                .to_string(),
        ));
    };
    if !slices
        .list_pending_backup_restores()
        .iter()
        .any(|pending| pending.id == transaction.id)
    {
        return Ok(None);
    }
    let slice = slices.resolve(&transaction.source_slice_id)?;
    let recovery = recover_local_docker_snapshot_pause(&slice, options).and_then(|()| {
        recover_pending_local_docker_slice_backup_restore(&slice, options, transaction)
    });
    let generation = match recovery {
        Ok(generation) => generation,
        Err(error) => {
            // Keep the durable intent and rollback artifacts. The pending
            // transaction blocks this slice's operations, not other Rooms.
            let now_ms = crate::session::unix_epoch_ms();
            let message = format!(
                "interrupted backup restore rollback is pending; clear what blocks the slice (such as a taken port, archive, or Docker error), then start the slice to try the rollback again. Cause: {error}"
            );
            let slice =
                durable_state.with_projection_transition_lock(|| -> Result<_, DaemonError> {
                    slices.set_status(&slice.id, SliceStatus::Unhealthy, now_ms)?;
                    let slice = slices.set_operation_diagnostics(
                        &slice.id,
                        "slice.backup.restore",
                        SliceOperationStatus::Failed,
                        Some(&message),
                        now_ms,
                    )?;
                    // Durable-store errors remain fatal; only backend recovery failures
                    // are isolated to their slice.
                    durable_state.append_event(
                        "slice.updated",
                        Some(slice.id.clone()),
                        serde_json::json!({ "slice": &slice }),
                    )?;
                    Ok(slice)
                })?;
            crate::logging::warn_with_fields(
                "slice.backup.restore",
                "slice rollback remains pending",
                serde_json::json!({
                    "transaction_id": transaction.id,
                    "slice_id": slice.id,
                    "error": slice.last_error,
                }),
            );
            return Ok(Some(message));
        }
    };
    let state = generation.state.clone();
    durable_state.with_projection_transition_lock(|| {
        slices.resolve_backup_restore_transactionally(
            &transaction.id,
            &transaction.source_slice_id,
            state,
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
    // Recovery now references the existing rollback artifacts: retain them and
    // prior generations rather than deleting live state. Acknowledgement
    // reconciliation releases an unreferenced rollback.
    if generation.state.image_ref != transaction.rollback_backup.image_ref
        || generation.state.home_archive_path != transaction.rollback_backup.home_archive_path
    {
        cleanup_replaced_saved_state_generation(transaction, &generation);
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
