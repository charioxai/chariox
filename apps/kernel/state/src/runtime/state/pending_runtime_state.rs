// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, MutexGuard as StdMutexGuard, OnceLock, Weak};

use tokio::sync::oneshot;

/// Who answers a card for the person. An agent that acts in the owner's place also decides another
/// agent's provider permission, although that is a critical card; nothing else is opened to it.
#[derive(Default)]
pub(crate) enum CardDelegate<'a> {
    #[default]
    Ordinary,
    /// It works on what a guest wrote, so it answers no card.
    ForAGuest,
    /// An outside agent accepted by the owner: may decide provider permissions,
    /// never lets a new machine join the owner's account.
    AcceptedOutsideAgent,
    /// Says for which agents it may decide one: never for itself.
    InTheOwnersPlace(Box<dyn Fn(&str) -> bool + 'a>),
}

impl CardDelegate<'_> {
    fn can_decide_permission(&self, interaction: &crate::session::RuntimeInteraction) -> bool {
        let Some(agent) = interaction.agent_id() else {
            return false;
        };
        if interaction.native_origin().is_none()
            || !super::sudo::operation::is_native_permission(interaction)
        {
            return false;
        }
        match self {
            Self::AcceptedOutsideAgent => true,
            Self::InTheOwnersPlace(decides_for) => decides_for(agent),
            Self::Ordinary | Self::ForAGuest => false,
        }
    }
}

pub mod pollers;
pub use pollers::PendingPoller;
use pollers::PendingPollers;

#[derive(Debug, Clone)]
pub struct PendingMcpContinuation {
    pub session_id: String,
    pub agent_id: String,

    pub source_prompt_id: Option<String>,
    pub mcp_name: String,
    pub previous_prompt: String,
    pub reload_reason: super::ProviderReloadReason,
    /// Normalized runtime tool names added when this continuation was armed.
    /// Invoking any of them in the same turn proves the provider already
    /// refreshed its catalog mid-turn, so replaying the prompt would duplicate work.
    pub added_runtime_tools: std::collections::BTreeSet<String>,
    /// Terminal `ProviderTool` entry identities already recorded for `source_prompt_id`
    /// when the loader last armed this handoff. Any non-loader `ProviderTool` recorded
    /// afterward proves the turn kept executing work rather than stopping for a reload.
    pub armed_provider_tool_keys: std::collections::BTreeSet<String>,
    /// Character length of `source_prompt_id`'s public `ProviderOutput` already recorded
    /// when the loader last armed this handoff, so pre-loader progress text (e.g.
    /// "I'll open the page.") is not mistaken for a post-loader completed answer.
    pub armed_provider_output_chars: usize,
}

/// Active provider reload / continuation handoff currently executing for an agent
/// after its loader turn ended and before the continuation prompt is dispatched.
#[derive(Debug, Clone)]
pub struct InFlightMcpContinuation {
    pub session_id: String,
    pub source_prompt_id: Option<String>,
    pub started_at_ms: u64,
}

/// RAII guard that keeps an agent's in-flight catalog continuation visible in
/// activity projections until the reload finishes, skips, or errors out.
pub struct InFlightMcpContinuationGuard {
    in_flight: Arc<StdMutex<BTreeMap<String, InFlightMcpContinuation>>>,
    generation: Arc<AtomicU64>,
    agent_id: String,
}

impl Drop for InFlightMcpContinuationGuard {
    fn drop(&mut self) {
        self.in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.agent_id);
        self.generation.fetch_add(1, Ordering::AcqRel);
    }
}

#[derive(Debug, Clone, Default)]
pub struct PendingMcpContinuationStore {
    pub inner: Arc<StdMutex<BTreeMap<String, PendingMcpContinuation>>>,
    pub in_flight: Arc<StdMutex<BTreeMap<String, InFlightMcpContinuation>>>,
    pub generation: Arc<AtomicU64>,
    pub pollers: PendingPollers,
}

impl PendingMcpContinuationStore {
    pub fn shared() -> Self {
        static STORE: OnceLock<PendingMcpContinuationStore> = OnceLock::new();
        STORE
            .get_or_init(PendingMcpContinuationStore::default)
            .clone()
    }

    pub fn write(&self) -> StdMutexGuard<'_, BTreeMap<String, PendingMcpContinuation>> {
        self.inner
            .lock()
            .expect("pending MCP continuation mutex poisoned")
    }

    pub fn note_changed(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Atomically moves a pending continuation into the in-flight reload map so
    /// runtime activity stays `Working` with zero gap across the provider restart.
    pub fn take_into_in_flight(
        &self,
        session_id: &str,
        agent_id: &str,
        now_ms: u64,
    ) -> Option<(PendingMcpContinuation, InFlightMcpContinuationGuard)> {
        let mut pending = self.write();
        let continuation = pending.get(agent_id)?;
        if continuation.session_id != session_id {
            return None;
        }
        let continuation = pending.remove(agent_id)?;
        self.in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                agent_id.to_string(),
                InFlightMcpContinuation {
                    session_id: continuation.session_id.clone(),
                    source_prompt_id: continuation.source_prompt_id.clone(),
                    started_at_ms: now_ms,
                },
            );
        self.generation.fetch_add(1, Ordering::AcqRel);
        Some((
            continuation,
            InFlightMcpContinuationGuard {
                in_flight: Arc::clone(&self.in_flight),
                generation: Arc::clone(&self.generation),
                agent_id: agent_id.to_string(),
            },
        ))
    }

    /// Agents in `session_id` that have either a pending or in-flight catalog
    /// continuation reload, mapped to `(source_prompt_id, started_at_ms)`.
    pub fn active_for_session(
        &self,
        session_id: &str,
        now_ms: u64,
    ) -> BTreeMap<String, (Option<String>, u64)> {
        let mut active = BTreeMap::new();
        {
            let pending = self.write();
            for (agent_id, item) in pending.iter() {
                if item.session_id == session_id {
                    active.insert(agent_id.clone(), (item.source_prompt_id.clone(), now_ms));
                }
            }
        }
        {
            let in_flight = self
                .in_flight
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (agent_id, item) in in_flight.iter() {
                if item.session_id == session_id {
                    active.insert(
                        agent_id.clone(),
                        (item.source_prompt_id.clone(), item.started_at_ms),
                    );
                }
            }
        }
        active
    }

    /// All `session_id -> {agent_id}` pairs currently holding a pending or
    /// in-flight catalog continuation reload.
    pub fn active_agents_by_session(&self) -> BTreeMap<String, BTreeSet<String>> {
        let mut by_session: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        {
            let pending = self.write();
            for (agent_id, item) in pending.iter() {
                by_session
                    .entry(item.session_id.clone())
                    .or_default()
                    .insert(agent_id.clone());
            }
        }
        {
            let in_flight = self
                .in_flight
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (agent_id, item) in in_flight.iter() {
                by_session
                    .entry(item.session_id.clone())
                    .or_default()
                    .insert(agent_id.clone());
            }
        }
        by_session
    }
}

#[derive(Debug, Clone)]
pub struct PendingProviderReload {
    pub session_id: String,
    pub agent_id: String,
    pub reason: super::ProviderReloadReason,
    pub provisional_meta_activation: bool,
}

#[derive(Debug, Clone, Default)]
pub struct PendingProviderReloadStore {
    pub inner: Arc<StdMutex<BTreeMap<String, PendingProviderReload>>>,
    pub pollers: PendingPollers,
}

impl PendingProviderReloadStore {
    pub fn write(&self) -> StdMutexGuard<'_, BTreeMap<String, PendingProviderReload>> {
        self.inner
            .lock()
            .expect("pending provider reload mutex poisoned")
    }
}

#[derive(Debug, Clone)]
pub struct PendingInteraction {
    pub goal_approval: Option<crate::provider::NativeApprovalGoal>,
    /// Its local Codex request can keep waiting on the inherited connection.
    pub codex_approval_transfer:
        Option<crate::runtime::native_interaction_bridge::CodexApprovalTransfer>,
    pub async_task_id: Option<String>,
    /// Row 1216: the wake source the answer reaches the asking agent on. A card bound to one
    /// outlives the call and the turn that raised it: it closes when answered, expired, withdrawn
    /// by its asker or when its asker is removed, and its answer wakes the agent.
    pub answer_wake: Option<String>,
    /// Kernel-wide decisions live on the same interaction board without a session.
    pub kernel_wide_interaction: Option<crate::session::RuntimeInteraction>,
    pub session_id: String,
    /// Detached kernel decision; no Session projection exists for it.
    pub user_domain_interaction: Option<crate::session::RuntimeInteraction>,
    pub session_store_identity: Weak<()>,
    pub agent_lifetime: Option<PendingAgentInteractionLifetime>,
    pub kernel_operation_owner: Option<String>,
    /// Credential prompts retain their agent subject for terminal rendering,
    /// but their answers belong exclusively to the human owner.
    pub terminal_credential_owner: Option<String>,
    pub kernel_operation_deadline: Option<std::time::Instant>,
    /// Protocol 403: the popup projected to the owner's terminals, for a
    /// decision that needs the passkey.
    pub passkey_prompt: Option<Arc<crate::local::PasskeyPrompt>>,
    /// Who may answer now: kernel state for routing and audit, never projected.
    pub holder: super::DecisionHolder,
    /// How many times the holder changed: a holder that gets the decision back is told again.
    pub holder_tenure: u32,
    pub responder: Arc<StdMutex<Option<oneshot::Sender<PendingInteractionResolution>>>>,
    /// A Vault passphrase was answered and is being checked: the card stays open
    /// without a responder until its waiter shows the refusal or closes it.
    pub checking_answer: Arc<std::sync::atomic::AtomicBool>,
    /// Row 692: waiting blocking card tool call whose open MCP HTTP connection can be handed over
    /// across a planned hot reload (`SIGUSR2`).
    pub waiting_tool_call: Option<super::WaitingToolCallRegistration>,
}

/// Internal ownership of the originating prompt/run, including forwarded worker runs.
#[derive(Debug, Clone)]
pub struct PendingAgentInteractionLifetime {
    pub agent_id: String,
    pub prompt_id: Option<String>,
    pub native_turn_id: Option<String>,
    pub worker: Option<PendingWorkerInteractionLifetime>,
    pub provider_run_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PendingWorkerInteractionLifetime {
    pub leased_agent_id: String,
    pub execution_lease_id: String,
    pub provider_run_id: String,
    pub binding_observed: Arc<std::sync::atomic::AtomicBool>,
    pub startup_permission: bool,
}

impl PendingInteraction {
    /// Moves the decision to `holder`, which starts a new tenure.
    pub fn hand_to(&mut self, holder: super::DecisionHolder) {
        self.holder = holder;
        self.holder_tenure += 1;
    }

    /// A user-held decision with no owner, for tests that classify it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test() -> Self {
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
    pub fn person_only(
        &self,
        interaction: &crate::session::RuntimeInteraction,
    ) -> Option<&'static str> {
        self.person_only_for(interaction, &CardDelegate::Ordinary)
    }

    pub(crate) fn person_only_for(
        &self,
        interaction: &crate::session::RuntimeInteraction,
        delegate: &CardDelegate<'_>,
    ) -> Option<&'static str> {
        use crate::session::{RuntimeInteractionChoice, RuntimeInteractionInputKind};
        let operation = interaction.kernel_operation_id().unwrap_or_default();
        if matches!(delegate, CardDelegate::ForAGuest) {
            Some("a guest wrote in the turn of the agent that answers")
        } else if self.terminal_credential_owner.is_some()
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
        } else if super::vault_use::is_vault_payment_decision(interaction.id())
            || super::is_machine_acquisition_decision(interaction.id())
        {
            Some("it approves a payment")
        } else if super::is_kernel_enrollment_decision(interaction.id())
            && matches!(delegate, CardDelegate::AcceptedOutsideAgent)
        {
            // Letting a new machine join stays with the owner and their own Chariox agents
            // (never an outside agent, a guest's agent, or a turn with a guest's words).
            Some("an outside agent cannot let a new machine join")
        } else if interaction.app_confirmation().is_some() {
            // A person-confirmed App action runs on the person's Confirm alone (row 1177), as on
            // the Room-command path (`decision_holder::UserOnly::AppConfirmation`).
            Some("it confirms an App action")
        } else if interaction.kernel_operation_id().is_some_and(|id| {
            id.starts_with(crate::runtime::client_app_view_confirm::REMOTE_ASSISTANT_OPERATION)
        }) {
            // A remote assistant's App action waits on the person here (row 1182).
            Some("it decides an assistant's App action")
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
            && !delegate.can_decide_permission(interaction)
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

    pub fn belongs_to(&self, sessions: &crate::session::SessionStateStore) -> bool {
        sessions.matches_identity(&self.session_store_identity)
    }

    pub fn decision_still_waits(&self, now: std::time::Instant) -> bool {
        self.kernel_operation_deadline
            .is_none_or(|deadline| now < deadline)
            && !self.nobody_waits()
    }

    /// The component that asked is gone or the interaction was answered: no
    /// receiver waits for a resolution any more.
    pub fn nobody_waits(&self) -> bool {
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
pub struct PendingInteractionResolution {
    pub status: &'static str,
    pub choice_id: Option<String>,
    pub reply: Option<String>,
    /// Protocol 1101 (row 2409): files materialized by the kernel for an agent file-request card.
    pub files: Vec<crate::local::InteractionDeliveredFile>,
    /// Protocol 1128 / peer 488 (row 2989): true only when the person submitted an explicit
    /// username on a sign-in card (distinguishing it from an older client omitting `username`).
    pub site_login: bool,
    /// True only when an already-admitted card was withdrawn (turn stop, agent/session end, or shutdown),
    /// not on admission refusal or timeout.
    pub withdrawn: bool,
}

impl PendingInteractionResolution {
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

impl std::fmt::Debug for PendingInteractionResolution {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PendingInteractionResolution")
            .field("status", &self.status)
            .field("choice_id", &self.choice_id)
            .field("reply", &self.reply.as_ref().map(|_| "[REDACTED]"))
            .field("files", &self.files.len())
            .field("site_login", &self.site_login)
            .field("withdrawn", &self.withdrawn)
            .finish()
    }
}

#[derive(Debug, Clone, Default)]
#[allow(
    clippy::type_complexity,
    reason = "Keep the explicit PendingInteractionStore state or return type at the existing boundary"
)]
pub struct PendingInteractionStore {
    pub inner: Arc<StdMutex<BTreeMap<String, PendingInteraction>>>,
    pub mutation: Arc<StdMutex<()>>,
    /// Last orphaned-decision pass (unix ms) per session-store identity, so
    /// kernels sharing this process-wide store never throttle each other.
    pub orphan_sweeps: Arc<StdMutex<Vec<(std::sync::Weak<()>, u64)>>>,
    /// Row 539: secret cards whose answer is being stored in the Vault. A timeout or a withdrawal
    /// leaves such a card alone until the store ends, so a stored answer is never also rejected.
    pub storing_secrets: Arc<StdMutex<BTreeMap<String, u64>>>,
}

impl PendingInteractionStore {
    pub fn secret_store_in_progress(&self, interaction_id: &str) -> bool {
        self.storing_secrets
            .lock()
            .expect("secret store set poisoned")
            .contains_key(interaction_id)
    }

    /// When the answer being stored was accepted (inside its deadline); the commit is stamped with it.
    pub fn secret_store_accepted_at(&self, interaction_id: &str) -> Option<u64> {
        self.storing_secrets
            .lock()
            .expect("secret store set poisoned")
            .get(interaction_id)
            .copied()
    }

    pub fn shared() -> Self {
        static STORE: OnceLock<PendingInteractionStore> = OnceLock::new();
        STORE.get_or_init(PendingInteractionStore::default).clone()
    }

    pub fn write(&self) -> StdMutexGuard<'_, BTreeMap<String, PendingInteraction>> {
        self.inner
            .lock()
            .expect("pending interaction mutex poisoned")
    }

    /// Called while the shared mutation guard is held. A dead weak identity
    /// cannot be revived, so dropping these senders cannot consume a decision
    /// from a live kernel. Ordinary agent interactions keep their old lifetime.
    pub fn prune_abandoned_kernel_owners(&self) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_2468_pending_and_in_flight_mcp_continuation_stays_active_until_guard_drops() {
        let store = PendingMcpContinuationStore::default();
        assert!(store.active_for_session("s1", 1000).is_empty());
        assert!(store.active_agents_by_session().is_empty());
        let g0 = store.generation();

        store.write().insert(
            "a1".into(),
            PendingMcpContinuation {
                session_id: "s1".into(),
                agent_id: "a1".into(),
                source_prompt_id: Some("p-1".into()),
                mcp_name: "runtime tool catalog".into(),
                previous_prompt: "Check Mail".into(),
                reload_reason: super::super::ProviderReloadReason::RuntimeToolCatalog,
                added_runtime_tools: Default::default(),
                armed_provider_tool_keys: Default::default(),
                armed_provider_output_chars: 0,
            },
        );
        store.note_changed();
        assert!(store.generation() > g0);
        assert_eq!(
            store.active_for_session("s1", 1500).get("a1"),
            Some(&(Some("p-1".to_string()), 1500))
        );
        assert!(store
            .active_agents_by_session()
            .get("s1")
            .is_some_and(|set| set.contains("a1")));

        let g1 = store.generation();
        let (taken, guard) = store
            .take_into_in_flight("s1", "a1", 2000)
            .expect("continuation should move atomically into in_flight");
        assert_eq!(taken.source_prompt_id.as_deref(), Some("p-1"));
        assert!(store.write().is_empty());
        assert!(store.generation() > g1);
        assert_eq!(
            store.active_for_session("s1", 2500).get("a1"),
            Some(&(Some("p-1".to_string()), 2000))
        );
        assert!(store
            .active_agents_by_session()
            .get("s1")
            .is_some_and(|set| set.contains("a1")));

        let g2 = store.generation();
        drop(guard);
        assert!(store.generation() > g2);
        assert!(store.active_for_session("s1", 3000).is_empty());
        assert!(store.active_agents_by_session().is_empty());
    }
}
