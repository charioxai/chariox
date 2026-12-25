//! Upper-crate service wiring for `DaemonApp`: implements `AppControlPort`, registers the
//! startup factory invoked by `DaemonApp::bootstrap`, and provides typed accessors on `DaemonApp`.

use std::any::Any;
use std::collections::BTreeSet;
use std::sync::Arc;

use tokio::sync::RwLock;

use crate::agent::AgentInstance;
use crate::app::DaemonApp;
use crate::config::DaemonConfig;
use crate::durable_state::DurableKernelStateStore;
use crate::error::DaemonError;
use crate::runtime::app_control::AppControlService;
use crate::runtime::kernel_browser_host::KernelBrowserHost;
use crate::runtime::projection::DaemonConfigProjectionStore;
use crate::runtime::state::PendingAgentContextHandoffStore;
use crate::transport::relay_client::{
    ConnectedRelays, RelayClientState, SlicePrivateRelayConnectors,
};
use chariox_kernel_base::app::upper_services::UpperAppBundle;

pub(crate) fn upper_app_bootstrap(
    config: &DaemonConfig,
    durable_state: &DurableKernelStateStore,
    config_projection: &DaemonConfigProjectionStore,
    dictation: &Arc<crate::dictation::DictationService>,
    voice_replies: &Arc<chariox_kernel_base::device_shared::voice_replies::ReplyListeners>,
) -> Result<UpperAppBundle, DaemonError> {
    let device_bundle = chariox_kernel_device::build_device_services(
        config,
        Arc::clone(dictation),
        Arc::clone(voice_replies),
    );
    let calls_for_flags = Arc::clone(&device_bundle.calls);
    let call_agent_flags: Arc<dyn Fn(&str, &str) -> (bool, bool) + Send + Sync> =
        Arc::new(move |session_id, agent_id| {
            (
                calls_for_flags
                    .active_agent_call_of(session_id, agent_id)
                    .is_some(),
                calls_for_flags
                    .agent_call_of(session_id, agent_id)
                    .is_some(),
            )
        });
    let kernel_browser_host = {
        let host = KernelBrowserHost::for_database(
            config.private_runtime_state_root(),
            &config.durable_state_path(),
            config.user_config.browser.h264,
        )
        .map_err(|_| DaemonError::InvalidConfig {
            field: "durable_state_path",
            message: "must be an absolute file path for private App storage",
        })?;
        if let Err(error) = host.sync_cloud_owner(config.owner_user_id()) {
            tracing::warn!(%error, "Row 1547: failed to align browser profile owner on startup");
        }
        host
    };

    let app_control = AppControlService::with_vault_config(
        durable_state.clone(),
        config.user_config.credential_vault.clone(),
        config.daemon_id.clone(),
    );
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    app_control
        .lifecycle()
        .attach_event_config(config_projection.clone());

    let relay_client_state = Arc::new(RwLock::new(RelayClientState::with_pinned_peer_public_keys(
        DaemonConfig::relay_peer_public_key_entries(),
    )));
    let slice_private_relay_connectors: SlicePrivateRelayConnectors = Arc::default();
    let connected_relays = Arc::new(ConnectedRelays {
        primary: Arc::clone(&relay_client_state),
        slice_private: slice_private_relay_connectors,
    });

    let restore_state = Arc::clone(&relay_client_state);
    let restore_workflow_publication_tunnels = Box::new(
        move |sessions: &crate::session::SessionService,
              now_ms: u64|
              -> Result<usize, DaemonError> {
            let mut relay_state =
                restore_state
                    .try_write()
                    .map_err(|error| DaemonError::LocalTransport {
                        operation: "restore workflow publication tunnels",
                        message: error.to_string(),
                    })?;
            let targets =
                crate::runtime::state::workflow_publication_endpoint_runtime::durable_workflow_publication_tunnels(
                    sessions,
                    now_ms,
                );
            let restored = targets.len();
            for target in targets {
                relay_state.upsert_display_tunnel(target);
            }
            Ok(restored)
        },
    );

    Ok(UpperAppBundle {
        relay_peer_port: Arc::clone(&connected_relays)
            as Arc<dyn chariox_kernel_base::transport::relay_ports::RelayPeerPort>,
        relay_peer_client_port: connected_relays,
        app_control: Arc::new(app_control),
        kernel_browser_host: Arc::new(kernel_browser_host),
        pending_agent_context_handoffs: Arc::new(PendingAgentContextHandoffStore::default()),
        calls_service: device_bundle.calls,
        call_agent_flags,
        device_services: device_bundle.device,
        voice_service: device_bundle.voice,
        restore_workflow_publication_tunnels,
    })
}

struct UpperSliceExecutionPort;

impl crate::runtime::state::SliceExecutionPort for UpperSliceExecutionPort {
    fn register_room_selkies_display_endpoint<'a>(
        &'a self,
        relay_peer_client: &'a Arc<
            dyn chariox_kernel_base::transport::relay_ports::RelayPeerClientPort,
        >,
        config_relay_url: Option<String>,
        slice_id: &'a str,
        viewer_public_key: String,
        worker_public_key: String,
    ) -> crate::runtime::state::SlicePortFuture<
        'a,
        Result<crate::slice::SliceDisplayEndpoint, DaemonError>,
    > {
        Box::pin(
            crate::runtime::slice_command_executor::register_room_selkies_display_endpoint_via_port(
                relay_peer_client,
                config_relay_url,
                slice_id,
                viewer_public_key,
                worker_public_key,
            ),
        )
    }

    fn delete_agent_slice_if_unused<'a>(
        &'a self,
        runtime_state: &'a crate::runtime::state::KernelRuntimeState,
        config_projection: &'a DaemonConfigProjectionStore,
        relay_peer_client: Arc<
            dyn chariox_kernel_base::transport::relay_ports::RelayPeerClientPort,
        >,
        slice: &'a crate::slice::SliceRecord,
    ) -> crate::runtime::state::SlicePortFuture<'a, Result<(), DaemonError>> {
        Box::pin(
            crate::runtime::slice_command_executor::delete_agent_slice_if_unused(
                runtime_state,
                config_projection,
                relay_peer_client,
                slice,
            ),
        )
    }
}

pub fn register_upper_app_bootstrap() {
    chariox_kernel_base::app::upper_services::register_upper_app_bootstrap(upper_app_bootstrap);
    crate::runtime::state::register_slice_execution_port(Arc::new(UpperSliceExecutionPort));
}

pub(crate) trait DaemonAppUpperExt: crate::runtime::state::DaemonAppStateExt {
    fn relay_client_state(&self) -> Arc<RwLock<RelayClientState>>;
    fn connected_relays(&self) -> ConnectedRelays;
}

impl DaemonAppUpperExt for DaemonApp {
    fn relay_client_state(&self) -> Arc<RwLock<RelayClientState>> {
        self.connected_relays().primary
    }

    fn connected_relays(&self) -> ConnectedRelays {
        self.relay_peer_port()
            .as_any()
            .downcast_ref::<ConnectedRelays>()
            .expect("DaemonApp relay_peer_port must be ConnectedRelays in chariox-kernel")
            .clone()
    }
}
