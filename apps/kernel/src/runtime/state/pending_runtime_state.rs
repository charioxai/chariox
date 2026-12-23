use std::collections::BTreeMap;
use std::sync::{Arc, Mutex as StdMutex, MutexGuard as StdMutexGuard, OnceLock, Weak};

use tokio::sync::oneshot;
mod pollers;
pub(super) use pollers::PendingPoller;
use pollers::PendingPollers;

#[derive(Debug, Clone)]
pub(super) struct PendingMcpContinuation {
    pub(super) session_id: String,
    pub(super) agent_id: String,

    pub(super) source_prompt_id: Option<String>,
    pub(super) mcp_name: String,
    pub(super) previous_prompt: String,
    pub(super) reload_reason: super::ProviderReloadReason,
    /// Normalized runtime tool names added when this continuation was armed.
    /// Invoking any of them in the same turn proves the provider already
    /// refreshed its catalog mid-turn, so replaying the prompt would duplicate work.
    pub(super) added_runtime_tools: std::collections::BTreeSet<String>,
    /// Terminal `ProviderTool` entry identities already recorded for `source_prompt_id`
    /// when the loader last armed this handoff. Any non-loader `ProviderTool` recorded
    /// afterward proves the turn kept executing work rather than stopping for a reload.
    pub(super) armed_provider_tool_keys: std::collections::BTreeSet<String>,
    /// Character length of `source_prompt_id`'s public `ProviderOutput` already recorded
    /// when the loader last armed this handoff, so pre-loader progress text (e.g.
    /// "I'll open the page.") is not mistaken for a post-loader completed answer.
    pub(super) armed_provider_output_chars: usize,
}

#[derive(Debug, Clone, Default)]
pub(super) struct PendingMcpContinuationStore {
    pub(super) inner: Arc<StdMutex<BTreeMap<String, PendingMcpContinuation>>>,
    pub(super) pollers: PendingPollers,
}

impl PendingMcpContinuationStore {
    pub(super) fn shared() -> Self {
        static STORE: OnceLock<PendingMcpContinuationStore> = OnceLock::new();
        STORE
            .get_or_init(PendingMcpContinuationStore::default)
            .clone()
    }

    pub(super) fn write(&self) -> StdMutexGuard<'_, BTreeMap<String, PendingMcpContinuation>> {
        self.inner
            .lock()
            .expect("pending MCP continuation mutex poisoned")
    }
}

#[derive(Debug, Clone)]
pub(super) struct PendingProviderReload {
    pub(super) session_id: String,
    pub(super) agent_id: String,
    pub(super) reason: super::ProviderReloadReason,
    pub(super) provisional_meta_activation: bool,
}

#[derive(Debug, Clone, Default)]
pub(super) struct PendingProviderReloadStore {
    pub(super) inner: Arc<StdMutex<BTreeMap<String, PendingProviderReload>>>,
    pub(super) pollers: PendingPollers,
}

impl PendingProviderReloadStore {
    pub(super) fn write(&self) -> StdMutexGuard<'_, BTreeMap<String, PendingProviderReload>> {
        self.inner
            .lock()
            .expect("pending provider reload mutex poisoned")
    }
}

#[derive(Debug, Clone)]
pub(super) struct PendingInteraction {
    pub(super) goal_approval: Option<crate::provider::NativeApprovalGoal>,
    /// Its local Codex request can keep waiting on the inherited connection.
    pub(super) codex_approval_transfer:
        Option<crate::runtime::native_interaction_bridge::CodexApprovalTransfer>,
    pub(super) async_task_id: Option<String>,
    /// Row 1216: the wake source the answer reaches the asking agent on. A card bound to one
    /// outlives the call and the turn that raised it: it closes when answered, expired, withdrawn
    /// by its asker or when its asker is removed, and its answer wakes the agent.
    pub(super) answer_wake: Option<String>,
    /// Kernel-wide decisions live on the same interaction board without a session.
    pub(super) kernel_wide_interaction: Option<crate::session::RuntimeInteraction>,
    pub(super) session_id: String,
    /// Detached kernel decision; no Session projection exists for it.
    pub(super) user_domain_interaction: Option<crate::session::RuntimeInteraction>,
    pub(super) session_store_identity: Weak<()>,
    pub(super) agent_lifetime: Option<PendingAgentInteractionLifetime>,
    pub(super) kernel_operation_owner: Option<String>,
    /// Credential prompts retain their agent subject for terminal rendering,
    /// but their answers belong exclusively to the human owner.
    pub(super) terminal_credential_owner: Option<String>,
    pub(super) kernel_operation_deadline: Option<std::time::Instant>,
    /// Protocol 403: the popup projected to the owner's terminals, for a
    /// decision that needs the passkey.
    pub(super) passkey_prompt: Option<Arc<crate::local::PasskeyPrompt>>,
    /// Who may answer now: kernel state for routing and audit, never projected.
    pub(super) holder: super::DecisionHolder,
    /// How many times the holder changed: a holder that gets the decision back is told again.
    pub(super) holder_tenure: u32,
    pub(super) responder: Arc<StdMutex<Option<oneshot::Sender<PendingInteractionResolution>>>>,
    /// A Vault passphrase was answered and is being checked: the card stays open
    /// without a responder until its waiter shows the refusal or closes it.
    pub(super) checking_answer: Arc<std::sync::atomic::AtomicBool>,
    /// Row 692: waiting blocking card tool call whose open MCP HTTP connection can be handed over
    /// across a planned hot reload (`SIGUSR2`).
    pub(super) waiting_tool_call: Option<super::WaitingToolCallRegistration>,
}

/// Internal ownership of the originating prompt/run, including forwarded worker runs.
#[derive(Debug, Clone)]
pub(super) struct PendingAgentInteractionLifetime {
    pub(super) agent_id: String,
    pub(super) prompt_id: Option<String>,
    pub(super) native_turn_id: Option<String>,
    pub(super) worker: Option<PendingWorkerInteractionLifetime>,
    pub(super) provider_run_id: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct PendingWorkerInteractionLifetime {
    pub(super) leased_agent_id: String,
    pub(super) execution_lease_id: String,
    pub(super) provider_run_id: String,
    pub(super) binding_observed: Arc<std::sync::atomic::AtomicBool>,
    pub(super) startup_permission: bool,
}

impl PendingInteraction {
    /// Moves the decision to `holder`, which starts a new tenure.
    pub(super) fn hand_to(&mut self, holder: super::DecisionHolder) {
        self.holder = holder;
        self.holder_tenure += 1;
    }

    /// A user-held decision with no owner, for tests that classify it.
    #[cfg(test)]
    pub(super) fn for_test() -> Self {
        Self {
            goal_approval: None,
            codex_approval_transfer: None,
            async_task_id: None,
            answer_wake: None,
            kernel_wide_interaction: None,
            session_id: String::new(),
            user_domain_interaction: None,
            session_store_identity: Weak::new(),
            agent_lifetime: None,
            kernel_operation_owner: None,
            terminal_credential_owner: None,
            kernel_operation_deadline: None,
            passkey_prompt: None,
            holder: super::DecisionHolder::User,
            holder_tenure: 0,
            responder: Arc::new(StdMutex::new(None)),
            checking_answer: Default::default(),
            waiting_tool_call: None,
        }
    }

    /// Why only the person may answer `interaction`, for every choice including refusal; None
    /// when an external agent may answer it for them. The grant policy, the answer path and
    /// the outside event all read this one rule, so an event never offers a question the
    /// kernel then refuses.
    pub(super) fn person_only(
        &self,
        interaction: &crate::session::RuntimeInteraction,
    ) -> Option<&'static str> {
        use crate::session::{RuntimeInteractionChoice, RuntimeInteractionInputKind};
        let operation = interaction.kernel_operation_id().unwrap_or_default();
        if self.terminal_credential_owner.is_some()
            || interaction.handoff().is_some()
            || super::is_handoff_interaction_id(interaction.id())
            || interaction
                .custom_choice()
                .is_some_and(|custom| custom.input_kind() == RuntimeInteractionInputKind::Secret)
        {
            Some("it asks for a secret")
        } else if interaction
            .choices()
            .iter()
            .any(|choice| choice.vault_unlock().is_some())
        {
            Some("it unlocks the Vault")
        } else if super::vault_use::is_vault_payment_decision(interaction.id()) {
            Some("it approves a payment")
        } else if interaction.app_confirmation().is_some() {
            // A person-confirmed App action runs on the person's Confirm alone (row 1177), as on
            // the Room-command path (`decision_holder::UserOnly::AppConfirmation`).
            Some("it confirms an App action")
        } else if interaction.kernel_operation_id().is_some_and(|id| {
            id.starts_with(crate::runtime::client_app_view_confirm::REMOTE_ASSISTANT_OPERATION)
        }) {
            // A remote assistant's App action waits on the person here (row 1182).
            Some("it decides an assistant's App action")
        } else if interaction
            .kernel_operation_id()
            .is_some_and(super::app_agent_prompt_card::is_app_agent_prompt_operation)
        {
            // What an App may tell the person's agents is the person's to decide (row 1473).
            Some("it lets an App message an agent")
        } else if operation.starts_with("sudo:")
            || interaction.sudo_request().is_some()
            || operation.starts_with("access-")
            || interaction
                .choices()
                .iter()
                .any(RuntimeInteractionChoice::requires_passkey)
            || self
                .passkey_prompt
                .as_ref()
                .is_some_and(|prompt| prompt.kind != crate::local::PasskeyPromptKind::AppInstall)
        {
            Some("it needs the passkey")
        } else if super::messages_runtime::is_sms_send_preview_decision(interaction) {
            Some("it confirms sending a text message")
        } else if interaction.level() == crate::session::RuntimeInteractionLevel::Critical
            && !super::provider_stall::is_provider_stall_decision(interaction)
            && !(interaction.kind() == crate::session::RuntimeInteractionKind::Choice
                && interaction.agent_id().is_some()
                && interaction.card_type() == "Question")
        {
            // A critical decision is the risky, irreversible kind the passkey guards.
            // Provider stalls and registered agent Question cards use Critical for
            // visibility, not human-only custody (secrets, passkeys, Vault unlocks,
            // payments and deadlines are already gated above).
            Some("it is a critical decision")
        } else {
            // Unlike `decision_holder::user_only` (which keeps decisions from child agents),
            // an agent acting for the person may answer provider sign-in recovery cards and
            // ordinary detached user-domain cards (e.g. an App host offer), unless one of
            // the rules above classifies the interaction itself as person-only.
            None
        }
    }

    pub(super) fn belongs_to(&self, sessions: &crate::session::SessionStateStore) -> bool {
        sessions.matches_identity(&self.session_store_identity)
    }

    pub(super) fn decision_still_waits(&self, now: std::time::Instant) -> bool {
        self.kernel_operation_deadline
            .is_none_or(|deadline| now < deadline)
            && !self.nobody_waits()
    }

    /// The component that asked is gone or the interaction was answered: no
    /// receiver waits for a resolution any more.
    pub(super) fn nobody_waits(&self) -> bool {
        if self.answer_wake.is_some()
            || self
                .checking_answer
                .load(std::sync::atomic::Ordering::SeqCst)
        {
            return false;
        }
        self.responder.lock().map_or(true, |responder| {
            responder.as_ref().is_none_or(|sender| sender.is_closed())
        })
    }
}

#[derive(Clone)]
pub(in crate::runtime) struct PendingInteractionResolution {
    pub(crate) status: &'static str,
    pub(crate) choice_id: Option<String>,
    pub(crate) reply: Option<String>,
    /// True only when an already-admitted card was withdrawn (turn stop, agent/session end, or shutdown),
    /// not on admission refusal or timeout.
    pub(crate) withdrawn: bool,
}

impl PendingInteractionResolution {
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

impl std::fmt::Debug for PendingInteractionResolution {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PendingInteractionResolution")
            .field("status", &self.status)
            .field("choice_id", &self.choice_id)
            .field("reply", &self.reply.as_ref().map(|_| "[REDACTED]"))
            .field("withdrawn", &self.withdrawn)
            .finish()
    }
}

#[derive(Debug, Clone, Default)]
#[allow(
    clippy::type_complexity,
    reason = "Keep the explicit PendingInteractionStore state or return type at the existing boundary"
)]
pub(super) struct PendingInteractionStore {
    pub(super) inner: Arc<StdMutex<BTreeMap<String, PendingInteraction>>>,
    pub(super) mutation: Arc<StdMutex<()>>,
    /// Last orphaned-decision pass (unix ms) per session-store identity, so
    /// kernels sharing this process-wide store never throttle each other.
    pub(super) orphan_sweeps: Arc<StdMutex<Vec<(std::sync::Weak<()>, u64)>>>,
    /// Row 539: secret cards whose answer is being stored in the Vault. A timeout or a withdrawal
    /// leaves such a card alone until the store ends, so a stored answer is never also rejected.
    pub(super) storing_secrets: Arc<StdMutex<BTreeMap<String, u64>>>,
}

impl PendingInteractionStore {
    pub(super) fn secret_store_in_progress(&self, interaction_id: &str) -> bool {
        self.storing_secrets
            .lock()
            .expect("secret store set poisoned")
            .contains_key(interaction_id)
    }

    /// When the answer being stored was accepted (inside its deadline); the commit is stamped with it.
    pub(super) fn secret_store_accepted_at(&self, interaction_id: &str) -> Option<u64> {
        self.storing_secrets
            .lock()
            .expect("secret store set poisoned")
            .get(interaction_id)
            .copied()
    }

    pub(super) fn shared() -> Self {
        static STORE: OnceLock<PendingInteractionStore> = OnceLock::new();
        STORE.get_or_init(PendingInteractionStore::default).clone()
    }

    pub(super) fn write(&self) -> StdMutexGuard<'_, BTreeMap<String, PendingInteraction>> {
        self.inner
            .lock()
            .expect("pending interaction mutex poisoned")
    }

    /// Called while the shared mutation guard is held. A dead weak identity
    /// cannot be revived, so dropping these senders cannot consume a decision
    /// from a live kernel. Ordinary agent interactions keep their old lifetime.
    pub(super) fn prune_abandoned_kernel_owners(&self) {
        let mut pending = self.write();
        let abandoned = pending
            .iter()
            .filter(|(_, entry)| {
                (entry.kernel_operation_owner.is_some()
                    || entry.terminal_credential_owner.is_some())
                    && entry.session_store_identity.strong_count() == 0
            })
            .take(32)
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in abandoned {
            pending.remove(&id);
        }
    }
}
