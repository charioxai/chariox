// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::sync::{Arc, Mutex, Weak};

use crate::error::DaemonError;
use crate::session::RuntimeInteraction;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NativeApprovalGoal {
    pub task_id: String,
    pub prompt_id: String,
    pub blocked_revision: u64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CodexApprovalHandover {
    pub holder_agent_id: Option<String>,
    pub holder_tenure: u32,
    pub goal: Option<NativeApprovalGoal>,
}

pub enum CodexApprovalOutcome {
    Resolved(ProviderNativeInteractionResolution),
    HandingOver(CodexApprovalHandover),
}

pub trait ProviderNativeInteractionBridge: Send + Sync {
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

    /// Like `request_blocking`, but withdraws the card and returns a withdrawn resolution if
    /// `still_pending` returns `false` (for example, when the upstream provider settles or cancels
    /// a form on its own).
    fn request_blocking_while(
        &self,
        session_id: &str,
        interaction: RuntimeInteraction,
        _still_pending: Box<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<ProviderNativeInteractionResolution, DaemonError> {
        self.request_blocking(session_id, interaction)
    }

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
pub fn setup_turn_origin(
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
pub struct ProviderNativeInteractionResolution {
    pub status: String,
    pub choice_id: Option<String>,
    pub reply: Option<String>,
    /// Protocol 1101 / peer 482 (row 2409): validated file payloads returned across the encrypted
    /// peer link so a worker kernel materializes private copies for its leased agent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<crate::local::InteractionFileReply>,
    /// Protocol 1128 / peer 488 (row 2989): true only when the person submitted an explicit
    /// username on a sign-in card (distinguishing it from an older client or older peer omitting it).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub site_login: bool,
    /// Internal kernel flag: true only when an admitted card was withdrawn (stop/end/shutdown),
    /// never serialized on the relay peer wire.
    #[serde(skip)]
    pub withdrawn: bool,
}

impl ProviderNativeInteractionResolution {
    /// The choice selected by an explicit owner answer, or `None` when the card
    /// timed out, was withdrawn, or closed without an explicit owner answer.
    pub fn explicit_choice(&self) -> Option<&str> {
        if self.status == "answered" {
            self.choice_id.as_deref()
        } else {
            None
        }
    }

    /// Whether the interaction ended by kernel timeout/withdrawal rather than an owner answer.
    pub fn is_timed_out(&self) -> bool {
        self.status == "timed_out"
    }
}

#[derive(Clone, Default)]
pub struct ProviderNativeInteractionBridgeStore {
    inner: Arc<Mutex<Option<Weak<dyn ProviderNativeInteractionBridge>>>>,
}

impl ProviderNativeInteractionBridgeStore {
    pub fn read(&self) -> Option<Arc<dyn ProviderNativeInteractionBridge>> {
        self.inner
            .lock()
            .expect("provider native interaction bridge mutex poisoned")
            .as_ref()
            .and_then(Weak::upgrade)
    }

    pub fn set(&self, bridge: Arc<dyn ProviderNativeInteractionBridge>) {
        *self
            .inner
            .lock()
            .expect("provider native interaction bridge mutex poisoned") =
            Some(Arc::downgrade(&bridge));
    }
}
