// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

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
#[cfg(any(test, feature = "test-support"))]
use crate::transport::relay_ports::{NoopRelayPeerClientPort, NoopRelayPeerPort};
use crate::transport::relay_ports::{RelayPeerClientPort, RelayPeerPort};

/// Narrow port onto upper `AppControlService` for the three lower callers (`enrollment.rs`,
/// `joined_accounts.rs`, `remote_agent_binding.rs`).
pub trait AppControlPort: Send + Sync {
    fn enroll_owner(&self, old: &str, new: &str) -> Result<(), DaemonError>;

    /// Holds off background folder-grant revocation while durable owner
    /// enrollment is moving installations and grants to the new owner.
    fn pause_folder_grant_revocation(&self) -> Box<dyn Send + Sync> {
        Box::new(())
    }

    fn app_extension_tools_for_agent(
        &self,
        agent: &AgentInstance,
        occupied: &BTreeSet<String>,
    ) -> Result<Vec<RemoteExtensionTool>, DaemonError>;

    fn turned_off_for(&self, agent: &AgentInstance) -> Vec<String>;

    fn as_any(&self) -> &dyn Any;
}

/// No-op placeholder used when `chariox-kernel-base` runs standalone unit tests without upper.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Default)]
pub struct NoopAppControlPort;

#[cfg(any(test, feature = "test-support"))]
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

pub type CallAgentFlagsFn = Arc<dyn Fn(&str, &str) -> (bool, bool) + Send + Sync>;
pub type RestoreWorkflowPublicationTunnelsFn =
    Box<dyn FnOnce(&SessionService, u64) -> Result<usize, DaemonError> + Send>;

pub struct UpperAppBundle {
    pub relay_peer_port: Arc<dyn RelayPeerPort>,
    pub relay_peer_client_port: Arc<dyn RelayPeerClientPort>,
    pub app_control: Arc<dyn AppControlPort>,
    pub kernel_browser_host: Arc<dyn Any + Send + Sync>,
    pub pending_agent_context_handoffs: Arc<dyn Any + Send + Sync>,
    pub calls_service: Arc<dyn Any + Send + Sync>,
    pub call_agent_flags: CallAgentFlagsFn,
    pub device_services: Arc<dyn Any + Send + Sync>,
    pub voice_service: Arc<dyn Any + Send + Sync>,
    pub restore_workflow_publication_tunnels: RestoreWorkflowPublicationTunnelsFn,
}

#[cfg(any(test, feature = "test-support"))]
impl UpperAppBundle {
    pub fn noop() -> Self {
        Self {
            relay_peer_port: Arc::new(NoopRelayPeerPort),
            relay_peer_client_port: Arc::new(NoopRelayPeerClientPort),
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

#[cfg(any(test, feature = "test-support"))]
pub fn register_noop_upper_app_bootstrap_for_test() {
    register_upper_app_bootstrap(|_, _, _, _, _| Ok(UpperAppBundle::noop()));
}

pub fn build_upper_app_bundle(
    config: &DaemonConfig,
    durable_state: &DurableKernelStateStore,
    config_projection: &DaemonConfigProjectionStore,
    dictation: &Arc<DictationService>,
    voice_replies: &Arc<ReplyListeners>,
) -> Result<UpperAppBundle, DaemonError> {
    build_upper_app_bundle_with(
        UPPER_APP_BOOTSTRAP.get().copied(),
        config,
        durable_state,
        config_projection,
        dictation,
        voice_replies,
    )
}

pub fn build_upper_app_bundle_with(
    factory: Option<UpperAppBootstrapFn>,
    config: &DaemonConfig,
    durable_state: &DurableKernelStateStore,
    config_projection: &DaemonConfigProjectionStore,
    dictation: &Arc<DictationService>,
    voice_replies: &Arc<ReplyListeners>,
) -> Result<UpperAppBundle, DaemonError> {
    let Some(factory) = factory else {
        return Err(DaemonError::InvalidConfig {
            field: "upper_app_bootstrap",
            message: "upper kernel services were not registered before DaemonApp::bootstrap; call chariox_kernel::register_upper_app_bootstrap() before starting the kernel",
        });
    };
    factory(
        config,
        durable_state,
        config_projection,
        dictation,
        voice_replies,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_upper_app_bundle_fails_clearly_when_upper_services_are_not_registered() {
        let dir = crate::test_support::TestTempDir::new("upper-services-unregistered");
        let config = DaemonConfig::for_tests();
        let durable_state = DurableKernelStateStore::open(dir.path().join("kernel-state.sqlite"))
            .expect("durable state should open");
        let config_projection = DaemonConfigProjectionStore::new(config.clone());
        let dictation = DictationService::new(dir.path().join("dictation"));
        let voice_replies = Arc::new(ReplyListeners::default());
        let error = match build_upper_app_bundle_with(
            None,
            &config,
            &durable_state,
            &config_projection,
            &dictation,
            &voice_replies,
        ) {
            Ok(_) => panic!("bootstrap without registered upper services must fail clearly"),
            Err(error) => error,
        };
        assert!(
            error
                .to_string()
                .contains("upper kernel services were not registered before DaemonApp::bootstrap"),
            "unexpected error: {error}"
        );
    }
}
