// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Namespace routing on the worker's one existing SDK channel. Identity and
//! data descriptors come from the actual process, never from request fields.
use super::{
    app_files_broker::AppFilesBroker,
    app_http::{AppHttpBroker, HttpContext},
    app_state_broker::AppStorageBroker,
    app_worker::AppWorkerError,
};
use crate::durable_state::DurableKernelStateStore;
use chariox_app_package::VerifiedApp;
use chariox_app_runtime::{
    app_outbox::EventCatalog,
    wire::RemoteError,
    worker_peer::{Broker, BrokerFuture, BrokerRequest},
    worker_process::WorkerProcess,
};
use std::sync::Arc;
use tokio::sync::Semaphore;

#[cfg(any(test, feature = "test-support"))]
#[allow(
    clippy::too_many_arguments,
    reason = "Preserve the existing broker operation signature and explicit context arguments"
)]
pub fn broker(
    store: DurableKernelStateStore,
    owner: String,
    catalog: Arc<EventCatalog>,
    admission: Arc<Semaphore>,
    process: &WorkerProcess,
    package: &impl VerifiedApp,
    http: HttpContext,
    event_config: super::app_lifecycle::EventConfig,
    routing_host: super::app_event_routing_broker::RoutingHostSlot,
    folder_grants: super::app_folder_grants::AppFolderGrantsControl,
) -> Result<Arc<dyn Broker>, AppWorkerError> {
    let tcp = super::app_tcp::TcpContext {
        runtime: http.runtime.clone(),
        vault: Arc::new(super::app_tcp::KernelTcpAccountVault(event_config.clone())),
    };
    broker_with_tcp(
        store,
        owner,
        catalog,
        admission,
        process,
        package,
        http,
        tcp,
        event_config,
        routing_host,
        folder_grants,
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "Preserve the existing broker operation signature and explicit context arguments"
)]
pub fn broker_with_tcp(
    store: DurableKernelStateStore,
    owner: String,
    catalog: Arc<EventCatalog>,
    admission: Arc<Semaphore>,
    process: &WorkerProcess,
    package: &impl VerifiedApp,
    http: HttpContext,
    tcp: super::app_tcp::TcpContext,
    event_config: super::app_lifecycle::EventConfig,
    routing_host: super::app_event_routing_broker::RoutingHostSlot,
    folder_grants: super::app_folder_grants::AppFolderGrantsControl,
) -> Result<Arc<dyn Broker>, AppWorkerError> {
    Ok(Arc::new(build(
        store,
        owner,
        catalog,
        admission,
        process,
        package,
        http,
        tcp,
        event_config,
        routing_host,
        folder_grants,
    )?))
}
#[allow(
    clippy::too_many_arguments,
    reason = "Preserve the existing build operation signature and explicit context arguments"
)]
fn build(
    store: DurableKernelStateStore,
    owner: String,
    catalog: Arc<EventCatalog>,
    admission: Arc<Semaphore>,
    process: &WorkerProcess,
    package: &impl VerifiedApp,
    http: HttpContext,
    tcp: super::app_tcp::TcpContext,
    event_config: super::app_lifecycle::EventConfig,
    routing_host: super::app_event_routing_broker::RoutingHostSlot,
    folder_grants: super::app_folder_grants::AppFolderGrantsControl,
) -> Result<BackendBroker, AppWorkerError> {
    let data = process
        .private_data()
        .map_err(|_| AppWorkerError::Unavailable)?;
    if data.installation_id() != catalog.installation_id()
        || data.generation() != catalog.generation()
        || data.release_digest() != catalog.app_catalog().package_digest()
    {
        return Err(AppWorkerError::Identity);
    }
    let app_display_name = match package.release_manifest() {
        chariox_app_package::ReleaseManifest::Node(_) => None,
        chariox_app_package::ReleaseManifest::Wasm(manifest) => manifest.display_name,
    }
    .filter(|name| !name.trim().is_empty())
    .or_else(|| {
        store
            .get_app_installation(&owner, catalog.installation_id())
            .ok()
            .and_then(|inst| inst.active.and_then(|a| a.release.display_name))
            .filter(|name| !name.trim().is_empty())
    })
    .unwrap_or_else(|| {
        if package.manifest().app_id == crate::local::BUILTIN_MAIL_APP_ID {
            "Mail".to_owned()
        } else {
            package.manifest().app_id.clone()
        }
    });
    let fence = Arc::new(tokio::sync::RwLock::new(()));
    Ok(BackendBroker {
        host: super::app_host_broker::AppHostBroker::new(
            store.clone(),
            owner.clone(),
            catalog.clone(),
            admission.clone(),
        ),
        connections: super::app_connection_broker::AppConnectionBroker::new(
            store.clone(),
            owner.clone(),
            catalog.installation_id().to_owned(),
            package.manifest().capabilities.connections.clone(),
            admission.clone(),
            event_config.clone(),
        ),
        routing: super::app_event_routing_broker::AppEventRoutingBroker::new(
            owner.clone(),
            catalog.installation_id().to_owned(),
            package.manifest().capabilities.event_routing.clone(),
            routing_host.clone(),
        ),
        schedules: super::app_schedules_broker::AppSchedulesBroker::new(
            owner.clone(),
            catalog.installation_id().to_owned(),
            package.manifest().capabilities.schedules.clone(),
            routing_host.clone(),
        ),
        agents: super::app_agents_broker::AppAgentsBroker::new(
            owner.clone(),
            catalog.installation_id().to_owned(),
            package.manifest().app_id.to_owned(),
            package
                .release_manifest()
                .wasm()
                .and_then(|manifest| manifest.display_name.clone())
                .unwrap_or_else(|| package.manifest().app_id.to_owned()),
            super::builtin_apps::agent_rights(package),
            routing_host.clone(),
        ),
        workspace: super::app_workspace_broker::AppWorkspaceBroker::new(
            store.clone(),
            owner.clone(),
            catalog.installation_id().to_owned(),
            package.manifest().capabilities.workspace.clone(),
            admission.clone(),
            event_config.clone(),
            routing_host.clone(),
        ),
        device_camera: super::app_device_camera_broker::AppDeviceCameraBroker::new(
            package.manifest().capabilities.device_camera
                && package.signer().publisher_id == "com.chariox",
            routing_host.clone(),
        ),
        device_sound: super::app_device_sound_broker::AppDeviceSoundBroker::new(
            package.manifest().capabilities.device_sound
                && super::builtin_apps::signed_by_chariox(package.signer()),
            owner.clone(),
            catalog.installation_id().to_owned(),
            routing_host.clone(),
        ),
        contacts: super::app_contacts_broker::AppContactsBroker::new(
            package.manifest().capabilities.contacts,
            owner.clone(),
            routing_host.clone(),
        ),
        state: AppStorageBroker::new(
            store.clone(),
            owner.clone(),
            catalog.clone(),
            admission.clone(),
            fence.clone(),
        ),
        http: AppHttpBroker::new(
            store.clone(),
            owner.clone(),
            catalog.app_catalog().clone(),
            package,
            data.clone(),
            admission.clone(),
            http,
        )
        .map_err(|_| AppWorkerError::Identity)?,
        tcp: super::app_tcp::AppTcpBroker::new(
            store.clone(),
            owner.clone(),
            catalog.installation_id().to_owned(),
            package,
            data.clone(),
            tcp,
        )
        .map_err(|_| AppWorkerError::Identity)?,
        validation: super::app_validation_broker::AppValidationBroker::new(
            store.clone(),
            owner.clone(),
            catalog.installation_id().to_owned(),
            catalog.generation(),
            package,
            admission.clone(),
        )
        .ok_or(AppWorkerError::Identity)?,
        logs: super::app_log_broker::AppLogBroker::new(
            store.clone(),
            owner.clone(),
            catalog.installation_id().to_owned(),
            admission.clone(),
        ),
        file_grants: super::app_file_grant_broker::AppFileGrantBroker::new(
            store.clone(),
            owner.clone(),
            catalog.clone(),
            admission.clone(),
            data.clone(),
            package,
            routing_host.clone(),
        ),
        folder_grants: super::app_file_grant_broker::AppFolderGrantBroker::new(
            store.clone(),
            folder_grants.clone(),
            owner.clone(),
            catalog.installation_id().to_owned(),
            catalog.generation(),
            admission.clone(),
            package
                .manifest()
                .capabilities
                .external_files
                .contains(&chariox_app_package::ExternalFileAccess::UserFolder),
        ),
        harnesses: super::app_harness_broker::AppHarnessBroker::new(
            store.clone(),
            folder_grants,
            owner.clone(),
            catalog.installation_id().to_owned(),
            catalog.generation(),
            admission.clone(),
            package.manifest().capabilities.harnesses.is_some(),
        ),
        snapshots: super::app_snapshot_broker::AppSnapshotBroker::new(
            store.clone(),
            owner.clone(),
            catalog.clone(),
            admission.clone(),
            data.clone(),
            fence.clone(),
        ),
        files: AppFilesBroker::new(
            store.clone(),
            owner.clone(),
            catalog.clone(),
            admission,
            data,
        ),
        publish_store: store,
        publish_owner: owner,
        publish_installation: catalog.installation_id().to_owned(),
        app_id: package.manifest().app_id.clone(),
        app_display_name,
        routing_host,
        fence,
    })
}
#[derive(Clone)]
struct BackendBroker {
    host: super::app_host_broker::AppHostBroker,
    state: AppStorageBroker,
    logs: super::app_log_broker::AppLogBroker,
    validation: super::app_validation_broker::AppValidationBroker,
    files: AppFilesBroker,
    file_grants: super::app_file_grant_broker::AppFileGrantBroker,
    folder_grants: super::app_file_grant_broker::AppFolderGrantBroker,
    harnesses: super::app_harness_broker::AppHarnessBroker,
    http: AppHttpBroker,
    tcp: super::app_tcp::AppTcpBroker,
    snapshots: super::app_snapshot_broker::AppSnapshotBroker,
    connections: super::app_connection_broker::AppConnectionBroker,
    routing: super::app_event_routing_broker::AppEventRoutingBroker,
    schedules: super::app_schedules_broker::AppSchedulesBroker,
    agents: super::app_agents_broker::AppAgentsBroker,
    workspace: super::app_workspace_broker::AppWorkspaceBroker,
    device_camera: super::app_device_camera_broker::AppDeviceCameraBroker,
    device_sound: super::app_device_sound_broker::AppDeviceSoundBroker,
    contacts: super::app_contacts_broker::AppContactsBroker,
    publish_store: DurableKernelStateStore,
    publish_owner: String,
    publish_installation: String,
    app_id: String,
    app_display_name: String,
    routing_host: super::app_event_routing_broker::RoutingHostSlot,
    /// SDK writes share it; a quiescent snapshot holds it alone.
    fence: Arc<tokio::sync::RwLock<()>>,
}
impl Broker for BackendBroker {
    fn take_response_guard(
        &self,
        id: &str,
    ) -> Option<Box<dyn chariox_app_runtime::worker_peer::ResponsePublication>> {
        self.http.take_response_guard(id)
    }
    fn begin_draining(&self) {
        self.http.begin_draining();
        self.tcp.begin_draining();
    }
    fn drain(&self) -> chariox_app_runtime::worker_peer::BrokerDrainFuture {
        let http = self.http.clone();
        let tcp = self.tcp.clone();
        let harnesses = self.harnesses.clone();
        Box::pin(async move {
            http.drain().await;
            tcp.drain().await;
            harnesses.drain().await;
        })
    }
    fn handle(&self, request: BrokerRequest) -> BrokerFuture {
        let delegate = self.clone();
        Box::pin(async move {
            if matches!(
                request.method.as_str(),
                "files.export" | "host.clipboard_write" | "host.open_link"
            ) {
                if let Some(host) = delegate.routing_host.get() {
                    super::app_host_broker::refuse_for_a_guest(&host.state, &request.callers)
                        .await?;
                }
            }
            match request.method.as_str() {
                "events.publish" => {
                    publish_outgoing_event(
                        delegate.publish_store.clone(),
                        delegate.publish_owner.clone(),
                        delegate.publish_installation.clone(),
                        request.params,
                    )
                    .await
                }
                "notifications.raise" => {
                    raise_app_notification(
                        delegate.publish_store.clone(),
                        delegate.publish_owner.clone(),
                        delegate.app_id.clone(),
                        delegate.app_display_name.clone(),
                        delegate.routing_host.clone(),
                        request.params,
                    )
                    .await
                }
                "notifications.clear" => {
                    clear_app_notifications(
                        delegate.publish_store.clone(),
                        delegate.publish_owner.clone(),
                        delegate.app_id.clone(),
                        delegate.routing_host.clone(),
                        request.params,
                    )
                    .await
                }
                name if name.starts_with("state.")
                    || name.starts_with("events.")
                    || name.starts_with("schedule.")
                    || name == "migration.step" =>
                {
                    delegate.state.dispatch(request).await
                }
                name if name.starts_with("http.") => delegate.http.dispatch(request).await,
                "tcp.connect_account" => {
                    let host = delegate.routing_host.get().ok_or_else(|| RemoteError {
                        code: "CONNECTION_UNAVAILABLE".into(),
                        message: "Open Mail and try again.".into(),
                        retryable: Some(true),
                    })?;
                    authorize_sign_in(
                        &request.callers,
                        host.state.app_control().approved_operations(),
                    )?;
                    host.state
                        .mail_manual_account(
                            delegate.publish_owner,
                            delegate.publish_installation,
                            request.params,
                        )
                        .await
                        .map_err(|error| RemoteError {
                            code: error.code,
                            message: error.message,
                            retryable: Some(false),
                        })
                }
                "tcp.connect_calendar" => {
                    let host = delegate.routing_host.get().ok_or_else(|| RemoteError {
                        code: "CONNECTION_UNAVAILABLE".into(),
                        message: "Open Mail and try again.".into(),
                        retryable: Some(true),
                    })?;
                    authorize_confirmed_setup(
                        &request.callers,
                        host.state.app_control().approved_operations(),
                        "Confirm the CalDAV server in Mail.",
                    )?;
                    host.state
                        .mail_calendar_host(
                            delegate.publish_owner,
                            delegate.publish_installation,
                            request.params,
                        )
                        .await
                        .map_err(|error| RemoteError {
                            code: error.code,
                            message: error.message,
                            retryable: Some(false),
                        })
                }
                "tcp.start_sign_in" | "tcp.sign_in_result" => {
                    let host = delegate.routing_host.get().ok_or_else(|| RemoteError {
                        code: "CONNECTION_UNAVAILABLE".into(),
                        message: "Open the App and try again.".into(),
                        retryable: Some(true),
                    })?;
                    let (owner, installation) =
                        (delegate.publish_owner, delegate.publish_installation);
                    if request.method == "tcp.start_sign_in" {
                        let by_agent = authorize_sign_in(
                            &request.callers,
                            host.state.app_control().approved_operations(),
                        )?;
                        host.state
                            .start_sign_in_for_app(owner, installation, by_agent, request.params)
                            .await
                    } else {
                        host.state
                            .sign_in_result_for_app(&owner, &installation, request.params)
                            .await
                    }
                    .map_err(|error| RemoteError {
                        code: error.code,
                        message: error.message,
                        retryable: Some(false),
                    })
                }
                name if name.starts_with("tcp.") || name.starts_with("dns.") => {
                    delegate.tcp.dispatch(request).await
                }
                "files.atomic_replace" => {
                    let _write = delegate.fence.read().await;
                    delegate.files.dispatch(request).await
                }
                "files.import" => {
                    let _write = delegate.fence.read().await;
                    delegate.file_grants.dispatch(request).await
                }
                "files.snapshot" => delegate.snapshots.dispatch(request).await,
                "connections.list" | "connections.action" => {
                    delegate.connections.dispatch(request).await
                }
                name if name.starts_with("routing.") => delegate.routing.dispatch(request).await,
                name if name.starts_with("schedules.") => {
                    delegate.schedules.dispatch(request).await
                }
                name if name.starts_with("workspace.") => {
                    delegate.workspace.dispatch(request).await
                }
                name if name.starts_with("contacts.") => delegate.contacts.dispatch(request).await,
                "device.camera" => delegate.device_camera.dispatch(request).await,
                "device.sound" => delegate.device_sound.dispatch(request).await,
                "host.pick_file"
                | "host.pick_file_status"
                | "host.pick_file_cancel"
                | "files.export" => delegate.file_grants.dispatch(request).await,
                "host.pick_folder"
                | "host.pick_folder_status"
                | "host.pick_folder_cancel"
                | "folders.list"
                | "folders.read"
                | "folders.write"
                | "folders.remove" => delegate.folder_grants.dispatch(request).await,
                "harnesses.launch" | "harnesses.wait" | "harnesses.cancel" => {
                    delegate.harnesses.dispatch(request).await
                }
                "host.clipboard_write" | "host.open_link" => delegate.host.dispatch(request).await,
                "host.notify_person" | "agents.list" | "agents.prompt" => {
                    delegate.agents.dispatch(request).await
                }
                "log.write" => delegate.logs.dispatch(request).await,
                "validation.request" | "validation.status" => {
                    delegate.validation.dispatch(request).await
                }
                _ => Err(RemoteError {
                    code: "METHOD_UNAVAILABLE".into(),
                    message: "App capability is unavailable".into(),
                    retryable: Some(false),
                }),
            }
        })
    }
}

async fn publish_outgoing_event(
    store: DurableKernelStateStore,
    owner: String,
    installation: String,
    params: serde_json::Value,
) -> Result<serde_json::Value, RemoteError> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Params {
        event_name: String,
        event_version: u32,
        occurrence_id: String,
        occurred_at_ms: u64,
        payload: serde_json::Value,
    }
    let params: Params = serde_json::from_value(params).map_err(|_| RemoteError {
        code: "INVALID_ARGUMENT".into(),
        message: "Invalid events.publish parameters".into(),
        retryable: Some(false),
    })?;
    if params.event_version == 0 {
        return Err(RemoteError {
            code: "INVALID_ARGUMENT".into(),
            message: "Invalid events.publish eventVersion".into(),
            retryable: Some(false),
        });
    }
    let valid_id = {
        let mut parts = params.occurrence_id.split('.');
        let p0 = parts.next();
        let p1 = parts.next();
        let p2 = parts.next();
        p0 == Some("evt1")
            && p1 == Some(params.occurred_at_ms.to_string().as_str())
            && p2.is_some_and(|h| {
                h.len() == 64
                    && h.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
            && parts.next().is_none()
            && params.occurrence_id.len() <= 87
    };
    if !valid_id || params.event_name.is_empty() || params.event_version == 0 {
        return Err(RemoteError {
            code: "INVALID_ARGUMENT".into(),
            message: "Invalid evt1 occurrenceId or eventName".into(),
            retryable: Some(false),
        });
    }
    let now_ms = crate::session::unix_epoch_ms();
    let published = tokio::task::spawn_blocking(move || {
        store.publish_outgoing_app_event(
            &owner,
            &installation,
            &params.event_name,
            &params.occurrence_id,
            &params.payload,
            now_ms,
        )
    })
    .await
    .map_err(|_| RemoteError {
        code: "STORAGE_UNAVAILABLE".into(),
        message: "Failed to publish outgoing App event".into(),
        retryable: Some(true),
    })?
    .map_err(|error| RemoteError {
        code: "STORAGE_UNAVAILABLE".into(),
        message: error.to_string(),
        retryable: Some(true),
    })?;
    Ok(serde_json::json!({ "published": published }))
}

async fn raise_app_notification(
    store: DurableKernelStateStore,
    owner: String,
    app_id: String,
    display_name: String,
    routing_host: super::app_event_routing_broker::RoutingHostSlot,
    params: serde_json::Value,
) -> Result<serde_json::Value, RemoteError> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Params {
        item_id: String,
        title: String,
        #[serde(default)]
        body: Option<String>,
        #[serde(default)]
        item_data: Option<serde_json::Value>,
    }
    let params: Params = serde_json::from_value(params).map_err(|_| RemoteError {
        code: "INVALID_ARGUMENT".into(),
        message: "Invalid notifications.raise parameters".into(),
        retryable: Some(false),
    })?;
    let host = routing_host.get();
    let (authority_owner, kernel_id) = match &host {
        Some(host) => (
            host.state.provider_account_authority_owner_user_id(&owner),
            host.state.provider_login_kernel_id(),
        ),
        None => (owner.clone(), String::new()),
    };
    let raised = tokio::task::spawn_blocking(move || {
        crate::runtime::person_inbox::app::raise_app_notification_in_store(
            &store,
            crate::runtime::person_inbox::app::AppNotificationInput {
                owner_user_id: &owner,
                authority_owner: &authority_owner,
                kernel_id: &kernel_id,
                app_id: &app_id,
                display_name: &display_name,
                item_id: &params.item_id,
                title: &params.title,
                body: params.body,
                item_data: params.item_data,
            },
        )
    })
    .await
    .map_err(|_| RemoteError {
        code: "STORAGE_UNAVAILABLE".into(),
        message: "Failed to store App notification".into(),
        retryable: Some(true),
    })?
    .map_err(|error| RemoteError {
        code: "INVALID_ARGUMENT".into(),
        message: error.to_string(),
        retryable: Some(false),
    })?;
    if raised.is_some() {
        if let Some(host) = host {
            host.state.record_person_inbox_change();
        }
    }
    Ok(serde_json::json!({ "cardId": raised }))
}

async fn clear_app_notifications(
    store: DurableKernelStateStore,
    owner: String,
    app_id: String,
    routing_host: super::app_event_routing_broker::RoutingHostSlot,
    params: serde_json::Value,
) -> Result<serde_json::Value, RemoteError> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Params {
        #[serde(default)]
        item_ids: Vec<String>,
    }
    let params: Params = serde_json::from_value(params).map_err(|_| RemoteError {
        code: "INVALID_ARGUMENT".into(),
        message: "Invalid notifications.clear parameters".into(),
        retryable: Some(false),
    })?;
    let host = routing_host.get();
    let cleared = tokio::task::spawn_blocking(move || {
        crate::runtime::person_inbox::app::clear_app_notifications_in_store(
            &store,
            &owner,
            &app_id,
            &params.item_ids,
        )
    })
    .await
    .map_err(|_| RemoteError {
        code: "STORAGE_UNAVAILABLE".into(),
        message: "Failed to clear App notifications".into(),
        retryable: Some(true),
    })?
    .map_err(|error| RemoteError {
        code: "STORAGE_UNAVAILABLE".into(),
        message: error.to_string(),
        retryable: Some(true),
    })?;
    if cleared > 0 {
        if let Some(host) = host {
            host.state.record_person_inbox_change();
        }
    }
    Ok(serde_json::json!({ "cleared": cleared }))
}

#[cfg(any(test, feature = "test-support"))]
#[allow(
    clippy::too_many_arguments,
    reason = "Preserve the existing fixture_http operation signature and explicit context arguments"
)]
pub fn fixture_http(
    store: DurableKernelStateStore,
    owner: String,
    catalog: Arc<EventCatalog>,
    admission: Arc<Semaphore>,
    process: &WorkerProcess,
    package: &impl VerifiedApp,
    http: HttpContext,
    network: Arc<super::app_http::fixture::NetworkFixture>,
) -> Result<Arc<dyn Broker>, AppWorkerError> {
    let tcp = super::app_tcp::TcpContext {
        runtime: http.runtime.clone(),
        vault: Arc::new(super::app_tcp::KernelTcpAccountVault(Default::default())),
    };
    let folder_grants = super::app_folder_grants::AppFolderGrantsControl::new(
        store.path().with_extension("app-folder-grants.sqlite"),
    );
    let broker = build(
        store,
        owner,
        catalog,
        admission,
        process,
        package,
        http,
        tcp,
        Default::default(),
        Default::default(),
        folder_grants,
    )?;
    broker.http.fixture_network(network);
    Ok(Arc::new(broker))
}

/// Sign-in opens the provider's own sign-in page for the person: the person or an agent may start
/// it directly without a pre-sign-in confirmation card, while background work and invalid callers
/// are refused.
fn authorize_sign_in(
    callers: &[serde_json::Value],
    approved: &super::app_approved_operations::ApprovedOperations,
) -> Result<Option<String>, RemoteError> {
    use super::state::Acting;
    match Acting::of(callers, approved) {
        Ok(Acting::Person) => Ok(None),
        Ok(Acting::Approved(agent)) | Ok(Acting::Agent(agent)) => Ok(Some(agent)),
        _ => Err(RemoteError {
            code: "APPROVAL_REQUIRED".into(),
            message: "Start sign-in from the person or an agent turn.".into(),
            retryable: Some(false),
        }),
    }
}

/// A setup only the person starts, or an agent whose action the person confirmed (then its id).
fn authorize_confirmed_setup(
    callers: &[serde_json::Value],
    approved: &super::app_approved_operations::ApprovedOperations,
    refusal: &str,
) -> Result<Option<String>, RemoteError> {
    use super::state::Acting;
    match Acting::of(callers, approved) {
        Ok(Acting::Person) => Ok(None),
        Ok(Acting::Approved(agent)) => Ok(Some(agent)),
        _ => Err(RemoteError {
            code: "APPROVAL_REQUIRED".into(),
            message: refusal.into(),
            retryable: Some(false),
        }),
    }
}

#[test]
fn calendar_setup_accepts_only_live_approved_operations_or_the_person() {
    let approved = super::app_approved_operations::ApprovedOperations::default();
    let person = serde_json::json!({"kind":"human","id":"owner"});
    let agent = serde_json::json!({"kind":"agent","id":"assistant","operation_id":"setup"});
    let authorize =
        |callers: &[serde_json::Value]| authorize_confirmed_setup(callers, &approved, "no");
    assert_eq!(authorize(std::slice::from_ref(&person)).unwrap(), None);
    let guard = approved.approve("setup");
    assert_eq!(
        authorize(std::slice::from_ref(&agent)).unwrap().as_deref(),
        Some("assistant")
    );
    drop(guard);
    assert_eq!(
        authorize(&[person, agent]).unwrap_err().code,
        "APPROVAL_REQUIRED"
    );
}

#[test]
fn card_276_sign_in_accepts_unconfirmed_agent_and_person_and_refuses_background() {
    let approved = super::app_approved_operations::ApprovedOperations::default();
    let person = serde_json::json!({"kind":"human","id":"owner"});
    let agent = serde_json::json!({"kind":"agent","id":"assistant","operation_id":"sign-in"});
    let other_agent = serde_json::json!({"kind":"agent","id":"other","operation_id":"sign-in-2"});
    let background = serde_json::json!({"kind":"background","id":"cron"});
    let missing_id = serde_json::json!({"kind":"agent","id":""});
    assert_eq!(
        authorize_sign_in(std::slice::from_ref(&person), &approved).unwrap(),
        None
    );
    assert_eq!(
        authorize_sign_in(std::slice::from_ref(&agent), &approved)
            .unwrap()
            .as_deref(),
        Some("assistant")
    );
    assert_eq!(
        authorize_sign_in(&[person, agent.clone()], &approved)
            .unwrap()
            .as_deref(),
        Some("assistant")
    );
    let _guard = approved.approve("sign-in");
    assert_eq!(
        authorize_sign_in(std::slice::from_ref(&agent), &approved)
            .unwrap()
            .as_deref(),
        Some("assistant")
    );
    for refused in [
        &[][..],
        std::slice::from_ref(&background),
        std::slice::from_ref(&missing_id),
        &[agent, other_agent][..],
    ] {
        assert_eq!(
            authorize_sign_in(refused, &approved).unwrap_err().code,
            "APPROVAL_REQUIRED"
        );
    }
}
