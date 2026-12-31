// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::sync::Arc;
use tokio::sync::RwLock;
use tokio::time::{sleep, timeout, Duration, Instant};

use crate::error::DaemonError;
use crate::local::{
    CreateSliceBackupRequest, CreateSliceRequest, GetSliceLogsRequest, ListSliceAuditRequest,
    ListSlicesRequest, LocalDaemonResponse, RestoreSliceBackupRequest, SliceRefRequest,
    SliceStateResetRequest, SliceStateSaveMode, SliceStateSaveRequest, SliceStateSaveScope,
    SliceStateStatusRequest,
};
use crate::runtime::projection::DaemonConfigProjectionStore;
use crate::runtime::state::KernelRuntimeState;
use crate::transport::relay_client::RelayClientState;

use super::display_endpoint::revoke_display_tunnels_for_slice;
use super::provider_auth::{
    install_owner_provider_accounts_on_local_docker_slice, merge_detected_provider_auth,
};
use super::worker_discovery::{
    discover_started_slice_worker, provision_and_prepare_worker_discovery,
};
use crate::runtime::cloud_api_client::{
    issue_cloud_slice_recovery_token, issue_cloud_slice_runtime_token,
};
use crate::runtime::cloud_relay_connection_executor::ensure_cloud_relay_connection;
use crate::runtime::cloud_relay_control::relay_token_expiry_ms;

const HOSTED_SLICE_RELAY_RECONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const HOSTED_SLICE_RELAY_RECONNECT_POLL_INTERVAL: Duration = Duration::from_millis(50);
const HOSTED_SLICE_RELAY_RECONNECT_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SliceStartMode {
    RestoreSavedState,
    RecoverExistingContainer,
}

pub(super) async fn execute_list_slices_request(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    _request: ListSlicesRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let existing = runtime_state.list_slices();
    if existing.is_empty() && crate::slice::local_docker_slices_unavailable() {
        return Err(DaemonError::MachineRequest {
            code: "slice_service_missing".to_string(),
            message: "This machine cannot run slices: its Chariox release has no slice service. Create the slice on a machine that runs slices.".to_string(),
        });
    }
    let candidates = existing
        .into_iter()
        .filter(|slice| {
            slice.backend == crate::slice::SliceBackendKind::LocalDocker
                && slice.status == crate::slice::SliceStatus::Running
        })
        .collect::<Vec<_>>();
    let detected = runtime_state
        .inspect_running_slice_provider_auth(candidates)
        .await?;
    for (slice, provider_auth) in detected {
        let merged = merge_detected_provider_auth(slice.provider_auth.clone(), provider_auth);
        if merged != slice.provider_auth {
            runtime_state.set_slice_provider_auth(&slice.id, merged)?;
        }
    }
    let slices = runtime_state.list_slices();
    let starts = slice_starts(config_projection, &slices).await?;
    Ok(LocalDaemonResponse::SlicesListed { slices, starts })
}

async fn slice_starts(
    config_projection: &DaemonConfigProjectionStore,
    slices: &[crate::slice::SliceRecord],
) -> Result<Vec<crate::slice::SliceStartProgress>, DaemonError> {
    let starting: Vec<_> = slices
        .iter()
        .filter(|slice| slice.status == crate::slice::SliceStatus::Starting)
        .cloned()
        .collect();
    if starting.is_empty() {
        return Ok(Vec::new());
    }
    let options = crate::slice::LocalDockerSliceOptions::from_config(&config_projection.snapshot());
    tokio::task::spawn_blocking(move || {
        let now_ms = crate::session::unix_epoch_ms();
        starting
            .iter()
            .filter_map(|slice| crate::slice::slice_start_progress(slice, &options.root, now_ms))
            .collect()
    })
    .await
    .map_err(|error| DaemonError::LocalTransport {
        operation: "slice.list",
        message: format!("reading the progress of starting slices failed: {error}"),
    })
}

pub(super) async fn execute_create_slice_request(
    runtime_state: &KernelRuntimeState,
    request: CreateSliceRequest,
    delete_when_unused: bool,
) -> Result<LocalDaemonResponse, DaemonError> {
    let slice = runtime_state
        .create_slice_with_agent_lifetime(request, delete_when_unused)
        .await?;
    Ok(LocalDaemonResponse::SliceCreated { slice })
}

pub(super) async fn execute_get_slice_request(
    runtime_state: &KernelRuntimeState,
    request: SliceRefRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let slice = runtime_state.resolve_slice(&request.slice_ref)?;
    Ok(LocalDaemonResponse::Slice { slice })
}

pub(super) async fn execute_get_slice_logs_request(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    request: GetSliceLogsRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let slice = runtime_state.resolve_slice(&request.slice_ref)?;
    let docker_options =
        crate::slice::LocalDockerSliceOptions::from_config(&config_projection.snapshot());
    let task_slice = slice.clone();
    let tail_lines = request.tail_lines;
    let entries = tokio::task::spawn_blocking(move || {
        crate::slice::collect_local_docker_slice_logs(&task_slice, &docker_options, tail_lines)
    })
    .await
    .map_err(|error| DaemonError::LocalTransport {
        operation: "slice.logs",
        message: format!("slice log collection task failed: {error}"),
    })??;
    Ok(LocalDaemonResponse::SliceLogs { slice, entries })
}

pub(super) async fn execute_list_slice_audit_request(
    runtime_state: &KernelRuntimeState,
    request: ListSliceAuditRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let events = runtime_state.list_slice_audit_events(&request.slice_ref, request.limit)?;
    Ok(LocalDaemonResponse::SliceAuditListed { events })
}

pub(super) async fn execute_save_slice_state_request(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    relay_state: Option<Arc<RwLock<RelayClientState>>>,
    owner_user_id: &str,
    request: SliceStateSaveRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let slice = runtime_state.resolve_slice(&request.slice_ref)?;
    crate::slice::require_supported_slice_capture_layout(&slice, "slice.state.save")?;
    let operation_guard =
        runtime_state.begin_slice_operation(&request.slice_ref, "slice.state.save")?;
    runtime_state.record_slice_audit_event(&slice, "state.save", "accepted", None, None)?;
    let slice = runtime_state
        .reconcile_slice_agent_attachments(&slice)
        .await?;
    if !matches!(
        slice.status,
        crate::slice::SliceStatus::Running | crate::slice::SliceStatus::Stopped
    ) {
        let error = DaemonError::LocalTransport {
            operation: "slice.state.save",
            message: format!(
                "slice `{}` cannot save state while its status is {:?}",
                slice.name, slice.status
            ),
        };
        let _ = runtime_state.mark_slice_state_save_failed(&request.slice_ref, &error);
        let _ = runtime_state.record_slice_audit_event(
            &slice,
            "state.save",
            "failed",
            None,
            Some(&error.to_string()),
        );
        return Err(error);
    }
    let mode = match (request.mode, slice.agent_ids.is_empty()) {
        (Some(mode), _) => mode,
        (None, true) => SliceStateSaveMode::Shutdown,
        (None, false) => {
            let error = DaemonError::LocalTransport {
                operation: "slice.state.save",
                message: "slice save-state requires --restart-agents or --shutdown when agents are attached".to_string(),
            };
            let _ = runtime_state.mark_slice_state_save_failed(&request.slice_ref, &error);
            let _ = runtime_state.record_slice_audit_event(
                &slice,
                "state.save",
                "failed",
                None,
                Some(&error.to_string()),
            );
            return Err(error);
        }
    };
    let relaunch_manifests =
        match runtime_state.slice_agent_relaunch_manifests(&slice, "slice.state.save") {
            Ok(manifests) => manifests,
            Err(error) => {
                if !is_slice_save_busy_admission_error(&error) {
                    let _ = runtime_state.mark_slice_state_save_failed(&request.slice_ref, &error);
                }
                let _ = runtime_state.record_slice_audit_event(
                    &slice,
                    "state.save",
                    "failed",
                    None,
                    Some(&error.to_string()),
                );
                return Err(error);
            }
        };
    if let Err(error) = runtime_state
        .park_slice_agent_provider_runs(&relaunch_manifests)
        .await
    {
        let _ = runtime_state.mark_slice_state_save_failed(&request.slice_ref, &error);
        let _ = runtime_state.record_slice_audit_event(
            &slice,
            "state.save",
            "failed",
            None,
            Some(&error.to_string()),
        );
        return Err(error);
    }
    let stopping_slice = runtime_state.mark_slice_stopping(&request.slice_ref)?;
    let docker_options =
        crate::slice::LocalDockerSliceOptions::from_config(&config_projection.snapshot());
    let save_docker_options = docker_options.clone();
    let task_slice = stopping_slice.clone();
    let save_result = match tokio::task::spawn_blocking(move || {
        crate::slice::save_local_docker_slice_state(&task_slice, &save_docker_options)
    })
    .await
    {
        Ok(result) => result,
        Err(error) => Err(DaemonError::LocalTransport {
            operation: "slice.state.save",
            message: format!("slice state save task failed: {error}"),
        }),
    };
    let state = match save_result {
        Ok(state) => state,
        Err(save_error) => {
            let error = if slice.status == crate::slice::SliceStatus::Running {
                match execute_start_slice_request_with_relaunch_manifests(
                    runtime_state,
                    config_projection,
                    relay_state,
                    owner_user_id,
                    SliceRefRequest {
                        slice_ref: slice.id.clone(),
                        interactive: false,
                    },
                    Some(relaunch_manifests),
                    SliceStartMode::RecoverExistingContainer,
                    false,
                    operation_guard,
                )
                .await
                {
                    Ok(_) => save_error,
                    Err(recovery_error) => DaemonError::LocalTransport {
                        operation: "slice.state.save",
                        message: format!(
                            "state capture failed and the existing slice could not be recovered: {save_error}; recovery failed: {recovery_error}"
                        ),
                    },
                }
            } else {
                let _ = runtime_state.mark_slice_stopped(&slice.id);
                save_error
            };
            let _ = runtime_state.mark_slice_state_save_failed(&request.slice_ref, &error);
            let _ = runtime_state.record_slice_audit_event(
                &slice,
                "state.save",
                "failed",
                None,
                Some(&error.to_string()),
            );
            return Err(error);
        }
    };
    let stopped_slice = runtime_state.mark_slice_stopped(&request.slice_ref)?;
    runtime_state
        .stop_slice_private_relay_home_connection(&stopped_slice.id)
        .await;
    let saved_slice = runtime_state.save_slice_state_record(&request.slice_ref, state.clone())?;
    if request.scope == Some(SliceStateSaveScope::FutureSlices) {
        crate::slice::set_local_docker_default_saved_state(&state, &docker_options)?;
    }
    runtime_state.record_slice_audit_event(&saved_slice, "state.save", "completed", None, None)?;
    if mode == SliceStateSaveMode::RestartAgents {
        let started = execute_start_slice_request_with_relaunch_manifests(
            runtime_state,
            config_projection,
            relay_state,
            owner_user_id,
            SliceRefRequest {
                slice_ref: saved_slice.id.clone(),
                interactive: false,
            },
            Some(relaunch_manifests),
            SliceStartMode::RestoreSavedState,
            false,
            operation_guard,
        )
        .await?;
        let LocalDaemonResponse::SliceStarted {
            slice: started_slice,
        } = started
        else {
            return Err(DaemonError::LocalTransport {
                operation: "slice.state.save",
                message: "slice restart returned an unexpected response".to_string(),
            });
        };
        Ok(LocalDaemonResponse::SliceStateSaved {
            slice: started_slice,
            state,
        })
    } else {
        Ok(LocalDaemonResponse::SliceStateSaved {
            slice: saved_slice,
            state,
        })
    }
}

fn is_slice_save_busy_admission_error(error: &DaemonError) -> bool {
    matches!(
        error,
        DaemonError::LocalTransport {
            operation: "slice.state.save",
            message,
        } if message.starts_with("cannot save slice while agents are running;")
    )
}

pub(super) async fn execute_get_slice_state_status_request(
    runtime_state: &KernelRuntimeState,
    request: SliceStateStatusRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let slice = runtime_state.resolve_slice(&request.slice_ref)?;
    let state = runtime_state.active_saved_state_for_slice(&request.slice_ref)?;
    Ok(LocalDaemonResponse::SliceStateStatus { slice, state })
}

pub(super) async fn execute_reset_slice_state_request(
    runtime_state: &KernelRuntimeState,
    _config_projection: &DaemonConfigProjectionStore,
    request: SliceStateResetRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let _operation =
        runtime_state.begin_slice_operation(&request.slice_ref, "slice.state.reset")?;
    let slice = runtime_state.resolve_slice(&request.slice_ref)?;
    runtime_state.record_slice_audit_event(&slice, "state.reset", "accepted", None, None)?;
    if let Err(error) = ensure_slice_has_no_active_agents(&slice, "slice.state.reset") {
        let _ = runtime_state.record_slice_audit_event(
            &slice,
            "state.reset",
            "failed",
            None,
            Some(&error.to_string()),
        );
        return Err(error);
    }
    let (slice, removed_state) = runtime_state.reset_slice_state_record(&request.slice_ref)?;
    if let Some(state) = &removed_state {
        let state = state.clone();
        tokio::task::spawn_blocking(move || crate::slice::remove_local_docker_saved_state(&state))
            .await
            .map_err(|error| DaemonError::LocalTransport {
                operation: "slice.state.reset",
                message: format!("slice state reset cleanup task failed: {error}"),
            })??;
    }
    runtime_state.record_slice_audit_event(&slice, "state.reset", "completed", None, None)?;
    Ok(LocalDaemonResponse::SliceStateReset {
        slice,
        removed_state,
    })
}

pub(super) async fn execute_create_slice_backup_request(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    request: CreateSliceBackupRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let slice = runtime_state.resolve_slice(&request.slice_ref)?;
    crate::slice::require_supported_slice_capture_layout(&slice, "slice.backup.create")?;
    let _operation =
        runtime_state.begin_slice_operation(&request.slice_ref, "slice.backup.create")?;
    runtime_state.record_slice_audit_event(&slice, "backup.create", "accepted", None, None)?;
    if let Err(error) = ensure_slice_has_no_active_agents(&slice, "slice.backup.create") {
        let _ = runtime_state.record_slice_audit_event(
            &slice,
            "backup.create",
            "failed",
            None,
            Some(&error.to_string()),
        );
        return Err(error);
    }
    if !matches!(
        slice.status,
        crate::slice::SliceStatus::Running | crate::slice::SliceStatus::Stopped
    ) {
        let error = DaemonError::LocalTransport {
            operation: "slice.backup.create",
            message: format!(
                "slice `{}` cannot create a backup while its status is {:?}",
                slice.name, slice.status
            ),
        };
        let _ = runtime_state.record_slice_audit_event(
            &slice,
            "backup.create",
            "failed",
            None,
            Some(&error.to_string()),
        );
        return Err(error);
    }
    let docker_options =
        crate::slice::LocalDockerSliceOptions::from_config(&config_projection.snapshot());
    let task_slice = slice.clone();
    let backup_name = request.name.clone();
    let backup = tokio::task::spawn_blocking(move || {
        if task_slice.status == crate::slice::SliceStatus::Running {
            crate::slice::create_local_docker_slice_backup_live(
                &task_slice,
                &docker_options,
                backup_name.as_deref(),
            )
        } else {
            crate::slice::create_local_docker_slice_backup(
                &task_slice,
                &docker_options,
                backup_name.as_deref(),
            )
        }
    })
    .await
    .map_err(|error| DaemonError::LocalTransport {
        operation: "slice.backup.create",
        message: format!("slice backup task failed: {error}"),
    })??;
    let backup_for_cleanup = backup.clone();
    let backup = match runtime_state.save_slice_backup_record(backup) {
        Ok(backup) => backup,
        Err(error) => {
            let _ = tokio::task::spawn_blocking(move || {
                crate::slice::remove_local_docker_slice_backup_best_effort(&backup_for_cleanup);
            })
            .await;
            let _ = runtime_state.record_slice_audit_event(
                &slice,
                "backup.create",
                "failed",
                None,
                Some(&error.to_string()),
            );
            return Err(error);
        }
    };
    let instructions = slice_backup_instructions(&backup);
    runtime_state.record_slice_audit_event(&slice, "backup.create", "completed", None, None)?;
    Ok(LocalDaemonResponse::SliceBackupCreated {
        slice,
        backup,
        instructions,
    })
}

async fn finish_pending_restore(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    slice: &crate::slice::SliceRecord,
    operation: &'static str,
    audit_operation: &'static str,
) -> Result<(), DaemonError> {
    let docker_options =
        crate::slice::LocalDockerSliceOptions::from_config(&config_projection.snapshot());
    let task_runtime_state = runtime_state.clone();
    let slice_id = slice.id.clone();
    let result = tokio::task::spawn_blocking(move || {
        task_runtime_state.finish_pending_slice_backup_restore(
            &slice_id,
            &docker_options,
            operation,
        )
    })
    .await
    .map_err(|error| DaemonError::LocalTransport {
        operation,
        message: format!("pending slice backup restore recovery task failed: {error}"),
    })?;
    if let Err(error) = result {
        let _ = runtime_state.record_slice_audit_event(
            slice,
            audit_operation,
            "failed",
            None,
            Some(&error.to_string()),
        );
        return Err(error);
    }
    Ok(())
}

pub(super) async fn execute_restore_slice_backup_request(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    request: RestoreSliceBackupRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    const OPERATION: &str = "slice.backup.restore";
    let _operation = runtime_state
        .begin_slice_operation_after_restore_recovery(&request.slice_ref, OPERATION)?;
    let slice = runtime_state.resolve_slice(&request.slice_ref)?;
    finish_pending_restore(
        runtime_state,
        config_projection,
        &slice,
        OPERATION,
        "backup.restore",
    )
    .await?;
    let slice = runtime_state.resolve_slice(&request.slice_ref)?;
    runtime_state.record_slice_audit_event(&slice, "backup.restore", "accepted", None, None)?;
    let slice = runtime_state
        .reconcile_slice_agent_attachments(&slice)
        .await?;
    let validation = if slice.status != crate::slice::SliceStatus::Stopped {
        Err(DaemonError::LocalTransport {
            operation: OPERATION,
            message: format!(
                "slice `{}` must be stopped before restoring a backup; current status is {:?}",
                slice.name, slice.status
            ),
        })
    } else {
        ensure_slice_has_no_active_agents(&slice, OPERATION)
    };
    if let Err(error) = validation {
        let _ = runtime_state.mark_slice_operation_rejected(&slice.id, OPERATION, &error);
        let _ = runtime_state.record_slice_audit_event(
            &slice,
            "backup.restore",
            "failed",
            None,
            Some(&error.to_string()),
        );
        return Err(error);
    }

    let backup = match runtime_state.resolve_slice_backup(&slice.id, &request.backup_ref) {
        Ok(backup) => backup,
        Err(error) => {
            let _ = runtime_state.mark_slice_operation_rejected(&slice.id, OPERATION, &error);
            let _ = runtime_state.record_slice_audit_event(
                &slice,
                "backup.restore",
                "failed",
                None,
                Some(&error.to_string()),
            );
            return Err(error);
        }
    };
    let docker_options =
        crate::slice::LocalDockerSliceOptions::from_config(&config_projection.snapshot());
    let task_slice = slice.clone();
    let task_backup = backup.clone();
    let task_runtime_state = runtime_state.clone();
    let restore_result = tokio::task::spawn_blocking(move || {
        // An owed acknowledgement of an earlier committed restore must reach
        // the broker first; otherwise the broker would roll that restore back.
        if let Some(owed) = task_runtime_state
            .reconcile_slice_backup_restore_acknowledgements(Some(&task_slice.id))?
            .first()
        {
            return Err(crate::slice::unacknowledged_backup_restore_error(
                &task_slice.name,
                &owed.transaction_id,
            ));
        }
        let other_backups = task_runtime_state.list_slice_backups(&task_slice.id);
        crate::slice::restore_local_docker_slice_backup(
            &task_slice,
            &docker_options,
            &task_backup,
            &other_backups,
            |transaction| {
                task_runtime_state
                    .begin_slice_backup_restore(transaction.clone())
                    .map(|_| ())
            },
            |transaction, state, resolution| {
                task_runtime_state
                    .resolve_slice_backup_restore(transaction, state.clone(), resolution)
                    .map(|_| ())
            },
            |transaction| {
                if let Err(error) = task_runtime_state
                    .reconcile_slice_backup_restore_acknowledgements(Some(
                        &transaction.source_slice_id,
                    ))
                {
                    tracing::warn!(%error, "restore acknowledgement remains durably pending");
                }
            },
        )
    })
    .await
    .map_err(|error| DaemonError::LocalTransport {
        operation: OPERATION,
        message: format!("slice backup restore task failed: {error}"),
    })?;
    match restore_result {
        Ok(_) => {}
        Err(error) => {
            let _ = runtime_state.mark_slice_operation_rejected(&slice.id, OPERATION, &error);
            let _ = runtime_state.record_slice_audit_event(
                &slice,
                "backup.restore",
                "failed",
                None,
                Some(&error.to_string()),
            );
            return Err(error);
        }
    }
    let slice =
        runtime_state.mark_slice_operation_completed_preserving_status(&slice.id, OPERATION)?;
    runtime_state.record_slice_audit_event(&slice, "backup.restore", "completed", None, None)?;
    Ok(LocalDaemonResponse::SliceBackupRestored { slice, backup })
}

pub(super) async fn execute_start_slice_request(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    relay_state: Option<Arc<RwLock<RelayClientState>>>,
    owner_user_id: &str,
    request: SliceRefRequest,
    inherit_managed_git_credentials: bool,
) -> Result<LocalDaemonResponse, DaemonError> {
    let operation = runtime_state
        .begin_slice_operation_after_restore_recovery(&request.slice_ref, "slice.start")?;
    let slice = runtime_state.resolve_slice(&request.slice_ref)?;
    finish_pending_restore(
        runtime_state,
        config_projection,
        &slice,
        "slice.start",
        "start",
    )
    .await?;
    execute_start_slice_request_with_relaunch_manifests(
        runtime_state,
        config_projection,
        relay_state,
        owner_user_id,
        request,
        None,
        SliceStartMode::RestoreSavedState,
        inherit_managed_git_credentials,
        operation,
    )
    .await
}

#[allow(
    clippy::too_many_arguments,
    reason = "Preserve the existing execute_start_slice_request_with_relaunch_manifests operation signature and explicit context arguments"
)]
async fn execute_start_slice_request_with_relaunch_manifests(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    relay_state: Option<Arc<RwLock<RelayClientState>>>,
    owner_user_id: &str,
    request: SliceRefRequest,
    prepared_relaunch_manifests: Option<Vec<super::super::state::SliceAgentRelaunchManifest>>,
    start_mode: SliceStartMode,
    inherit_managed_git_credentials: bool,
    operation: crate::slice::SliceOperationGuard,
) -> Result<LocalDaemonResponse, DaemonError> {
    let initial_record = runtime_state.resolve_slice(&request.slice_ref)?;
    let initial_record = runtime_state
        .reconcile_slice_agent_attachments(&initial_record)
        .await?;
    if let Some((project_id, _)) = initial_record
        .development
        .as_ref()
        .and_then(|development| development.single_source_project())
    {
        let checkouts: Vec<std::path::PathBuf> = runtime_state
            .slice_repository_selections(&initial_record)?
            .into_iter()
            .map(|selection| selection.worktree_path)
            .collect();
        runtime_state.register_environment_files(project_id, &checkouts)?;
    }
    let materialization_state = runtime_state.clone();
    let materialization_slice = initial_record.clone();
    let initial_record = tokio::task::spawn_blocking(move || {
        materialization_state.materialize_slice_development_context(&materialization_slice)
    })
    .await
    .map_err(|error| DaemonError::LocalTransport {
        operation: "slice.start",
        message: format!("slice development materialization task failed: {error}"),
    })??;
    let relaunch_manifests = match prepared_relaunch_manifests {
        Some(manifests) => manifests,
        None => {
            let manifests =
                runtime_state.slice_agent_relaunch_manifests(&initial_record, "slice.start")?;
            runtime_state
                .park_slice_agent_provider_runs(&manifests)
                .await?;
            manifests
        }
    };
    runtime_state.record_slice_audit_event(&initial_record, "start", "accepted", None, None)?;
    ensure_cloud_relay_connection(runtime_state, config_projection).await?;
    let mut relay = local_docker_slice_relay(config_projection, &initial_record).await?;
    let initial_slice = runtime_state.mark_slice_starting(
        &request.slice_ref,
        crate::slice::SliceRelayEndpoint {
            url: relay.relay_url.clone(),
            private: relay.uses_private_relay(),
        },
    )?;
    let supervisor_slice = initial_slice.clone();
    let mut docker_options =
        crate::slice::LocalDockerSliceOptions::from_config(&config_projection.snapshot());
    if start_mode == SliceStartMode::RestoreSavedState {
        if let Some(state) = runtime_state.active_saved_state_for_slice(&initial_slice.id)? {
            docker_options = docker_options.with_saved_state(&state);
        }
    }
    let fresh_observation_environment = if start_mode == SliceStartMode::RestoreSavedState {
        let inspection_slice = initial_slice.clone();
        let inspection_options = docker_options.clone();
        tokio::task::spawn_blocking(move || {
            crate::slice::fresh_local_docker_observation_environment(
                &inspection_slice,
                &inspection_options,
            )
        })
        .await
        .unwrap_or(false)
    } else {
        false
    };
    let docker_action = match start_mode {
        SliceStartMode::RestoreSavedState => crate::slice::LocalDockerSliceAction::Provision,
        SliceStartMode::RecoverExistingContainer => crate::slice::LocalDockerSliceAction::Recover,
    };
    if docker_action == crate::slice::LocalDockerSliceAction::Provision
        && relay.uses_shared_relay()
        && !crate::slice::managed_docker_broker_configured()
    {
        let build_slice = initial_slice.clone();
        let build_options = docker_options.clone();
        let build = Box::new(move || {
            crate::slice::run_local_docker_slice_action(
                &build_slice,
                crate::slice::LocalDockerSliceAction::BuildImage,
                None,
                None,
                None,
                &build_options,
            )
        });
        relay = match build_image_then_mint_relay(build, || {
            local_docker_slice_relay(config_projection, &initial_record)
        })
        .await
        {
            Ok(relay) => relay,
            Err(error) => {
                let _ =
                    runtime_state.mark_slice_operation_failed(&request.slice_ref, "start", &error);
                let _ = runtime_state.record_slice_audit_event(
                    &initial_record,
                    "start",
                    "failed",
                    None,
                    Some(&error.to_string()),
                );
                return Err(error);
            }
        };
        // The image is current now; the provision step must not build it again.
        if docker_options.build_image == crate::config::SliceImageBuildPolicy::Always {
            docker_options.build_image = crate::config::SliceImageBuildPolicy::Auto;
        }
    }
    let supervisor_relay = Some(relay.clone());
    let docker_root = docker_options.root.clone();
    let provisioned = provision_and_prepare_worker_discovery(
        runtime_state,
        config_projection,
        &relay,
        &initial_slice.worker_kernel_ref,
        Box::new(move || {
            crate::slice::run_local_docker_slice_action(
                &supervisor_slice,
                docker_action,
                supervisor_relay,
                None,
                None,
                &docker_options,
            )
        }),
    )
    .await;
    // Also when a later step of the start fails: the next start finds the slice updated and says nothing.
    if docker_action == crate::slice::LocalDockerSliceAction::Provision
        && crate::slice::local_docker_slice_was_updated(&docker_root, &initial_record)
    {
        if let Err(error) =
            runtime_state.raise_slice_updated_notice(&initial_record.id, &initial_record.name)
        {
            tracing::warn!(slice_id = %initial_record.id, %error, "the notice of a slice update was not kept");
        }
    }
    let discovery_config = match provisioned {
        Ok(config) => config,
        Err(error) => {
            let _ = runtime_state.mark_slice_operation_failed(&request.slice_ref, "start", &error);
            let _ = runtime_state.record_slice_audit_event(
                &initial_record,
                "start",
                "failed",
                None,
                Some(&error.to_string()),
            );
            return Err(error);
        }
    };
    if relay.uses_private_relay() {
        if let Err(error) = runtime_state
            .ensure_slice_private_relay_home_connection(
                &initial_slice.id,
                relay.relay_url.clone(),
                relay.relay_token.clone(),
            )
            .await
        {
            let _ = runtime_state.mark_slice_operation_failed(&request.slice_ref, "start", &error);
            let _ = runtime_state.record_slice_audit_event(
                &initial_record,
                "start",
                "failed",
                None,
                Some(&error.to_string()),
            );
            return Err(error);
        }
    }
    let discovered = match discover_started_slice_worker(&discovery_config, &initial_slice).await {
        Ok(worker) => worker,
        Err(error) => {
            runtime_state
                .stop_slice_private_relay_home_connection(&initial_slice.id)
                .await;
            let _ = runtime_state.mark_slice_operation_failed(&request.slice_ref, "start", &error);
            let _ = runtime_state.record_slice_audit_event(
                &initial_record,
                "start",
                "failed",
                None,
                Some(&error.to_string()),
            );
            return Err(error);
        }
    };
    if relay.uses_shared_relay() {
        let activation_result = match relay_state.as_ref() {
            Some(relay_state) => {
                activate_hosted_slice_relay_token(
                    config_projection,
                    &discovery_config,
                    relay_state,
                    &initial_slice,
                    &discovered,
                )
                .await
            }
            None => Err(DaemonError::LocalTransport {
                operation: "activate hosted slice relay token",
                message: "home relay connection state is unavailable".to_string(),
            }),
        };
        if let Err(error) = activation_result {
            let _ = runtime_state.mark_slice_operation_failed(&request.slice_ref, "start", &error);
            let _ = runtime_state.record_slice_audit_event(
                &initial_record,
                "start",
                "failed",
                None,
                Some(&error.to_string()),
            );
            return Err(error);
        }
    }
    if initial_slice.backend == crate::slice::SliceBackendKind::LocalDocker
        && !crate::managed_bootstrap::offload_worker_vault_default_enabled()
        && start_mode != SliceStartMode::RecoverExistingContainer
    {
        if initial_slice.worker_kernel_id.is_none() {
            if let Err(error) = runtime_state.claim_slice_starting_worker_identity(
                &initial_slice.id,
                &discovered.kernel_id,
                &discovered.machine_id,
            ) {
                if relay.uses_private_relay() {
                    runtime_state
                        .stop_slice_private_relay_home_connection(&initial_slice.id)
                        .await;
                }
                let _ =
                    runtime_state.mark_slice_operation_failed(&request.slice_ref, "start", &error);
                let _ = runtime_state.record_slice_audit_event(
                    &initial_record,
                    "start",
                    "failed",
                    None,
                    Some(&error.to_string()),
                );
                return Err(error);
            }
        }
        if let Err(error) = install_owner_provider_accounts_on_local_docker_slice(
            runtime_state,
            owner_user_id,
            &initial_slice,
            &discovered,
        )
        .await
        {
            if relay.uses_private_relay() {
                runtime_state
                    .stop_slice_private_relay_home_connection(&initial_slice.id)
                    .await;
            }
            let _ = runtime_state.mark_slice_operation_failed(&request.slice_ref, "start", &error);
            let _ = runtime_state.record_slice_audit_event(
                &initial_record,
                "start",
                "failed",
                None,
                Some(&error.to_string()),
            );
            return Err(error);
        }
    }
    if inherit_managed_git_credentials {
        if let Err(error) =
            inherit_managed_slice_git_credentials(runtime_state, config_projection, &initial_slice)
                .await
        {
            let _ = runtime_state.mark_slice_operation_failed(&request.slice_ref, "start", &error);
            let _ = runtime_state.record_slice_audit_event(
                &initial_record,
                "auth.inherit",
                "failed",
                Some("github"),
                Some(&error.to_string()),
            );
            return Err(error);
        }
    }
    let slice = runtime_state.mark_slice_running(&request.slice_ref, Some(discovered.clone()))?;
    if fresh_observation_environment {
        runtime_state
            .reset_fresh_slice_observation_environment(&slice)
            .await?;
    }
    runtime_state
        .settle_slice_observation_revocations(&slice.id)
        .await?;
    let mut slice = slice;
    if !relaunch_manifests.is_empty() {
        let relaunch_agent_ids = relaunch_manifests
            .iter()
            .map(|manifest| manifest.agent_id.clone())
            .collect::<Vec<_>>();
        runtime_state.record_slice_audit_event(
            &slice,
            "agents.relaunch",
            "accepted",
            None,
            None,
        )?;
        let worker = relay_presence_from_started_slice(&slice, &discovered, "slice.start")?;
        if let Err(source) = runtime_state
            .rebind_and_relaunch_slice_agents(relaunch_manifests, worker, &operation)
            .await
        {
            let error =
                slice_agent_relaunch_failure(&request.slice_ref, &relaunch_agent_ids, &source);
            let failed_slice = runtime_state
                .mark_slice_operation_failed(&request.slice_ref, "start", &error)
                .unwrap_or_else(|_| slice.clone());
            let _ = runtime_state.record_slice_audit_event(
                &failed_slice,
                "agents.relaunch",
                "failed",
                None,
                Some(&error.to_string()),
            );
            return Err(error);
        }
        slice = runtime_state.resolve_slice(&request.slice_ref)?;
        runtime_state.record_slice_audit_event(
            &slice,
            "agents.relaunch",
            "completed",
            None,
            None,
        )?;
    }
    runtime_state.record_slice_audit_event(&slice, "start", "completed", None, None)?;
    Ok(LocalDaemonResponse::SliceStarted { slice })
}

// A first image build can outlast the relay-token TTL, so the token the
// container starts with is minted only after the build.
async fn build_image_then_mint_relay<Mint, Minted>(
    build: super::worker_discovery::SliceWorkerProvision,
    mint: Mint,
) -> Result<crate::slice::LocalDockerSliceRelay, DaemonError>
where
    Mint: FnOnce() -> Minted,
    Minted: std::future::Future<Output = Result<crate::slice::LocalDockerSliceRelay, DaemonError>>,
{
    tokio::task::spawn_blocking(build)
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "slice.start",
            message: format!("slice image build task failed: {error}"),
        })??;
    mint().await
}

async fn inherit_managed_slice_git_credentials(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    slice: &crate::slice::SliceRecord,
) -> Result<(), DaemonError> {
    runtime_state.record_slice_audit_event(
        slice,
        "auth.inherit",
        "accepted",
        Some("github"),
        None,
    )?;
    let docker_options =
        crate::slice::LocalDockerSliceOptions::from_config(&config_projection.snapshot());
    let task_slice = slice.clone();
    let imported = tokio::task::spawn_blocking(move || {
        crate::slice::run_local_docker_slice_action(
            &task_slice,
            crate::slice::LocalDockerSliceAction::ImportProviderAuth,
            None,
            Some("github"),
            None,
            &docker_options,
        )?;
        crate::slice::inspect_local_docker_slice_provider_auth(&task_slice, "github", None)
    })
    .await
    .map_err(|error| DaemonError::LocalTransport {
        operation: "slice.auth.inherit",
        message: format!("managed slice Git credential task failed: {error}"),
    })??;
    if !imported.iter().any(|summary| {
        summary.provider == "github"
            && matches!(
                summary.state,
                crate::slice_provider_auth::SliceProviderAuthState::Configured
                    | crate::slice_provider_auth::SliceProviderAuthState::Authenticated
            )
    }) {
        return Err(DaemonError::LocalTransport {
            operation: "slice.auth.inherit",
            message: "selected managed Git credential was not installed in the slice".to_string(),
        });
    }
    let current = runtime_state.resolve_slice(&slice.id)?;
    let updated = merge_detected_provider_auth(current.provider_auth, imported);
    let updated = runtime_state.set_slice_provider_auth(&slice.id, updated)?;
    runtime_state.record_slice_audit_event(
        &updated,
        "auth.inherit",
        "completed",
        Some("github"),
        None,
    )?;
    Ok(())
}

fn slice_agent_relaunch_failure(
    slice_ref: &str,
    agent_ids: &[String],
    source: &DaemonError,
) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "slice.agent.relaunch",
        message: format!(
            "slice worker started but agents failed to relaunch: {}; retry /slice start {}: {}",
            agent_ids.join(","),
            slice_ref,
            source
        ),
    }
}

pub(super) async fn execute_stop_slice_request(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    relay_state: Option<Arc<RwLock<RelayClientState>>>,
    request: SliceRefRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let _operation = runtime_state.begin_slice_operation(&request.slice_ref, "slice.stop")?;
    let resolved_slice = runtime_state.resolve_slice(&request.slice_ref)?;
    runtime_state.record_slice_audit_event(&resolved_slice, "stop", "accepted", None, None)?;
    if slice_stop_is_already_complete(&resolved_slice) {
        let slice = runtime_state.mark_slice_stopped(&request.slice_ref)?;
        runtime_state
            .stop_slice_private_relay_home_connection(&slice.id)
            .await;
        revoke_display_tunnels_for_slice(relay_state, &slice.id).await;
        runtime_state.record_slice_audit_event(&slice, "stop", "completed", None, None)?;
        return Ok(LocalDaemonResponse::SliceStopped { slice });
    }
    if let Err(error) = ensure_slice_has_no_active_agents(&resolved_slice, "slice.stop") {
        let _ = runtime_state.mark_slice_operation_rejected(&request.slice_ref, "stop", &error);
        let _ = runtime_state.record_slice_audit_event(
            &resolved_slice,
            "stop",
            "failed",
            None,
            Some(&error.to_string()),
        );
        return Err(error);
    }
    let stopping_slice = runtime_state.mark_slice_stopping(&request.slice_ref)?;
    let docker_options =
        crate::slice::LocalDockerSliceOptions::from_config(&config_projection.snapshot());
    let task_slice = stopping_slice.clone();
    let supervisor_result = tokio::task::spawn_blocking(move || {
        crate::slice::run_local_docker_slice_action(
            &task_slice,
            crate::slice::LocalDockerSliceAction::Stop,
            None,
            None,
            None,
            &docker_options,
        )
    })
    .await
    .map_err(|error| DaemonError::LocalTransport {
        operation: "slice.stop",
        message: format!("slice supervisor task failed: {error}"),
    })?;
    if let Err(error) = supervisor_result {
        let _ = runtime_state.mark_slice_operation_failed(&request.slice_ref, "stop", &error);
        let _ = runtime_state.record_slice_audit_event(
            &stopping_slice,
            "stop",
            "failed",
            None,
            Some(&error.to_string()),
        );
        return Err(error);
    }
    let slice = runtime_state.mark_slice_stopped(&request.slice_ref)?;
    runtime_state
        .stop_slice_private_relay_home_connection(&slice.id)
        .await;
    revoke_display_tunnels_for_slice(relay_state, &slice.id).await;
    runtime_state.record_slice_audit_event(&slice, "stop", "completed", None, None)?;
    Ok(LocalDaemonResponse::SliceStopped { slice })
}

pub(super) async fn execute_delete_slice_request(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    relay_state: Option<Arc<RwLock<RelayClientState>>>,
    request: SliceRefRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let _operation = runtime_state.begin_slice_operation(&request.slice_ref, "slice.delete")?;
    let resolved_slice = runtime_state.resolve_slice(&request.slice_ref)?;
    delete_slice(
        runtime_state,
        config_projection,
        relay_state,
        resolved_slice,
    )
    .await
}

pub(crate) async fn delete_agent_slice_if_unused(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    relay_peer_client: Arc<dyn crate::transport::relay_ports::RelayPeerClientPort>,
    slice: &crate::slice::SliceRecord,
) -> Result<(), DaemonError> {
    if !slice.delete_when_unused || !slice.agent_ids.is_empty() {
        return Ok(());
    }
    let _operation = runtime_state.begin_slice_operation(&slice.id, "slice.delete")?;
    let current = runtime_state.resolve_slice(&slice.id)?;
    if current.environment_session_id.is_some() || !current.agent_ids.is_empty() {
        return Ok(());
    }
    // A spawn may have committed the agent before recording its attachment.
    let current = runtime_state
        .reconcile_slice_agent_attachments(&current)
        .await?;
    if current.agent_ids.is_empty() {
        let relay_state = relay_peer_client
            .as_any()
            .downcast_ref::<crate::transport::relay_client::ConnectedRelays>()
            .map(|relays| Arc::clone(&relays.primary));
        delete_slice(runtime_state, config_projection, relay_state, current).await?;
    }
    Ok(())
}

async fn delete_slice(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    relay_state: Option<Arc<RwLock<RelayClientState>>>,
    resolved_slice: crate::slice::SliceRecord,
) -> Result<LocalDaemonResponse, DaemonError> {
    let slice_id = &resolved_slice.id;
    runtime_state.record_slice_audit_event(&resolved_slice, "delete", "accepted", None, None)?;
    if let Err(error) = ensure_slice_has_no_active_agents(&resolved_slice, "slice.delete") {
        let _ = runtime_state.mark_slice_delete_failed(slice_id, &error);
        let _ = runtime_state.record_slice_audit_event(
            &resolved_slice,
            "delete",
            "failed",
            None,
            Some(&error.to_string()),
        );
        return Err(error);
    }
    let deleting_slice = runtime_state.mark_slice_delete_in_progress(slice_id)?;
    if resolved_slice.backend == crate::slice::SliceBackendKind::LocalDocker {
        let docker_options =
            crate::slice::LocalDockerSliceOptions::from_config(&config_projection.snapshot());
        let task_slice = deleting_slice.clone();
        let supervisor_result = tokio::task::spawn_blocking(move || {
            crate::slice::run_local_docker_slice_action(
                &task_slice,
                crate::slice::LocalDockerSliceAction::Destroy,
                None,
                None,
                None,
                &docker_options,
            )
        })
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "slice.delete",
            message: format!("slice supervisor task failed: {error}"),
        })?;
        if let Err(error) = supervisor_result {
            let _ = runtime_state.mark_slice_delete_failed(slice_id, &error);
            let _ = runtime_state.record_slice_audit_event(
                &deleting_slice,
                "delete",
                "failed",
                None,
                Some(&error.to_string()),
            );
            return Err(error);
        }
    }
    let cleanup_state = runtime_state.clone();
    let cleanup_slice = deleting_slice.clone();
    let cleanup_result = tokio::task::spawn_blocking(move || {
        cleanup_state.cleanup_slice_development_context(&cleanup_slice)
    })
    .await
    .map_err(|error| DaemonError::LocalTransport {
        operation: "slice.delete",
        message: format!("slice development cleanup task failed: {error}"),
    })?;
    if let Err(error) = cleanup_result {
        let _ = runtime_state.mark_slice_delete_failed(slice_id, &error);
        let _ = runtime_state.record_slice_audit_event(
            &deleting_slice,
            "delete",
            "failed",
            None,
            Some(&error.to_string()),
        );
        return Err(error);
    }
    let slice = runtime_state.delete_slice(slice_id)?;
    runtime_state
        .stop_slice_private_relay_home_connection(&slice.id)
        .await;
    revoke_display_tunnels_for_slice(relay_state, &slice.id).await;
    runtime_state.record_slice_audit_event(&slice, "delete", "completed", None, None)?;
    Ok(LocalDaemonResponse::SliceDeleted { slice })
}

fn slice_backup_instructions(backup: &crate::slice::SliceBackupRecord) -> String {
    format!(
        "Backup saved: {}\n\nRestore it after stopping the slice with:\n  /slice backup restore <slice-ref> {}\n\nChariox verifies the manifest, home archive, and Docker image before replacing the stopped slice.",
        backup.id, backup.id
    )
}

fn ensure_slice_has_no_active_agents(
    slice: &crate::slice::SliceRecord,
    operation: &'static str,
) -> Result<(), DaemonError> {
    if slice.agent_ids.is_empty() {
        return Ok(());
    }
    Err(DaemonError::LocalTransport {
        operation,
        message: format!(
            "slice `{}` still has {} active agent(s)",
            slice.name,
            slice.agent_ids.len()
        ),
    })
}

fn slice_stop_is_already_complete(slice: &crate::slice::SliceRecord) -> bool {
    slice.status == crate::slice::SliceStatus::Stopped
}

fn relay_presence_from_started_slice<'a>(
    slice: &crate::slice::SliceRecord,
    discovered: &'a chariox_relay::protocol::RelayKernelPresence,
    operation: &'static str,
) -> Result<&'a chariox_relay::protocol::RelayKernelPresence, DaemonError> {
    let Some(worker_kernel_id) = slice.worker_kernel_id.clone() else {
        return Err(DaemonError::LocalTransport {
            operation,
            message: format!("started slice `{}` has no worker kernel id", slice.name),
        });
    };
    let Some(worker_machine_id) = slice.worker_machine_id.clone() else {
        return Err(DaemonError::LocalTransport {
            operation,
            message: format!("started slice `{}` has no worker machine id", slice.name),
        });
    };
    if discovered.kernel_id != worker_kernel_id || discovered.machine_id != worker_machine_id {
        return Err(DaemonError::LocalTransport {
            operation,
            message: format!(
                "started slice `{}` worker identity changed before agent relaunch",
                slice.name
            ),
        });
    }
    Ok(discovered)
}

async fn local_docker_slice_relay(
    config_projection: &DaemonConfigProjectionStore,
    slice: &crate::slice::SliceRecord,
) -> Result<crate::slice::LocalDockerSliceRelay, DaemonError> {
    let config = config_projection.snapshot();
    let mut hosted_relay_token = None;
    if let (Some(relay_url), Some(relay_token)) =
        (config.relay_url.clone(), config.relay_token.clone())
    {
        if crate::runtime::cloud_relay_control::relay_url_is_container_reachable(&relay_url) {
            hosted_relay_token =
                Some(hosted_cloud_slice_relay_token(&config, slice, relay_token).await?);
        }
    }
    Ok(local_docker_slice_relay_for_config(
        &config,
        slice,
        hosted_relay_token,
    ))
}

fn local_docker_slice_relay_for_config(
    config: &crate::config::DaemonConfig,
    slice: &crate::slice::SliceRecord,
    hosted_relay_token: Option<String>,
) -> crate::slice::LocalDockerSliceRelay {
    if let (Some(relay_url), Some(relay_token)) =
        (config.relay_url.clone(), config.relay_token.clone())
    {
        if crate::runtime::cloud_relay_control::relay_url_is_container_reachable(&relay_url) {
            let relay_token = hosted_relay_token.unwrap_or(relay_token);
            crate::logging::info_with_fields(
                "daemon.slice",
                "selected hosted relay for local docker slice",
                serde_json::json!({
                    "slice_id": slice.id,
                    "relay_url": relay_url,
                    "cloud_profile_present": config.cloud_relay.is_some(),
                    "cloud_relay_config_present": false,
                }),
            );
            return crate::slice::LocalDockerSliceRelay {
                relay_url: relay_url.clone(),
                container_relay_url: Some(relay_url),
                relay_token,
                owner_public_key: Some(config.relay_public_key.clone()),
                // The home kernel's Cloud profile contains machine credentials and
                // session tokens. It must never be copied into a provider-visible slice.
                cloud_relay_config_json: None,
                worker_machine_id: crate::runtime::cloud_relay_control::active_cloud_profile(
                    config,
                )
                .and_then(|profile| profile.machine_id.clone()),
            };
        }
    }
    crate::slice::local_docker_private_relay(slice)
}

fn validate_hosted_slice_identity(
    config: &crate::config::DaemonConfig,
    slice: &crate::slice::SliceRecord,
    profile: &crate::config::PersistedCloudRelayProfile,
) -> Result<(), DaemonError> {
    if slice.owner_kernel_id != config.daemon_id
        || slice.owner_machine_id != config.host_machine_id
        || profile.machine_id.as_deref() != Some(slice.owner_machine_id.as_str())
    {
        return Err(DaemonError::LocalTransport {
            operation: "slice.relay_identity",
            message: "hosted slice owner does not match the authenticated home Kernel and Machine"
                .into(),
        });
    }
    crate::slice::require_hosted_slice_worker_ref(&slice.worker_kernel_ref, &slice.owner_machine_id)
}

async fn hosted_cloud_slice_relay_token(
    config: &crate::config::DaemonConfig,
    slice: &crate::slice::SliceRecord,
    fallback_relay_token: String,
) -> Result<String, DaemonError> {
    if !crate::runtime::cloud_relay_control::cloud_relay_transport_selected(config) {
        return Ok(fallback_relay_token);
    }
    let Some(profile) = config.cloud_relay.clone() else {
        return Ok(fallback_relay_token);
    };
    validate_hosted_slice_identity(config, slice, &profile)?;
    let issued = issue_cloud_slice_runtime_token(
        &profile,
        &slice.worker_kernel_ref,
        &slice.owner_kernel_id,
        None,
    )
    .await?;
    Ok(issued.token)
}

async fn activate_hosted_slice_relay_token(
    config_projection: &DaemonConfigProjectionStore,
    discovery_config: &crate::config::DaemonConfig,
    relay_state: &Arc<RwLock<RelayClientState>>,
    slice: &crate::slice::SliceRecord,
    worker: &chariox_relay::protocol::RelayKernelPresence,
) -> Result<(), DaemonError> {
    let config = config_projection.snapshot();
    if !crate::runtime::cloud_relay_control::cloud_relay_transport_selected(&config) {
        return Ok(());
    }
    let Some(profile) = config.cloud_relay.as_ref() else {
        return Ok(());
    };
    validate_hosted_slice_identity(&config, slice, profile)?;
    let issued = issue_cloud_slice_runtime_token(
        profile,
        &slice.worker_kernel_ref,
        &slice.owner_kernel_id,
        Some(&worker.public_key),
    )
    .await?;
    let expires_at_ms =
        relay_token_expiry_ms(&issued.token).ok_or_else(|| DaemonError::LocalTransport {
            operation: "activate hosted slice relay token",
            message: "Cloud returned a relay token without an expiry".to_string(),
        })?;
    let recovery = issue_cloud_slice_recovery_token(
        profile,
        &slice.worker_kernel_ref,
        &slice.owner_kernel_id,
        &worker.public_key,
    )
    .await?;
    let recovery_expires_at_ms =
        relay_token_expiry_ms(&recovery.token).ok_or_else(|| DaemonError::LocalTransport {
            operation: "activate hosted slice relay token",
            message: "Cloud returned a slice recovery token without an expiry".to_string(),
        })?;
    let activation_nonce = managed_slice_relay_activation_nonce();
    relay_state
        .write()
        .await
        .begin_managed_slice_relay_activation(
            slice.id.clone(),
            worker.kernel_id.clone(),
            slice.worker_kernel_ref.clone(),
            worker.public_key.clone(),
            activation_nonce.clone(),
        );
    let result = async {
        let response = crate::transport::relay_client::send_peer_request_to_known_kernel_via_relay(
            &config,
            relay_state,
            chariox_relay::protocol::ClientTarget {
                daemon_id: Some(worker.kernel_id.clone()),
                daemon_alias: None,
            },
            &worker.public_key,
            crate::transport::relay_peer::RelayPeerRequest::InstallManagedSliceRelayToken {
                slice_id: slice.id.clone(),
                owner_kernel_id: slice.owner_kernel_id.clone(),
                owner_machine_id: slice.owner_machine_id.clone(),
                activation_nonce: activation_nonce.clone(),
                relay_token: crate::transport::relay_peer::RelayManagedSliceToken::new(
                    issued.token,
                ),
                expires_at_ms,
                relay_recovery_token: crate::transport::relay_peer::RelayManagedSliceToken::new(
                    recovery.token,
                ),
                recovery_expires_at_ms,
            },
        )
        .await?;
        match response {
            crate::transport::relay_peer::RelayPeerResponse::ManagedSliceRelayTokenInstalled {
                slice_id,
                activation_nonce: installed_nonce,
                relay_peer_protocol_version,
            } if hosted_slice_token_installation_matches(
                &slice_id,
                &installed_nonce,
                relay_peer_protocol_version,
                &slice.id,
                &activation_nonce,
            ) =>
            {
                wait_for_hosted_slice_relay_activation(
                    config_projection,
                    discovery_config,
                    relay_state,
                    slice,
                    worker,
                    &activation_nonce,
                )
                .await
            }
            crate::transport::relay_peer::RelayPeerResponse::ManagedSliceRelayTokenFailed {
                code,
                retryable,
            } => Err(DaemonError::LocalTransport {
                operation: "activate hosted slice relay token",
                message: format!(
                    "slice worker rejected key-bound relay token ({code}, retryable={retryable})"
                ),
            }),
            _ => Err(DaemonError::LocalTransport {
                operation: "activate hosted slice relay token",
                message: "slice worker returned an incompatible relay-token response".to_string(),
            }),
        }
    }
    .await;
    let mut state = relay_state.write().await;
    if result.is_ok() {
        state.retain_completed_managed_slice_relay_activation(&slice.id, &activation_nonce);
    } else {
        state.discard_managed_slice_relay_activation(&slice.id, &activation_nonce);
    }
    result
}

// MP-08/MP-10/MP-11: fence the authenticated install receipt before activation.
fn hosted_slice_token_installation_matches(
    slice_id: &str,
    nonce: &str,
    peer_version: u32,
    expected_slice_id: &str,
    expected_nonce: &str,
) -> bool {
    slice_id == expected_slice_id
        && nonce == expected_nonce
        && peer_version >= crate::transport::relay_peer::MINIMUM_RELAY_PEER_RUNTIME_VERSION
}

async fn wait_for_hosted_slice_relay_activation(
    config_projection: &DaemonConfigProjectionStore,
    discovery_config: &crate::config::DaemonConfig,
    relay_state: &Arc<RwLock<RelayClientState>>,
    slice: &crate::slice::SliceRecord,
    worker: &chariox_relay::protocol::RelayKernelPresence,
    activation_nonce: &str,
) -> Result<(), DaemonError> {
    let deadline = Instant::now() + HOSTED_SLICE_RELAY_RECONNECT_TIMEOUT;
    let mut last_probe_error = None;
    let ping_value = format!(
        "managed-slice-relay-activation:{}:{}",
        slice.id, activation_nonce
    );

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            let detail = last_probe_error
                .map(|error: DaemonError| format!("; last probe failed: {error}"))
                .unwrap_or_default();
            return Err(DaemonError::LocalTransport {
                operation: "activate hosted slice relay token",
                message: format!(
                    "slice worker did not confirm key-bound relay-token activation within 15s{detail}"
                ),
            });
        }

        if !relay_state
            .read()
            .await
            .managed_slice_relay_activation_confirmed(&slice.id, activation_nonce)
        {
            sleep(remaining.min(HOSTED_SLICE_RELAY_RECONNECT_POLL_INTERVAL)).await;
            continue;
        }

        let config = config_projection.snapshot();
        let presence_config = hosted_slice_activation_presence_config(&config, discovery_config);
        let observation = timeout(
            remaining.min(HOSTED_SLICE_RELAY_RECONNECT_PROBE_TIMEOUT),
            crate::transport::relay_discovery::find_live_kernel_once(
                presence_config,
                &worker.kernel_id,
            ),
        )
        .await;
        let presence = match observation {
            Ok(Ok(presence)) => presence,
            Ok(Err(error)) => {
                last_probe_error = Some(error);
                sleep(
                    deadline
                        .saturating_duration_since(Instant::now())
                        .min(HOSTED_SLICE_RELAY_RECONNECT_POLL_INTERVAL),
                )
                .await;
                continue;
            }
            Err(_) => {
                last_probe_error = Some(DaemonError::LocalTransport {
                    operation: "activate hosted slice relay token",
                    message: "relay presence probe timed out".to_string(),
                });
                continue;
            }
        };

        if hosted_slice_activation_presence_ready(presence.as_ref(), &worker.public_key)? {
            let ping_timeout = deadline
                .saturating_duration_since(Instant::now())
                .min(HOSTED_SLICE_RELAY_RECONNECT_PROBE_TIMEOUT);
            if ping_timeout.is_zero() {
                continue;
            }
            let ping = crate::transport::relay_client::send_peer_request_to_known_kernel_via_relay_with_timeout(
                &config,
                relay_state,
                chariox_relay::protocol::ClientTarget {
                    daemon_id: Some(worker.kernel_id.clone()),
                    daemon_alias: None,
                },
                &worker.public_key,
                crate::transport::relay_peer::RelayPeerRequest::Ping {
                    value: ping_value.clone(),
                },
                ping_timeout,
            );
            match timeout(ping_timeout, ping).await {
                Ok(Ok(crate::transport::relay_peer::RelayPeerResponse::Pong {
                    value,
                    daemon_id,
                    ..
                })) if value == ping_value && daemon_id == worker.kernel_id => return Ok(()),
                Ok(Ok(_)) => {
                    last_probe_error = Some(DaemonError::LocalTransport {
                        operation: "activate hosted slice relay token",
                        message: "reconnected slice returned an incompatible ping response"
                            .to_string(),
                    });
                }
                Ok(Err(error)) => last_probe_error = Some(error),
                Err(_) => {
                    last_probe_error = Some(DaemonError::LocalTransport {
                        operation: "activate hosted slice relay token",
                        message: "reconnected slice ping timed out".to_string(),
                    });
                }
            }
        }

        sleep(
            deadline
                .saturating_duration_since(Instant::now())
                .min(HOSTED_SLICE_RELAY_RECONNECT_POLL_INTERVAL),
        )
        .await;
    }
}

fn hosted_slice_activation_presence_config<'a>(
    _owner_config: &'a crate::config::DaemonConfig,
    discovery_config: &'a crate::config::DaemonConfig,
) -> &'a crate::config::DaemonConfig {
    discovery_config
}

fn hosted_slice_activation_presence_ready(
    presence: Option<&chariox_relay::protocol::RelayKernelPresence>,
    expected_public_key: &str,
) -> Result<bool, DaemonError> {
    let Some(presence) = presence else {
        return Ok(false);
    };
    if presence.public_key != expected_public_key {
        return Err(DaemonError::LocalTransport {
            operation: "activate hosted slice relay token",
            message: "slice worker relay key changed during credential activation".to_string(),
        });
    }
    Ok(true)
}

fn managed_slice_relay_activation_nonce() -> String {
    format!(
        "{:032x}{:032x}",
        rand::random::<u128>(),
        rand::random::<u128>()
    )
}

#[cfg(feature = "test-group-runtime")]
#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn retained_profile_private_slice_never_issues_or_activates_cloud_grants() {
        // MP-08 / MP-10 / MP-11: non-loopback private relays keep operator tokens.
        let mut config = crate::config::DaemonConfig::for_tests();
        config.relay_url = Some("ws://operator-relay:49100".into());
        config.relay_token = Some("synthetic-private-transport".into());
        config.cloud_relay = Some(cloud_profile());
        let selected = slice(Vec::new());
        let token = hosted_cloud_slice_relay_token(
            &config,
            &selected,
            "synthetic-private-transport".into(),
        )
        .await
        .unwrap();
        assert_eq!(token, "synthetic-private-transport");
        let relay = local_docker_slice_relay_for_config(&config, &selected, Some(token));
        assert_eq!(relay.worker_machine_id, None);
        let worker = chariox_relay::protocol::RelayKernelPresence {
            kernel_id: "worker-1".into(),
            machine_id: "machine-slice-1".into(),
            machine_alias: None,
            relay_alias: None,
            kernel_alias: None,
            available_providers: Vec::new(),
            provider_accounts: Vec::new(),
            capabilities: Vec::new(),
            accepting_remote_leases: true,
            leased_agent_count: 0,
            local_session_count: 0,
            public_key: "worker-public-key".into(),
            local_protocol: None,
            kernel_started_at_ms: None,
        };
        activate_hosted_slice_relay_token(
            &DaemonConfigProjectionStore::new(config.clone()),
            &config,
            &Arc::new(RwLock::new(RelayClientState::default())),
            &selected,
            &worker,
        )
        .await
        .unwrap();
    }

    #[test]
    fn relaunch_failure_names_every_agent_and_the_retry_action() {
        let source = DaemonError::LocalTransport {
            operation: "launch remote native provider run",
            message: "worker rejected resume".to_string(),
        };
        let error = slice_agent_relaunch_failure(
            "slice-1",
            &["agent-1".to_string(), "agent-2".to_string()],
            &source,
        );

        assert_eq!(
            error.to_string(),
            "local transport `slice.agent.relaunch` failed: slice worker started but agents failed to relaunch: agent-1,agent-2; retry /slice start slice-1: local transport `launch remote native provider run` failed: worker rejected resume"
        );
    }

    fn slice(agent_ids: Vec<String>) -> crate::slice::SliceRecord {
        crate::slice::SliceRecord {
            source_slice_ref: None,
            id: "slice-1".to_string(),
            name: "dev".to_string(),
            owner_kernel_id: "kernel-1".to_string(),
            owner_machine_id: "machine-1".to_string(),
            environment_session_id: None,
            session_id: None,
            session_ids: Vec::new(),
            agent_ids,
            delete_when_unused: false,
            backend: crate::slice::SliceBackendKind::LocalDocker,
            os: "linux".to_string(),
            display_mode: crate::slice::SliceDisplayMode::Headless,
            status: crate::slice::SliceStatus::Running,
            last_operation: None,
            last_operation_status: None,
            last_error: None,
            last_operation_at_ms: None,
            workspace_id: Some("workspace".to_string()),
            worktree_id: Some("worktree".to_string()),
            workspace_mount: Some("worktree".to_string()),
            development: None,
            development_storage_root: None,
            development_publication: None,
            worker_kernel_ref: "slice:dev".to_string(),
            worker_kernel_id: Some("worker-1".to_string()),
            worker_machine_id: Some("machine-slice-1".to_string()),
            relay_endpoint: None,
            local_docker_ports: None,
            providers: Vec::new(),
            provider_auth: Vec::new(),
            saved_state_ref: None,
            saved_state_status: None,
            saved_state_updated_at_ms: None,
            display_endpoint: None,
            created_at_ms: 0,
            updated_at_ms: 0,
        }
    }

    fn cloud_profile() -> crate::config::PersistedCloudRelayProfile {
        crate::config::PersistedCloudRelayProfile {
            kernel_id: None,
            kernel_credential: None,
            kernel_public_key_thumbprint: None,
            api_url: "https://cloud.example.test".to_string(),
            email: "user@example.test".to_string(),
            account_id: "account-1".to_string(),
            user_id: "user-1".to_string(),
            account_slug: "acct".to_string(),
            realm_id: "realm-1".to_string(),
            relay_url: "wss://relay.example.test".to_string(),
            issuer_id: "issuer-1".to_string(),
            client_id: Some("client-1".to_string()),
            client_alias: None,
            machine_id: Some("machine-1".to_string()),
            machine_credential: Some("machine-secret".to_string()),
            cloud_session_token: None,
            cloud_session_expires_at_ms: None,
            kernel_unlinked: false,
            kernel_removal_pending: false,
            token_expires_at_ms: Some(200_000),
            direct_lease_public_key: None,
        }
    }

    #[test]
    fn stop_and_delete_guard_rejects_active_agents() {
        let error =
            ensure_slice_has_no_active_agents(&slice(vec!["agent-1".to_string()]), "slice.stop")
                .expect_err("active slice should reject stop/delete");
        assert!(error.to_string().contains("active agent"));
        ensure_slice_has_no_active_agents(&slice(Vec::new()), "slice.stop")
            .expect("idle slice should pass guard");
    }

    #[test]
    fn stop_is_idempotent_after_shutdown_save_with_attached_agents() {
        let mut stopped = slice(vec!["agent-1".to_string()]);
        stopped.status = crate::slice::SliceStatus::Stopped;
        assert!(slice_stop_is_already_complete(&stopped));
    }

    #[test]
    fn slice_relaunch_preserves_the_discovered_worker_relay_key() {
        let slice = slice(vec!["agent-1".to_string()]);
        let discovered = chariox_relay::protocol::RelayKernelPresence {
            kernel_id: "worker-1".to_string(),
            machine_id: "machine-slice-1".to_string(),
            machine_alias: None,
            relay_alias: None,
            kernel_alias: Some("slice:dev".to_string()),
            available_providers: vec!["codex".to_string()],
            provider_accounts: Vec::new(),
            capabilities: Vec::new(),
            accepting_remote_leases: true,
            leased_agent_count: 0,
            local_session_count: 0,
            public_key: "authenticated-worker-key".to_string(),
            local_protocol: None,
            kernel_started_at_ms: None,
        };

        let relaunch_worker = relay_presence_from_started_slice(&slice, &discovered, "slice.start")
            .expect("the discovered worker should remain authoritative");

        assert!(std::ptr::eq(relaunch_worker, &discovered));
        assert_eq!(relaunch_worker.public_key, "authenticated-worker-key");
    }

    #[test]
    fn mp08_mp10_mp11_browser_artifact_peer_minimum_hosted_install_gate() {
        // Test real encrypted peer receipts; all keys are disposable product identities.
        let home = crate::config::DaemonConfig::for_tests();
        let worker = crate::config::DaemonConfig::for_tests();
        let current = crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION;
        for version in [70, 73, 480, 481, current] {
            for (slice_id, nonce) in [
                ("slice-1", "nonce-1"),
                ("other", "nonce-1"),
                ("slice-1", "other"),
            ] {
                let response = crate::transport::relay_peer::RelayPeerResponse::ManagedSliceRelayTokenInstalled {
                    slice_id: slice_id.into(), activation_nonce: nonce.into(), relay_peer_protocol_version: version,
                };
                let encrypted = crate::transport::relay_crypto::encrypt_payload_for_peer(
                    &worker.relay_private_key,
                    &home.relay_public_key,
                    &serde_json::to_vec(&response).unwrap(),
                )
                .unwrap();
                let decrypted = crate::transport::relay_crypto::decrypt_payload_for_private_key(
                    &home.relay_private_key,
                    &encrypted,
                )
                .unwrap();
                assert_eq!(decrypted.sender_public_key, worker.relay_public_key);
                let crate::transport::relay_peer::RelayPeerResponse::ManagedSliceRelayTokenInstalled {
                    slice_id, activation_nonce, relay_peer_protocol_version,
                } = serde_json::from_slice(&decrypted.plaintext).unwrap() else { panic!("install receipt"); };
                assert_eq!(
                    hosted_slice_token_installation_matches(
                        &slice_id,
                        &activation_nonce,
                        relay_peer_protocol_version,
                        "slice-1",
                        "nonce-1",
                    ),
                    version >= 481 && slice_id == "slice-1" && activation_nonce == "nonce-1"
                );
            }
        }
    }

    #[test]
    fn hosted_slice_activation_requires_live_same_key_after_confirmation() {
        let worker = chariox_relay::protocol::RelayKernelPresence {
            kernel_id: "worker-1".to_string(),
            machine_id: "machine-slice-1".to_string(),
            machine_alias: None,
            relay_alias: None,
            kernel_alias: Some("slice:dev".to_string()),
            available_providers: Vec::new(),
            provider_accounts: Vec::new(),
            capabilities: Vec::new(),
            accepting_remote_leases: false,
            leased_agent_count: 0,
            local_session_count: 0,
            public_key: "worker-key".to_string(),
            local_protocol: None,
            kernel_started_at_ms: None,
        };
        assert!(!hosted_slice_activation_presence_ready(None, "worker-key")
            .expect("offline worker should remain pending"));
        assert!(
            hosted_slice_activation_presence_ready(Some(&worker), "worker-key")
                .expect("same-key worker should be ready after authenticated confirmation")
        );

        let mut replacement = worker;
        replacement.public_key = "replacement-key".to_string();
        assert!(hosted_slice_activation_presence_ready(Some(&replacement), "worker-key").is_err());
    }

    #[test]
    fn hosted_slice_activation_reuses_the_scoped_discovery_credential() {
        let mut owner_config = crate::config::DaemonConfig::for_tests();
        owner_config.relay_token = Some("owner-daemon-token".to_string());
        let mut discovery_config = owner_config.clone();
        discovery_config.relay_token = Some("scoped-client-metadata-token".to_string());

        let selected = hosted_slice_activation_presence_config(&owner_config, &discovery_config);

        assert_eq!(
            selected.relay_token.as_deref(),
            Some("scoped-client-metadata-token")
        );
        assert_eq!(
            owner_config.relay_token.as_deref(),
            Some("owner-daemon-token")
        );
    }

    #[test]
    fn managed_slice_activation_nonce_is_fresh() {
        let first = managed_slice_relay_activation_nonce();
        let second = managed_slice_relay_activation_nonce();
        assert_eq!(first.len(), 64);
        assert_ne!(first, second);
    }

    #[test]
    fn hosted_cloud_slices_use_shared_relay_for_worker_projection() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.relay_url = Some("wss://relay.example.test".to_string());
        config.relay_token = Some("shared-token".to_string());
        let projection = DaemonConfigProjectionStore::new(config);

        let config = projection.snapshot();
        let relay = local_docker_slice_relay_for_config(&config, &slice(Vec::new()), None);

        assert_eq!(relay.relay_url, "wss://relay.example.test");
        assert_eq!(
            relay.container_relay_url.as_deref(),
            Some("wss://relay.example.test")
        );
        assert_eq!(relay.relay_token, "shared-token");
        assert_eq!(
            relay.owner_public_key.as_deref(),
            Some(config.relay_public_key.as_str())
        );
        assert_eq!(relay.cloud_relay_config_json, None);
    }

    #[test]
    fn hosted_cloud_slices_never_pass_the_home_cloud_profile_to_worker() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.relay_url = Some("wss://relay.example.test".to_string());
        config.relay_token = Some("shared-token".to_string());
        config.cloud_relay = Some(cloud_profile());
        let projection = DaemonConfigProjectionStore::new(config);

        let config = projection.snapshot();
        let relay = local_docker_slice_relay_for_config(
            &config,
            &slice(Vec::new()),
            Some("fresh-worker-token".to_string()),
        );

        assert_eq!(relay.cloud_relay_config_json, None);
        assert_eq!(relay.relay_token, "fresh-worker-token");
        assert_eq!(
            relay.owner_public_key.as_deref(),
            Some(config.relay_public_key.as_str())
        );
    }

    #[test]
    fn self_hosted_slices_use_configured_non_loopback_ws_relay() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.relay_url = Some("ws://relay.lan:49100".to_string());
        config.relay_token = Some("self-host-token".to_string());
        let projection = DaemonConfigProjectionStore::new(config);

        let config = projection.snapshot();
        let relay = local_docker_slice_relay_for_config(&config, &slice(Vec::new()), None);

        assert_eq!(relay.relay_url, "ws://relay.lan:49100");
        assert_eq!(
            relay.container_relay_url.as_deref(),
            Some("ws://relay.lan:49100")
        );
        assert_eq!(relay.relay_token, "self-host-token");
        assert_eq!(relay.cloud_relay_config_json, None);
    }

    #[test]
    fn local_slices_keep_private_relay_for_loopback_relay_setups() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.relay_url = Some("ws://127.0.0.1:49100".to_string());
        config.relay_token = Some("local-token".to_string());
        let projection = DaemonConfigProjectionStore::new(config);

        let config = projection.snapshot();
        let relay = local_docker_slice_relay_for_config(&config, &slice(Vec::new()), None);

        assert!(relay.relay_url.starts_with("ws://127.0.0.1:"));
        assert_eq!(relay.container_relay_url, None);
        assert_eq!(relay.relay_token, "slice-local-kernel-1-slice-1");
        assert_eq!(relay.owner_public_key, None);
        assert_eq!(relay.cloud_relay_config_json, None);
    }

    #[test]
    fn local_slices_keep_private_relay_when_configured_relay_lacks_token() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.relay_url = Some("wss://relay.example.test".to_string());
        config.relay_token = None;
        let projection = DaemonConfigProjectionStore::new(config);

        let config = projection.snapshot();
        let relay = local_docker_slice_relay_for_config(&config, &slice(Vec::new()), None);

        assert!(relay.relay_url.starts_with("ws://127.0.0.1:"));
        assert_eq!(relay.container_relay_url, None);
        assert_eq!(relay.relay_token, "slice-local-kernel-1-slice-1");
        assert_eq!(relay.cloud_relay_config_json, None);
    }

    #[tokio::test]
    async fn slow_image_build_does_not_outlive_the_container_relay_token() {
        let ttl = std::time::Duration::from_millis(150);
        let start = std::time::Instant::now();
        let relay = build_image_then_mint_relay(
            Box::new(move || {
                std::thread::sleep(ttl * 2);
                Ok(())
            }),
            || async {
                Ok(crate::slice::LocalDockerSliceRelay {
                    relay_url: "wss://relay.example.test".to_string(),
                    container_relay_url: Some("wss://relay.example.test".to_string()),
                    relay_token: start.elapsed().as_millis().to_string(),
                    owner_public_key: None,
                    cloud_relay_config_json: None,
                    worker_machine_id: None,
                })
            },
        )
        .await
        .expect("slow build should still produce a relay");

        let minted_ms: u128 = relay
            .relay_token
            .parse()
            .expect("test token is its mint time");
        assert!(
            start.elapsed().as_millis() - minted_ms < ttl.as_millis(),
            "the container token must be minted after the build, not before it"
        );
    }
}
