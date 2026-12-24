//! Narrow ports and bootstrap registration hook allowing upper `chariox-kernel` to attach its
//! services (`RelayClientState`/`ConnectedRelays`, `AppControlService`, `KernelBrowserHost`,
//! `PendingAgentContextHandoffStore`, and workflow publication tunnel restoration) to `DaemonApp`
//! during `DaemonApp::bootstrap`.

use std::any::Any;
use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};

use crate::agent::AgentInstance;
use crate::config::DaemonConfig;
use crate::device_shared::voice_replies::ReplyListeners;
use crate::dictation::DictationService;
use crate::durable_state::DurableKernelStateStore;
use crate::error::DaemonError;
use crate::extension::RemoteExtensionTool;
use crate::runtime::projection::DaemonConfigProjectionStore;
use crate::session::SessionService;
use crate::transport::relay_ports::{NoopRelayPeerPort, RelayPeerPort};

/// Narrow port onto upper `AppControlService` for the three lower callers (`enrollment.rs`,
/// `joined_accounts.rs`, `remote_agent_binding.rs`).
pub trait AppControlPort: Send + Sync {
    fn enroll_owner(&self, old: &str, new: &str) -> Result<(), DaemonError>;

    fn app_extension_tools_for_agent(
        &self,
        agent: &AgentInstance,
        occupied: &BTreeSet<String>,
    ) -> Result<Vec<RemoteExtensionTool>, DaemonError>;

    fn turned_off_for(&self, agent: &AgentInstance) -> Vec<String>;

    fn as_any(&self) -> &dyn Any;
}

/// No-op placeholder used when `chariox-kernel-base` runs standalone unit tests without upper.
#[derive(Debug, Default)]
pub struct NoopAppControlPort;

impl AppControlPort for NoopAppControlPort {
    fn enroll_owner(&self, _old: &str, _new: &str) -> Result<(), DaemonError> {
        Ok(())
    }

    fn app_extension_tools_for_agent(
        &self,
        _agent: &AgentInstance,
        _occupied: &BTreeSet<String>,
    ) -> Result<Vec<RemoteExtensionTool>, DaemonError> {
        Ok(Vec::new())
    }

    fn turned_off_for(&self, _agent: &AgentInstance) -> Vec<String> {
        Vec::new()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub struct UpperAppBundle {
    pub relay_peer_port: Arc<dyn RelayPeerPort>,
    pub app_control: Arc<dyn AppControlPort>,
    pub kernel_browser_host: Arc<dyn Any + Send + Sync>,
    pub pending_agent_context_handoffs: Arc<dyn Any + Send + Sync>,
    pub calls_service: Arc<dyn Any + Send + Sync>,
    pub call_agent_flags: Arc<dyn Fn(&str, &str) -> (bool, bool) + Send + Sync>,
    pub device_services: Arc<dyn Any + Send + Sync>,
    pub voice_service: Arc<dyn Any + Send + Sync>,
    pub restore_workflow_publication_tunnels:
        Box<dyn FnOnce(&SessionService, u64) -> Result<usize, DaemonError> + Send>,
}

impl UpperAppBundle {
    pub fn noop() -> Self {
        Self {
            relay_peer_port: Arc::new(NoopRelayPeerPort),
            app_control: Arc::new(NoopAppControlPort),
            kernel_browser_host: Arc::new(()),
            pending_agent_context_handoffs: Arc::new(()),
            calls_service: Arc::new(()),
            call_agent_flags: Arc::new(|_, _| (false, false)),
            device_services: Arc::new(()),
            voice_service: Arc::new(()),
            restore_workflow_publication_tunnels: Box::new(|_, _| Ok(0)),
        }
    }
}

pub type UpperAppBootstrapFn = fn(
    &DaemonConfig,
    &DurableKernelStateStore,
    &DaemonConfigProjectionStore,
    &Arc<DictationService>,
    &Arc<ReplyListeners>,
) -> Result<UpperAppBundle, DaemonError>;

static UPPER_APP_BOOTSTRAP: OnceLock<UpperAppBootstrapFn> = OnceLock::new();

pub fn register_upper_app_bootstrap(factory: UpperAppBootstrapFn) {
    let _ = UPPER_APP_BOOTSTRAP.set(factory);
}

pub fn build_upper_app_bundle(
    config: &DaemonConfig,
    durable_state: &DurableKernelStateStore,
    config_projection: &DaemonConfigProjectionStore,
    dictation: &Arc<DictationService>,
    voice_replies: &Arc<ReplyListeners>,
) -> Result<UpperAppBundle, DaemonError> {
    match UPPER_APP_BOOTSTRAP.get() {
        Some(factory) => factory(
            config,
            durable_state,
            config_projection,
            dictation,
            voice_replies,
        ),
        None => Ok(UpperAppBundle::noop()),
    }
}
