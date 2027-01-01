use std::sync::Arc;

use tokio::sync::RwLock;

use crate::config::DaemonConfig;
use crate::error::DaemonError;
use crate::local::{LocalDaemonRequest, LocalDaemonResponse};
use crate::managed_context::outbound_service::{
    start_managed_context_outbound_operation, ManagedContextOutboundCaller,
    ManagedContextOutboundOperationStore,
};
use crate::transport::relay_client::RelayClientState;

/// Who asked for a transfer, and from which session.
#[derive(Clone, Copy)]
pub(crate) struct OutboundRequester<'a> {
    pub user_id: &'a str,
    pub session_id: Option<&'a str>,
    pub defer_transient_stopped_report: bool,
}

/// A copy to a new machine that never shows on the source cannot be told from one that never arrived: the source says when
/// the start request reached it and what it answered (ids and the outcome only).
pub(crate) fn execute_managed_context_outbound_request(
    config: DaemonConfig,
    relay_state: Arc<RwLock<RelayClientState>>,
    store: ManagedContextOutboundOperationStore,
    provider_account_profiles: crate::account_profile::ProviderAccountProfileRegistry,
    runtime: crate::runtime::state::KernelRuntimeState,
    requester: OutboundRequester<'_>,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let ids = start_request_ids(&request);
    if let Some(ids) = &ids {
        crate::logging::info_with_fields(
            "managed_context.outbound",
            "managed context transfer start received",
            ids.clone(),
        );
    }
    let result = run_managed_context_outbound_request(
        config,
        relay_state,
        store,
        provider_account_profiles,
        runtime,
        requester,
        request,
    );
    if let Some(mut fields) = ids {
        let outcome = match &result {
            Ok(LocalDaemonResponse::ManagedContextTransferStarted { status, .. }) => {
                fields["context_id"] = serde_json::json!(status.context_id);
                fields["phase"] = serde_json::to_value(status.phase).unwrap_or_default();
                "managed context transfer start answered"
            }
            Ok(_) => "managed context transfer start answered",
            Err(error) => {
                fields["code"] = serde_json::json!(match error {
                    DaemonError::ManagedContext { code, .. } => *code,
                    _ => "refused",
                });
                "managed context transfer start refused"
            }
        };
        crate::logging::info_with_fields("managed_context.outbound", outcome, fields);
    }
    result
}

/// Ids only: no plan content, ticket secrets or paths.
fn start_request_ids(request: &LocalDaemonRequest) -> Option<serde_json::Value> {
    let LocalDaemonRequest::StartManagedContextTransfer(start) = request else {
        return None;
    };
    let (context_id, environment_id, target) = match (&start.ticket, &start.owner_managed) {
        (Some(ticket), _) => (
            Some(ticket.context_plan.package_binding().context_id),
            Some(ticket.environment_id.clone()),
            Some(&ticket.target),
        ),
        (None, Some(owner)) => (None, None, Some(&owner.target)),
        (None, None) => (None, None, None),
    };
    Some(serde_json::json!({
        "context_id": context_id,
        "environment_id": environment_id,
        "target_kernel_id": target.map(|target| target.kernel_id.clone()),
        "target_machine_id": target.map(|target| target.machine_id.clone()),
        "interactive": start.interactive,
    }))
}

fn run_managed_context_outbound_request(
    config: DaemonConfig,
    relay_state: Arc<RwLock<RelayClientState>>,
    store: ManagedContextOutboundOperationStore,
    provider_account_profiles: crate::account_profile::ProviderAccountProfileRegistry,
    runtime: crate::runtime::state::KernelRuntimeState,
    requester: OutboundRequester<'_>,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let caller_user_id = requester.user_id;
    authorize_source_user(&config, caller_user_id)?;
    match request {
        LocalDaemonRequest::StartManagedContextTransfer(request) => {
            let request = *request;
            let ticket = match (request.ticket, request.owner_managed) {
                (Some(ticket), None)
                    if ticket.context_plan.package_binding().destination.is_none() =>
                {
                    ticket
                }
                (None, Some(selection)) if request.interactive => {
                    // Refuse an event connection that cannot be copied before the
                    // transfer asks Cloud for authority.
                    let source =
                        crate::managed_context::outbound_service::EventConnectionSource::new(
                            runtime.event_connection_registry().clone(),
                            &config,
                            caller_user_id,
                        );
                    crate::managed_context::event_connections::export_selected(
                        &selection.context_selection.event_connections,
                        &source.registry,
                        &source.owner_user_id,
                    )?;
                    let relay = relay_state.try_read().map_err(|_| {
                        crate::managed_context::owner_managed::admission_error(
                            "source kernel relay is temporarily unavailable",
                        )
                    })?;
                    if !relay.connected() {
                        return Err(crate::managed_context::owner_managed::admission_error(
                            "Source kernel is offline or stale",
                        ));
                    }
                    drop(relay);
                    store.prepare_owner_ticket(&config, &runtime, selection)?
                }
                _ => {
                    return Err(crate::managed_context::owner_managed::admission_error(
                        "select exactly one of ticket or interactive ownerManaged",
                    ))
                }
            };
            let status = start_managed_context_outbound_operation(
                config,
                crate::transport::relay_client::relay_peer_port_for_state(relay_state),
                store,
                provider_account_profiles,
                ticket,
                Some(ManagedContextOutboundCaller {
                    runtime: Arc::new(runtime),
                    user_id: caller_user_id.to_string(),
                    session_id: requester.session_id.map(str::to_owned),
                    launch_id: request.launch_id,
                    defer_transient_stopped_report: requester.defer_transient_stopped_report,
                }),
                request.interactive,
            )?;
            let mut status = status;
            let copy_summary = take_local_copy_summary(&mut status);
            Ok(LocalDaemonResponse::ManagedContextTransferStarted {
                status,
                copy_summary,
            })
        }
        LocalDaemonRequest::GetManagedContextTransferStatus(request) => {
            store.authorize_status_owner(&config, &request.context_id)?;
            let status =
                store
                    .get(&request.context_id)
                    .ok_or_else(|| DaemonError::ManagedContext {
                        code: "managed_context_transfer_not_found",
                        operation: "get managed context transfer",
                        message: format!(
                            "managed-context transfer `{}` was not found",
                            request.context_id
                        ),
                        retryable: false,
                    })?;
            let mut status = status;
            let copy_summary = take_local_copy_summary(&mut status);
            Ok(LocalDaemonResponse::ManagedContextTransferStatus {
                status,
                copy_summary,
            })
        }
        _ => Err(DaemonError::LocalTransport {
            operation: "managed context outbound control",
            message: "unsupported request".to_string(),
        }),
    }
}

fn authorize_source_user(config: &DaemonConfig, caller_user_id: &str) -> Result<(), DaemonError> {
    let cloud_user_id = config
        .cloud_relay
        .as_ref()
        .map(|profile| profile.user_id.as_str())
        .ok_or_else(|| DaemonError::ManagedContext {
            code: "managed_context_source_unavailable",
            operation: "authorize managed context transfer",
            message: "source kernel is not connected to Chariox Cloud".to_string(),
            retryable: true,
        })?;
    if caller_user_id != crate::session::DEFAULT_LOCAL_USER_ID && caller_user_id != cloud_user_id {
        return Err(DaemonError::ManagedContext {
            code: "unauthorized",
            operation: "authorize managed context transfer",
            message: "managed-context transfer belongs to another Cloud user".to_string(),
            retryable: false,
        });
    }
    Ok(())
}

// Both the status and the public receipt reject unknown fields. Keep the
// optional display text on the local envelope so existing readers can ignore it.
fn take_local_copy_summary(
    status: &mut crate::managed_context::outbound_service::ManagedContextOutboundOperationStatus,
) -> Option<String> {
    let receipt = status.receipt.as_mut()?;
    let summary = receipt.copy_summary.take();
    if status.phase
        == crate::managed_context::outbound_service::ManagedContextOutboundOperationPhase::Completed
        && receipt.destination.is_some()
    {
        summary
    } else {
        None
    }
}

#[cfg(feature = "test-group-runtime")]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PersistedCloudRelayProfile;

    #[test]
    fn only_a_completed_local_owner_copy_shows_the_summary() {
        use crate::managed_context::outbound_service::{
            ManagedContextOutboundOperationPhase as Phase, ManagedContextOutboundOperationStatus,
        };
        use crate::managed_context::owner_managed::OwnerManagedDestination;
        #[derive(serde::Deserialize)]
        enum PreviousResponse {
            ManagedContextTransferStatus {
                status: ManagedContextOutboundOperationStatus,
            },
        }

        let destination = OwnerManagedDestination::OwnerManagedMachine {
            machine_id: "studio".into(),
            kernel_id: "target".into(),
        };
        let mut status: ManagedContextOutboundOperationStatus = serde_json::from_value(serde_json::json!({
            "contextId": "id", "planDigest": "plan", "phase": "completed", "acceptedBytes": 1,
            "packageSizeBytes": 1, "retryable": false, "updatedAtMs": 1,
            "receipt": {
                "destination": destination, "transferId":"transfer", "archiveSha256":"archive",
                "planDigest":"plan", "development":{"kind":"empty"}, "kernelContext":{"kind":"empty"},
                "receiptSha256":"receipt", "copySummary":"GitHub connection copied to Studio"
            }
        })).unwrap();
        let mut failed = status.clone();
        failed.phase = Phase::Failed;
        assert!(take_local_copy_summary(&mut failed).is_none());
        let mut managed = status.clone();
        managed.receipt.as_mut().unwrap().destination = None;
        assert!(take_local_copy_summary(&mut managed).is_none());
        let copy_summary = take_local_copy_summary(&mut status);
        let wire = serde_json::to_value(LocalDaemonResponse::ManagedContextTransferStatus {
            status: status.clone(),
            copy_summary,
        })
        .unwrap();
        let local = &wire["ManagedContextTransferStatus"];
        assert_eq!(local["copySummary"], "GitHub connection copied to Studio");
        assert!(local["status"]["receipt"].get("copySummary").is_none());
        let PreviousResponse::ManagedContextTransferStatus { status: read } =
            serde_json::from_value(wire).unwrap();
        assert_eq!(read, status);
        status.receipt = None;
        assert!(take_local_copy_summary(&mut status).is_none());
    }

    #[test]
    fn source_transfer_allows_only_the_local_owner_or_cloud_owner() {
        let mut config = DaemonConfig::for_tests();
        assert!(authorize_source_user(&config, crate::session::DEFAULT_LOCAL_USER_ID).is_err());
        config.cloud_relay = Some(PersistedCloudRelayProfile {
            kernel_id: None,
            kernel_credential: None,
            kernel_public_key_thumbprint: None,
            user_id: "cloud-user-1".to_string(),
            ..PersistedCloudRelayProfile::default()
        });

        authorize_source_user(&config, crate::session::DEFAULT_LOCAL_USER_ID)
            .expect("local kernel owner");
        authorize_source_user(&config, "cloud-user-1").expect("Cloud owner");
        assert!(authorize_source_user(&config, "cloud-user-2").is_err());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn owner_copy_refuses_an_unusable_event_connection_before_any_operation_starts() {
        use crate::managed_context::outbound_service::{
            ManagedContextOutboundOperationStore, ManagedContextTransferTarget,
        };
        use crate::managed_context::owner_managed::{
            OwnerManagedContextSelection, OwnerManagedDevelopmentSelection,
            OwnerManagedKernelSelection, OwnerManagedTransfer,
        };
        use crate::managed_context::package::ManagedContextEventConnectionSelection;
        crate::test_support::isolated_env_test!();
        let _lock = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-owner-event-preflight-{:032x}",
            rand::random::<u128>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let mut config = DaemonConfig::for_tests();
        config.user_config.state.path = Some(root.join("state.db").display().to_string());
        config.user_config_path = root.join("config.toml");
        config.user_config.history.operational.path =
            Some(root.join("history.db").display().to_string());
        config.user_config.artifacts.operational.root =
            Some(root.join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path =
            Some(root.join("artifacts.db").display().to_string());
        config = config.with_session_history_root(root.join("sessions"));
        config.cloud_relay = Some(PersistedCloudRelayProfile {
            account_id: "account".into(),
            user_id: "owner".into(),
            realm_id: "realm".into(),
            machine_id: Some(config.host_machine_id.clone()),
            kernel_id: Some(config.daemon_id.clone()),
            kernel_credential: Some("synthetic-test-enrollment".into()),
            kernel_public_key_thumbprint: Some(
                crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key),
            ),
            ..Default::default()
        });
        let app = crate::app::DaemonApp::bootstrap(config.clone()).unwrap();
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
            Arc::new(tokio::sync::Mutex::new(app)),
            1,
        );
        let runtime = router.runtime_state();
        let store = ManagedContextOutboundOperationStore::open(root.join("outbound")).unwrap();
        let start = |connection_id: &str| {
            let selection = OwnerManagedTransfer {
                target: ManagedContextTransferTarget {
                    relay_realm_id: "realm".into(),
                    machine_id: "target-machine".into(),
                    kernel_id: "target-kernel".into(),
                    relay_public_key: config.relay_public_key.clone(),
                    key_thumbprint: crate::runtime::terminal_pairings::public_key_thumbprint(
                        &config.relay_public_key,
                    ),
                },
                context_selection: OwnerManagedContextSelection {
                    event_connections: ManagedContextEventConnectionSelection::Selected {
                        connection_ids: vec![connection_id.to_string()],
                    },
                    kernel_context: OwnerManagedKernelSelection::Empty,
                    development_setup: OwnerManagedDevelopmentSelection::Empty,
                },
            };
            execute_managed_context_outbound_request(
                config.clone(),
                Arc::new(RwLock::new(
                    crate::transport::relay_client::RelayClientState::default(),
                )),
                store.clone(),
                runtime.provider_account_profile_registry().clone(),
                runtime.clone(),
                OutboundRequester {
                    user_id: "owner",
                    session_id: None,
                    defer_transient_stopped_report: false,
                },
                LocalDaemonRequest::StartManagedContextTransfer(Box::new(
                    crate::local::StartManagedContextTransferRequest {
                        ticket: None,
                        owner_managed: Some(selection),
                        interactive: true,
                        launch_id: None,
                    },
                )),
            )
            .unwrap_err()
        };
        let code = |error: DaemonError| match error {
            DaemonError::ManagedContext { code, .. } => code,
            other => panic!("expected a managed-context refusal, got {other:?}"),
        };
        let logs = crate::logging::capture::start();
        assert_eq!(code(start("connection-a")), "event_connection_not_found");
        let lines = logs
            .records()
            .into_iter()
            .filter(|line| line.contains("managed_context.outbound"))
            .collect::<Vec<_>>();
        assert_eq!(
            lines.len(),
            2,
            "one line on receipt and one on the answer: {lines:?}"
        );
        assert!(lines[0].contains("start received") && lines[0].contains("target-kernel"));
        assert!(
            lines[1].contains("start refused") && lines[1].contains("event_connection_not_found")
        );
        drop(logs);
        runtime
            .event_connection_registry()
            .upsert(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "event-owner-secret-a",
                chariox_event_protocol::AegsConnectionSummary {
                    generator_id: "dev.chariox.github".to_string(),
                    connection_id: "connection-a".to_string(),
                    status: crate::local::EventConnectionStatus::Pending,
                    metadata: serde_json::json!({}),
                    expires_at_ms: None,
                    updated_at_ms: 1,
                },
            )
            .unwrap();
        let pending = start("connection-a");
        assert!(
            pending.to_string().contains("GitHub connection"),
            "{pending}"
        );
        assert_eq!(code(pending), "event_connection_not_ready");
        std::fs::remove_dir_all(root).unwrap();
    }
}
