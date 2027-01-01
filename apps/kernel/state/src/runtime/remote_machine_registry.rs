use std::sync::Arc;

use tokio::sync::Mutex;

use crate::app::DaemonApp;
use crate::error::DaemonError;
use crate::local::provider_requests::{
    forgotten_machine_name, record_for_machine_id, resolve_machine_for_registry,
    resolve_machine_id_for_registry,
};
use crate::local::{
    ApproveRemoteMachineRequest, ForgetRemoteMachineRequest, LocalDaemonRequest,
    LocalDaemonResponse, OfflineMachineRecord, RemoteMachinePresence, RemoteMachineRecord,
    RemoteMachineTrustStatus,
};
use crate::runtime::projection::RemoteRelayInventoryProjectionStore;
use crate::runtime::projection::{DaemonConfigProjectionStore, ProviderCatalogProjectionStore};
use crate::runtime::state::KernelRuntimeState;

pub async fn execute_remote_machine_registry_request(
    runtime_state: &KernelRuntimeState,
    app: &Arc<Mutex<DaemonApp>>,
    config_projection: &DaemonConfigProjectionStore,
    provider_catalog_projection: &ProviderCatalogProjectionStore,
    remote_relay_inventory_projection: &RemoteRelayInventoryProjectionStore,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    match request {
        LocalDaemonRequest::ApproveRemoteMachine(request) => {
            execute_approve_remote_machine_request(
                runtime_state,
                app,
                config_projection,
                provider_catalog_projection,
                remote_relay_inventory_projection,
                request,
            )
            .await
        }
        LocalDaemonRequest::ForgetRemoteMachine(request) => {
            execute_forget_remote_machine_request(
                runtime_state,
                app,
                config_projection,
                provider_catalog_projection,
                remote_relay_inventory_projection,
                request,
            )
            .await
        }
        _ => Err(DaemonError::LocalTransport {
            operation: "remote machine registry request",
            message: "unsupported remote machine registry request".to_string(),
        }),
    }
}

pub async fn execute_approve_remote_machine_request(
    runtime_state: &KernelRuntimeState,
    app: &Arc<Mutex<DaemonApp>>,
    config_projection: &DaemonConfigProjectionStore,
    provider_catalog_projection: &ProviderCatalogProjectionStore,
    remote_relay_inventory_projection: &RemoteRelayInventoryProjectionStore,
    request: ApproveRemoteMachineRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let config = config_projection.snapshot();
    let live = live_registry_machines(&config).await.unwrap_or_default();
    let forgotten = if request.forgotten_only {
        Some(
            runtime_state
                .take_forgotten_remote_machine_strict(&request.machine_ref)
                .map_err(|message| DaemonError::LocalTransport {
                    operation: "machines",
                    message,
                })?,
        )
    } else {
        runtime_state.take_forgotten_remote_machine(&request.machine_ref)
    };
    if let Some(mut entry) = forgotten {
        entry.approved = true;
        let display_name = entry
            .display_name
            .clone()
            .unwrap_or_else(|| entry.machine_id.clone());
        let offline = OfflineMachineRecord {
            machine_id: entry.machine_id.clone(),
            display_name: display_name.clone(),
            last_seen_ms: entry.last_seen_ms,
            directory: entry.directory.clone(),
        };
        let live_record =
            record_for_machine_id(entry.machine_id.clone(), live, &config.host_machine_id).ok();
        let offline_for_projection = offline.clone();
        if let Err(error) =
            crate::config::DaemonConfig::restore_remote_machine(entry.clone(), |_| {
                if live_record.is_none() {
                    remote_relay_inventory_projection
                        .restore_offline_machine(offline_for_projection);
                }
            })
        {
            runtime_state.remember_forgotten_remote_machine(entry.clone());
            let _ = crate::config::DaemonConfig::remember_forgotten_remote_machine(
                entry,
                crate::session::unix_epoch_ms(),
            );
            return Err(error);
        }
        invalidate_provider_catalog_caches(app, provider_catalog_projection).await;
        let machine = match live_record {
            Some(record) => remote_relay_inventory_projection.approve_machine(record),
            None => RemoteMachineRecord {
                machine_id: offline.machine_id,
                machine_alias: None,
                os_machine_name: None,
                machine_name_chosen: false,
                display_name: offline.display_name,
                trust_status: RemoteMachineTrustStatus::Approved,
                presence: RemoteMachinePresence::Reconnecting,
                pending: false,
                kernel_count: 0,
                available_providers: Vec::new(),
                provider_accounts: Vec::new(),
                kernels: Vec::new(),
                directory: offline.directory,
            },
        };
        return Ok(LocalDaemonResponse::RemoteMachineApproved { machine });
    }
    let machine = resolve_machine_for_registry(&request.machine_ref, &live)?;
    crate::config::DaemonConfig::approve_remote_machine(machine.machine_id.clone())?;
    invalidate_provider_catalog_caches(app, provider_catalog_projection).await;
    let live = record_for_machine_id(machine.machine_id, live, &config.host_machine_id)?;
    let machine = remote_relay_inventory_projection.approve_machine(live);
    Ok(LocalDaemonResponse::RemoteMachineApproved { machine })
}

pub async fn execute_forget_remote_machine_request(
    runtime_state: &KernelRuntimeState,
    app: &Arc<Mutex<DaemonApp>>,
    config_projection: &DaemonConfigProjectionStore,
    provider_catalog_projection: &ProviderCatalogProjectionStore,
    remote_relay_inventory_projection: &RemoteRelayInventoryProjectionStore,
    request: ForgetRemoteMachineRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let config = config_projection.snapshot();
    let live = live_registry_machines(&config).await.unwrap_or_default();
    let machine =
        resolve_machine_id_for_registry(&request.machine_ref, &live).or_else(|error| {
            runtime_state
                .resolve_leased_worker_machine_ref(&request.machine_ref)
                .ok_or(error)
        })?;
    let removed = crate::config::DaemonConfig::forget_remote_machine(machine.clone(), |machine| {
        remote_relay_inventory_projection.remove_machine(machine)
    })?;
    if let Some(entry) = removed.clone() {
        runtime_state.remember_forgotten_remote_machine(entry);
    }
    invalidate_provider_catalog_caches(app, provider_catalog_projection).await;
    runtime_state
        .end_worker_leases_of_forgotten_machine(&machine)
        .await;
    let display_name = forgotten_machine_name(&machine, removed, &live);
    Ok(LocalDaemonResponse::RemoteMachineForgotten {
        machine_id: machine,
        display_name,
    })
}

// MP-08 / MP-10 / MP-11: hosted metadata reads need a client-scoped token;
// the kernel's registration/peer token cannot authorize machine discovery.
pub async fn live_registry_machines(
    config: &crate::config::DaemonConfig,
) -> Result<Vec<chariox_relay::protocol::RelayMachinePresence>, DaemonError> {
    let discovery_config =
        crate::runtime::cloud_api_client::relay_metadata_discovery_config(config).await?;
    crate::transport::relay_discovery::list_live_machines(&discovery_config).await
}

async fn invalidate_provider_catalog_caches(
    app: &Arc<Mutex<DaemonApp>>,
    provider_catalog_projection: &ProviderCatalogProjectionStore,
) {
    provider_catalog_projection.invalidate();
    if let Ok(mut app) = app.try_lock() {
        app.invalidate_provider_catalog_cache();
    }
}
