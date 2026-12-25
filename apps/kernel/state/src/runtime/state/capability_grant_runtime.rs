//! App binding revisions: a binding change and a pending acquisition serialize on them.
use super::*;

/// MP-11: serialize binding changes with pending acquisition.
/// Revisions are process-local; persisted grants carry their own generation.
#[derive(Default)]
pub struct AppGrantEpochs {
    pub revisions: std::sync::Mutex<BTreeMap<(String, String), Arc<std::sync::atomic::AtomicU64>>>,
}

pub struct AppBindingPermit {
    pub actor: crate::agent::AgentInstance,
    pub target_id: String,
    pub target_binding: Option<crate::agent::RemoteAgentBinding>,
    pub installation: String,
    pub target_revision: u64,
    pub provider_run_id: Option<String>,
}

pub enum AppBindingApproval {
    Approved(Box<AppBindingPermit>),
    Denied,
    TimedOut,
}

impl AppBindingApproval {
    #[cfg(any(test, feature = "test-support"))]
    pub fn into_permit(self) -> Option<AppBindingPermit> {
        match self {
            Self::Approved(permit) => Some(*permit),
            Self::Denied | Self::TimedOut => None,
        }
    }
}

impl KernelRuntimeState {
    pub fn app_binding_epoch(
        &self,
        agent: &str,
        installation: &str,
    ) -> Arc<std::sync::atomic::AtomicU64> {
        self.owned
            .app_grant_epochs
            .revisions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry((agent.into(), installation.into()))
            .or_default()
            .clone()
    }

    pub fn app_binding_revision(&self, agent: &str, installation: &str) -> u64 {
        self.app_binding_epoch(agent, installation)
            .load(Ordering::Acquire)
    }
}
