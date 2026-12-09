use std::sync::{Arc, Mutex, Weak};

use crate::error::DaemonError;
use crate::session::RuntimeInteraction;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct NativeApprovalGoal {
    pub(crate) task_id: String,
    pub(crate) prompt_id: String,
    pub(crate) blocked_revision: u64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct CodexApprovalHandover {
    pub(crate) holder_agent_id: Option<String>,
    pub(crate) holder_tenure: u32,
    pub(crate) goal: Option<NativeApprovalGoal>,
}

pub(crate) enum CodexApprovalOutcome {
    Resolved(ProviderNativeInteractionResolution),
    HandingOver(CodexApprovalHandover),
}

pub(crate) trait ProviderNativeInteractionBridge: Send + Sync {
    /// Called when the provider creates the request, before any blocking handoff.
    fn capture_turn_origin(
        &self,
        _session_id: &str,
        _agent_id: &str,
        _provider_run_id: &str,
    ) -> Option<crate::session::NativeInteractionOrigin> {
        None
    }

    fn request_blocking(
        &self,
        session_id: &str,
        interaction: RuntimeInteraction,
    ) -> Result<ProviderNativeInteractionResolution, DaemonError>;

    fn request_codex_workspace_approval_blocking(
        &self,
        session_id: &str,
        interaction: RuntimeInteraction,
        _adopted: Option<CodexApprovalHandover>,
    ) -> Result<CodexApprovalOutcome, DaemonError> {
        self.request_blocking(session_id, interaction)
            .map(CodexApprovalOutcome::Resolved)
    }
}

/// Where a card raised by a setup turn belongs. The turn is no queued prompt, so the card is about
/// the run it works on, like the kernel's own questions.
pub(crate) fn setup_turn_origin(
    bridge: &dyn ProviderNativeInteractionBridge,
    run: &crate::provider::RuntimeProviderRun,
) -> crate::session::NativeInteractionOrigin {
    run.agent_instance_id()
        .and_then(|agent_id| bridge.capture_turn_origin(run.session_id(), agent_id, run.id()))
        .unwrap_or_else(
            || crate::session::NativeInteractionOrigin::ProviderStartup {
                provider_run_id: run.id().to_string(),
            },
        )
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ProviderNativeInteractionResolution {
    pub(crate) status: String,
    pub(crate) choice_id: Option<String>,
    pub(crate) reply: Option<String>,
    /// Internal kernel flag: true only when an admitted card was withdrawn (stop/end/shutdown),
    /// never serialized on the relay peer wire.
    #[serde(skip)]
    pub(crate) withdrawn: bool,
}

impl ProviderNativeInteractionResolution {
    /// The choice selected by an explicit owner answer, or `None` when the card
    /// timed out, was withdrawn, or closed without an explicit owner answer.
    pub(crate) fn explicit_choice(&self) -> Option<&str> {
        if self.status == "answered" {
            self.choice_id.as_deref()
        } else {
            None
        }
    }

    /// Whether the interaction ended by kernel timeout/withdrawal rather than an owner answer.
    pub(crate) fn is_timed_out(&self) -> bool {
        self.status == "timed_out"
    }
}

#[derive(Clone, Default)]
pub(crate) struct ProviderNativeInteractionBridgeStore {
    inner: Arc<Mutex<Option<Weak<dyn ProviderNativeInteractionBridge>>>>,
}

impl ProviderNativeInteractionBridgeStore {
    pub(super) fn read(&self) -> Option<Arc<dyn ProviderNativeInteractionBridge>> {
        self.inner
            .lock()
            .expect("provider native interaction bridge mutex poisoned")
            .as_ref()
            .and_then(Weak::upgrade)
    }

    pub(crate) fn set(&self, bridge: Arc<dyn ProviderNativeInteractionBridge>) {
        *self
            .inner
            .lock()
            .expect("provider native interaction bridge mutex poisoned") =
            Some(Arc::downgrade(&bridge));
    }
}
