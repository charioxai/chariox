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
use crate::extension::RemoteExtensionTool;
use crate::runtime::app_control::AppControlService;
use crate::runtime::kernel_browser_host::KernelBrowserHost;
use crate::runtime::projection::DaemonConfigProjectionStore;
use crate::runtime::state::PendingAgentContextHandoffStore;
use crate::transport::relay_client::{
    ConnectedRelays, RelayClientState, SlicePrivateRelayConnectors,
};
use chariox_kernel_base::app::upper_services::{AppControlPort, UpperAppBundle};

impl AppControlPort for AppControlService {
    fn enroll_owner(&self, old: &str, new: &str) -> Result<(), DaemonError> {
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        {
            AppControlService::enroll_owner(self, old, new)
        }
        #[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
        {
            let _ = (old, new);
            Ok(())
        }
    }

    fn app_extension_tools_for_agent(
        &self,
        agent: &AgentInstance,
        occupied: &BTreeSet<String>,
    ) -> Result<Vec<RemoteExtensionTool>, DaemonError> {
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        {
            AppControlService::app_extension_tools_for_agent(self, agent, occupied).map_err(
                |error| DaemonError::LocalTransport {
                    operation: "remote App tool catalog",
                    message: error.to_string(),
                },
            )
        }
        #[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
        {
            let _ = (agent, occupied);
            Ok(Vec::new())
        }
    }

    fn turned_off_for(&self, agent: &AgentInstance) -> Vec<String> {
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        {
            AppControlService::turned_off_for(self, agent)
        }
        #[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
        {
            let _ = agent;
            Vec::new()
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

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
            Ok(
                crate::runtime::state::workflow_publication_endpoint_runtime::restore_durable_workflow_publication_tunnels(
                    &mut relay_state,
                    sessions,
                    now_ms,
                ),
            )
        },
    );

    Ok(UpperAppBundle {
        relay_peer_port: connected_relays,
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

pub fn register_upper_app_bootstrap() {
    chariox_kernel_base::app::upper_services::register_upper_app_bootstrap(upper_app_bootstrap);
}

pub(crate) trait DaemonAppUpperExt {
    fn relay_client_state(&self) -> Arc<RwLock<RelayClientState>>;
    fn connected_relays(&self) -> ConnectedRelays;
    fn app_control_service(&self) -> AppControlService;
    fn pending_agent_context_handoff_store(&self) -> PendingAgentContextHandoffStore;
    fn kernel_browser_host(&self) -> KernelBrowserHost;
    fn calls(&self) -> Arc<crate::calls::CallService>;
    fn device_services(&self) -> Arc<crate::device::DeviceServices>;
    fn voice(&self) -> Arc<crate::voice::VoiceService>;
    #[cfg(all(test, target_os = "linux", not(chariox_device_unsupported)))]
    fn set_device_services(&mut self, device: Arc<crate::device::DeviceServices>);
    #[cfg(test)]
    fn ensure_prompt_provider_run_for_agent(
        &mut self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<String, crate::error::DaemonError>;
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

    fn app_control_service(&self) -> AppControlService {
        self.app_control_port()
            .as_any()
            .downcast_ref::<AppControlService>()
            .expect("DaemonApp app_control_port must be AppControlService in chariox-kernel")
            .clone()
    }

    fn pending_agent_context_handoff_store(&self) -> PendingAgentContextHandoffStore {
        self.pending_agent_context_handoffs_slot()
            .downcast_ref::<PendingAgentContextHandoffStore>()
            .expect(
                "DaemonApp pending_agent_context_handoffs_slot must be PendingAgentContextHandoffStore in chariox-kernel",
            )
            .clone()
    }

    fn kernel_browser_host(&self) -> KernelBrowserHost {
        self.kernel_browser_host_slot()
            .downcast_ref::<KernelBrowserHost>()
            .expect(
                "DaemonApp kernel_browser_host_slot must be KernelBrowserHost in chariox-kernel",
            )
            .clone()
    }

    fn calls(&self) -> Arc<crate::calls::CallService> {
        Arc::clone(self.calls_slot())
            .downcast::<crate::calls::CallService>()
            .expect("DaemonApp calls_slot must be CallService in chariox-kernel")
    }

    fn device_services(&self) -> Arc<crate::device::DeviceServices> {
        Arc::clone(self.device_slot())
            .downcast::<crate::device::DeviceServices>()
            .expect("DaemonApp device_slot must be DeviceServices in chariox-kernel")
    }

    fn voice(&self) -> Arc<crate::voice::VoiceService> {
        Arc::clone(self.voice_slot())
            .downcast::<crate::voice::VoiceService>()
            .expect("DaemonApp voice_slot must be VoiceService in chariox-kernel")
    }

    #[cfg(all(test, target_os = "linux", not(chariox_device_unsupported)))]
    fn set_device_services(&mut self, device: Arc<crate::device::DeviceServices>) {
        self.set_device_slot(device);
    }

    #[cfg(test)]
    fn ensure_prompt_provider_run_for_agent(
        &mut self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<String, crate::error::DaemonError> {
        let run = self.start_prompt_provider_run_for_agent(session_id, agent_id)?;
        self.initialize_prompt_provider_run(run)
    }
}
