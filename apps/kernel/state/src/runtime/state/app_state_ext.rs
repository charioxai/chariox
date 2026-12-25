//! Typed accessors on `DaemonApp` for state-tier and device-tier services (`AppControlService`,
//! `KernelBrowserHost`, `PendingAgentContextHandoffStore`, `CallService`, `DeviceServices`,
//! `VoiceService`) stored in `DaemonApp`'s slots.

use std::sync::Arc;

use crate::app::DaemonApp;
use crate::runtime::app_control::AppControlService;
use crate::runtime::kernel_browser_host::KernelBrowserHost;

use super::PendingAgentContextHandoffStore;

pub trait DaemonAppStateExt {
    fn app_control_service(&self) -> AppControlService;
    fn pending_agent_context_handoff_store(&self) -> PendingAgentContextHandoffStore;
    fn kernel_browser_host(&self) -> KernelBrowserHost;
    fn calls(&self) -> Arc<crate::calls::CallService>;
    fn device_services(&self) -> Arc<crate::device::DeviceServices>;
    fn voice(&self) -> Arc<crate::voice::VoiceService>;
    #[cfg(all(
        any(test, feature = "test-support"),
        target_os = "linux",
        not(chariox_device_unsupported)
    ))]
    fn set_device_services(&mut self, device: Arc<crate::device::DeviceServices>);
    #[cfg(any(test, feature = "test-support"))]
    fn ensure_prompt_provider_run_for_agent(
        &mut self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<String, crate::error::DaemonError>;
}

impl DaemonAppStateExt for DaemonApp {
    fn app_control_service(&self) -> AppControlService {
        self.app_control_port()
            .as_any()
            .downcast_ref::<AppControlService>()
            .expect("DaemonApp app_control_port must be AppControlService")
            .clone()
    }

    fn pending_agent_context_handoff_store(&self) -> PendingAgentContextHandoffStore {
        self.pending_agent_context_handoffs_slot()
            .downcast_ref::<PendingAgentContextHandoffStore>()
            .expect("DaemonApp pending_agent_context_handoffs slot must be PendingAgentContextHandoffStore")
            .clone()
    }

    fn kernel_browser_host(&self) -> KernelBrowserHost {
        self.kernel_browser_host_slot()
            .downcast_ref::<KernelBrowserHost>()
            .expect("DaemonApp kernel_browser_host slot must be KernelBrowserHost")
            .clone()
    }

    fn calls(&self) -> Arc<crate::calls::CallService> {
        Arc::clone(self.calls_slot())
            .downcast::<crate::calls::CallService>()
            .expect("DaemonApp calls_slot must be CallService")
    }

    fn device_services(&self) -> Arc<crate::device::DeviceServices> {
        Arc::clone(self.device_slot())
            .downcast::<crate::device::DeviceServices>()
            .expect("DaemonApp device_slot must be DeviceServices")
    }

    fn voice(&self) -> Arc<crate::voice::VoiceService> {
        Arc::clone(self.voice_slot())
            .downcast::<crate::voice::VoiceService>()
            .expect("DaemonApp voice_slot must be VoiceService")
    }

    #[cfg(all(
        any(test, feature = "test-support"),
        target_os = "linux",
        not(chariox_device_unsupported)
    ))]
    fn set_device_services(&mut self, device: Arc<crate::device::DeviceServices>) {
        self.set_device_slot(device);
    }

    #[cfg(any(test, feature = "test-support"))]
    fn ensure_prompt_provider_run_for_agent(
        &mut self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<String, crate::error::DaemonError> {
        let run = self.start_prompt_provider_run_for_agent(session_id, agent_id)?;
        self.initialize_prompt_provider_run(run)
    }
}
