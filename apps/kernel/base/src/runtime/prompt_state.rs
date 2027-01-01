// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex as StdMutex};

use crate::error::DaemonError;
use crate::session::{PromptQueueItem, PromptStatus, PromptSubmissionOutcome, RuntimeSession};

mod archive;
mod profile_transition;
mod queue_promotion;
mod skill_authority;
pub use profile_transition::AgentProfileTransitionClaim;

/// Outcome of admitting a prompt under the `PromptStateOwner` lock when starting immediately
/// requires an active provider run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptAdmissionOutcome {
    Started { prompt: PromptQueueItem },
    Queued { prompt: PromptQueueItem },
    Replayed(PromptSubmissionOutcome),
    NeedsProviderRun,
}

#[doc(hidden)]
pub const PROMPT_QUEUE_LIMIT: usize = 128;

pub enum RemotePromptDelivery<'a> {
    Delivered(&'a str),
    WaitingForMemory(&'a str),
    Rejected,
}

/// Row 664: a tool-refresh continuation is the next turn of a task the agent already took on. It
/// takes the place its loader turn left, so a full queue never refuses it; refused, it would have
/// nowhere to wait.
fn continues_catalog_task(prompt: &PromptQueueItem) -> bool {
    prompt.id().starts_with("task-catalog:")
        && prompt.durable_operation_id() == Some(prompt.id())
        && prompt
            .durable_operation_fingerprint()
            .is_some_and(|fingerprint| fingerprint.starts_with("task:"))
}

/// Row 865: an owner-resumed task continuation runs ahead of any successor that was held in the
/// queue while the task waited on its owner.
fn continues_owner_resumed_task(prompt: &PromptQueueItem) -> bool {
    crate::durable_state::agent_lifecycle::goals::is_owner_resume_prompt_id(prompt.id())
        && prompt.durable_operation_id() == Some(prompt.id())
        && prompt
            .durable_operation_fingerprint()
            .is_some_and(|fingerprint| fingerprint.starts_with("task:"))
}

pub fn prompt_claims_provider_run(
    prompt: &PromptQueueItem,
    provider_run_id: &str,
    unbound_run_selected: bool,
) -> bool {
    // An explicit delivery binding takes precedence over selection fallback.
    prompt
        .durable_delivery_provider_run_id()
        .map_or(unbound_run_selected, |delivery_run_id| {
            delivery_run_id == provider_run_id
        })
}

/// Whether `prompt` is the turn of `provider_run`, the one that run's end
/// settles. An unbound prompt waits for the selected run; once that run has
/// ended (and its end or a sweep cleared the selection) it still holds it
/// while no later run of its agent started, so the run's end fails it with a
/// reason instead of leaving it to a settlement that would close it as
/// completed (m3h). A run that was stopped before its start was through never had a turn: the
/// Stop itself ends the prompt it was started for (row 1527).
pub fn prompt_holds_provider_run(
    prompt: &PromptQueueItem,
    provider_run: &crate::provider::RuntimeProviderRun,
    session: &RuntimeSession,
    providers: &crate::provider::ProviderProcessServiceStore,
) -> bool {
    if provider_run.unwritten_prompt_to_redispatch() == Some(prompt.id())
        || provider_run.start_stopped_by().is_some()
    {
        return false;
    }
    let unbound_run_selected = session.active_provider_run_id() == Some(provider_run.id())
        || (provider_run.state() == crate::provider::ProviderRunState::Ended
            && !providers.agent_started_a_later_run(provider_run));
    prompt_claims_provider_run(prompt, provider_run.id(), unbound_run_selected)
}

#[derive(Debug, Clone, Default)]
struct OwnedAgentPromptState {
    // Ephemeral: never copied from the durable session mirror.
    sudo_entry_id: Option<String>,
    // MP-08/MP-10/MP-11 F5: captured at each running sudo prompt binding.
    sudo_process_cutoff: Option<u64>,
    // MP-08/MP-10/MP-11 A04: while a sudo window's work is open, only its
    // kernel-correlated prompts may start; others stay queued (causal fence).
    sudo_work: Option<SudoWorkHold>,
    // Ephemeral: the provider's own turn ends with the provider process.
    provider_turn: ProviderOwnTurn,
    active_prompt: Option<PromptQueueItem>,
    queued_prompts: VecDeque<PromptQueueItem>,
}

/// A turn the provider runs on its own, such as Claude reporting a finished background command.
/// Each change is one step under the owner's lock that carries every field the next state needs
/// (see `provider_turn_adoption.rs`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum ProviderOwnTurn {
    #[default]
    None,
    /// It began while an earlier prompt was still settling; it becomes the agent's turn when that
    /// prompt leaves, under the binding chosen when it was first reported.
    Pending(PendingOwnTurn),
    /// It is the agent's running turn, under this prompt.
    Adopted {
        provider_run_id: String,
        prompt_id: String,
    },
}

/// A provider's own turn waiting for adoption.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingOwnTurn {
    pub provider_run_id: String,
    pub binding: OwnTurnBinding,
    pub output: PendingTurnOutput,
}

/// Where history records the output of a pending own turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingTurnOutput {
    /// After the boundary of the prompt it waits behind.
    BehindPrompt,
    /// After its held prompt's resumed boundary.
    HeldSegment,
    /// A delivered prompt joined the held segment; its steering boundary stays inside that turn.
    Folded {
        into: Box<PromptQueueItem>,
        output: FoldedTurnOutput,
    },
}

/// Boundaries of a held turn whose delivered prompt joined it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FoldedTurnOutput {
    BeforeHeldSegment,
    BeforeSteeringBoundary,
    SteeringBoundary,
}

/// Which task a provider's own turn runs for, chosen once, from the batch that first reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnTurnBinding {
    /// A turn of its own, with its own task and answer boundary.
    Fresh,
    /// The notification turn of a task held for its background calls: it runs under that task's
    /// prompt.
    Held { prompt_id: String },
}

/// Where a turn the provider started on its own stands after one adoption attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderTurnAdoption {
    /// The turn runs under `prompt`, for `binding`.
    Adopted {
        prompt: Box<PromptQueueItem>,
        binding: OwnTurnBinding,
        /// The held prompt's resumed boundary was appended while the turn was pending.
        segment_open: bool,
    },
    /// Another prompt is active or queued; `newly` is false when it was already waiting.
    Pending { newly: bool },
}

#[derive(Debug, Clone, Default)]
struct SudoWorkHold {
    entry_id: String,
    prompts: BTreeSet<String>,
}

impl OwnedAgentPromptState {
    /// Fails unless `expected_prompt_id` is still the running prompt, or there is still none.
    fn ensure_current_prompt(&self, expected_prompt_id: Option<&str>) -> Result<(), DaemonError> {
        if self.active_prompt.as_ref().map(PromptQueueItem::id) != expected_prompt_id
            || self
                .active_prompt
                .as_ref()
                .is_some_and(|prompt| prompt.status() != PromptStatus::Running)
        {
            return Err(DaemonError::LocalTransport {
                operation: "revalidate forwarded prompt",
                message: "forwarded prompt changed; its resource use is refused".into(),
            });
        }
        Ok(())
    }

    /// Whether `prompt` may become active now; a held work prompt is bound.
    fn sudo_admits(&self, prompt: &str) -> bool {
        self.sudo_work
            .as_ref()
            .is_none_or(|hold| hold.prompts.contains(prompt))
    }

    /// A prompt bound to a held sudo window starts ahead of a backlog that
    /// the window itself keeps from running.
    fn sudo_holds(&self, prompt: &str) -> bool {
        self.sudo_work
            .as_ref()
            .is_some_and(|hold| hold.prompts.contains(prompt))
    }

    fn bind_sudo_work(&mut self) {
        let Some(active) = self.active_prompt.as_ref() else {
            return;
        };
        if let Some(hold) = self
            .sudo_work
            .as_ref()
            .filter(|hold| hold.prompts.contains(active.id()))
        {
            if self.sudo_entry_id.as_deref() != Some(hold.entry_id.as_str()) {
                self.sudo_process_cutoff =
                    crate::runtime::kernel_access::process::birth_cutoff().ok();
            }
            self.sudo_entry_id = Some(hold.entry_id.clone());
        }
    }

    fn take_active_prompt(&mut self) -> Option<PromptQueueItem> {
        self.sudo_entry_id = None;
        self.sudo_process_cutoff = None;
        self.active_prompt.take()
    }

    fn set_active_prompt(&mut self, prompt: Option<PromptQueueItem>) {
        if self.active_prompt.as_ref().map(PromptQueueItem::id)
            != prompt.as_ref().map(PromptQueueItem::id)
        {
            self.sudo_entry_id = None;
            self.sudo_process_cutoff = None;
        }
        self.active_prompt = prompt;
    }

    fn from_session(session: &RuntimeSession, agent_id: &str) -> Self {
        session
            .prompt_states()
            .get(agent_id)
            .map(|state| Self {
                sudo_entry_id: None,
                sudo_process_cutoff: None,
                sudo_work: None,
                provider_turn: ProviderOwnTurn::None,
                active_prompt: state.active_prompt().cloned(),
                queued_prompts: state.queued_prompts().clone(),
            })
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct PromptStateKey {
    session_id: String,
    agent_id: String,
}

impl PromptStateKey {
    fn new(session_id: &str, agent_id: &str) -> Self {
        Self {
            session_id: session_id.to_string(),
            agent_id: agent_id.to_string(),
        }
    }
}

/// A turn's removal being written (`PromptStateOwner::begin_turn_removal`): the turn is off its
/// agent and the slot is fenced, and only this removal knows the turn's ended record, which its
/// own append (`payload`) is the one write to carry. Dropped without `commit`, the turn goes back
/// to its slot ahead of any prompt accepted meanwhile.
pub struct TurnRemoval<'a> {
    owner: &'a PromptStateOwner,
    key: PromptStateKey,
    session: RuntimeSession,
    taken: PromptQueueItem,
    ended_turn: crate::durable_prompt_state::EndedTurnSettlement,
    committed: bool,
    _writes: std::sync::MutexGuard<'a, ()>,
    _checkpoints: std::sync::MutexGuard<'a, ()>,
}

impl TurnRemoval<'_> {
    /// The agent's prompts after the removal, read while every other prompt-state write waits.
    pub fn parts(&self) -> (Option<PromptQueueItem>, VecDeque<PromptQueueItem>) {
        self.owner.state_parts(&self.session, &self.key.agent_id)
    }

    /// The removal's append: the agent's prompts without the turn, and the turn's ended record.
    pub fn payload(
        &self,
        session: &RuntimeSession,
    ) -> crate::durable_prompt_state::DurablePromptStateEventPayload {
        let (active_prompt, queued_prompts) = self.parts();
        crate::durable_prompt_state::DurablePromptStateEventPayload::capture_parts(
            session,
            &self.key.agent_id,
            active_prompt,
            queued_prompts,
            Some(self.ended_turn.clone()),
        )
    }

    /// The removal's append committed: the turn is held until its settlement is published.
    pub fn commit(mut self) -> crate::durable_prompt_state::EndedTurnSettlement {
        self.committed = true;
        self.owner
            .ended_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(self.key.clone(), self.ended_turn.clone());
        self.ended_turn.clone()
    }
}

impl Drop for TurnRemoval<'_> {
    fn drop(&mut self) {
        if !self.committed {
            self.owner
                .restore_removed_turn(&self.session, &self.key.agent_id, self.taken.clone());
        }
        // Held (or back in its slot) before the fence lifts, so nothing starts in between.
        self.owner
            .removing_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.key);
    }
}

/// Which active turn a removal takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnTake {
    /// The turn, whatever its status.
    Any,
    /// The turn only once a cancellation marked it Cancelling.
    Cancelling,
}

/// What a submission that refuses to queue says when the agent already has a turn: the caller
/// keeps its work and starts it at the next possible point. Nobody shows it to a sender.
pub const TARGET_BUSY_MESSAGE: &str = "target agent is busy; retry when its provider is ready";

#[derive(Debug, Clone, Default)]
#[doc(hidden)]
pub struct PromptStateOwner {
    state: Arc<StdMutex<PromptStateOwnerState>>,
    delivery_settlement_claims: Arc<StdMutex<BTreeSet<PromptStateKey>>>,
    /// Turns whose removal is durable and whose settlement is not published yet. Its own lock:
    /// every prompt-state append reads it, including appends made under the state lock.
    ended_turns:
        Arc<StdMutex<BTreeMap<PromptStateKey, crate::durable_prompt_state::EndedTurnSettlement>>>,
    /// Agents whose turn's removal is being written (`begin_turn_removal`): their slot stays
    /// taken. The ended record itself is the removal's own until its append commits.
    removing_turns: Arc<StdMutex<BTreeSet<PromptStateKey>>>,
    /// Taken by a turn's removal until it commits or rolls back, and by a checkpoint while it
    /// reads the Room's prompt state and the held turns, so a checkpoint sees a removal whole or
    /// not at all.
    turn_removals: Arc<StdMutex<()>>,
    /// Taken from reading an agent's prompt state to storing it by a submission's mirror and a
    /// turn's removal, so neither stores a copy older than one the other already stored.
    prompt_state_writes: Arc<StdMutex<()>>,
    provider_launch_admission: Arc<std::sync::RwLock<ProviderLaunchAdmission>>,
    has_provider_launch_waiters: Arc<std::sync::atomic::AtomicBool>,
    provider_launch_waiter_notify: Arc<tokio::sync::Notify>,
    /// Wakes the finished-task publisher when an agent's active or queued prompt leaves, so a
    /// finished task that waited for the agent to be between turns publishes without waiting for
    /// another ledger commit.
    prompt_cleared: Arc<tokio::sync::Notify>,
}

#[derive(Debug, Default)]
struct ProviderLaunchAdmission {
    wait: Option<String>,
    held_turns_ready: bool,
}

pub struct PromptDeliverySettlementClaim {
    key: PromptStateKey,
    claims: Arc<StdMutex<BTreeSet<PromptStateKey>>>,
}

impl Drop for PromptDeliverySettlementClaim {
    fn drop(&mut self) {
        self.claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.key);
    }
}

#[derive(Debug, Default)]
struct PromptStateOwnerState {
    states: BTreeMap<PromptStateKey, OwnedAgentPromptState>,
    profile_transitions: BTreeMap<PromptStateKey, Arc<()>>,
    agent_move_admission: Option<crate::agent_move::AgentMoveStore>,
    agent_profiles: Option<crate::agent::AgentServiceStore>,
    room_setup: crate::session::RoomSetupStore,
    queue_promotions: BTreeSet<PromptStateKey>,
    /// Agents atomically fenced for finished-tree deletion: no prompt, turn adoption,
    /// inbox message, or new child may be admitted while an agent is in this set.
    fenced_for_deletion: BTreeSet<String>,
}

/// Read-only view of prompt state held inside `plan_and_fence_deletion` while
/// the `prompt_state_owner` mutex is locked.
pub struct DeletionFenceView<'a> {
    owner: &'a mut PromptStateOwnerState,
    ended_turns: &'a std::sync::Mutex<
        BTreeMap<PromptStateKey, crate::durable_prompt_state::EndedTurnSettlement>,
    >,
}

impl DeletionFenceView<'_> {
    pub fn is_fenced(&self, agent_id: &str) -> bool {
        self.owner.fenced_for_deletion.contains(agent_id)
    }

    pub fn has_active_or_transitioning_prompt(
        &mut self,
        session: &RuntimeSession,
        agent_id: &str,
    ) -> bool {
        let key = PromptStateKey::new(session.id(), agent_id);
        let holds_ended = self
            .ended_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(&key);
        let state = self.owner.ensure_agent_state(session, agent_id);
        state.active_prompt.is_some()
            || !matches!(state.provider_turn, ProviderOwnTurn::None)
            || self.owner.execution_transition_pending(&key)
            || self.owner.agent_profile_waiting_for_settlement(agent_id)
            || holds_ended
    }

    pub fn has_queued_prompts(&mut self, session: &RuntimeSession, agent_id: &str) -> bool {
        !self
            .owner
            .ensure_agent_state(session, agent_id)
            .queued_prompts
            .is_empty()
    }
}

fn agent_being_deleted_error(operation: &'static str, agent_id: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation,
        message: format!("agent `{agent_id}` is being deleted"),
    }
}

impl PromptStateOwner {
    pub fn provider_launch_wait(&self) -> Option<String> {
        self.provider_launch_admission
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .wait
            .clone()
    }

    pub fn set_provider_launch_wait(&self, wait: Option<String>) {
        let should_wake = {
            let mut admission = self
                .provider_launch_admission
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let changed = admission.wait != wait;
            let active = wait.is_some();
            admission.wait = wait;
            admission.held_turns_ready = false;
            changed || active
        };
        if should_wake {
            self.provider_launch_waiter_notify.notify_waiters();
        }
    }

    pub fn has_provider_launch_waiters(&self) -> bool {
        self.has_provider_launch_waiters
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn provider_launch_waiter_notify(&self) -> &Arc<tokio::sync::Notify> {
        &self.provider_launch_waiter_notify
    }

    fn notify_prompt_cleared(&self) {
        self.prompt_cleared.notify_one();
    }

    /// Returns when an agent's active or queued prompt left since the last return.
    pub async fn prompt_cleared(&self) {
        self.prompt_cleared.notified().await;
    }

    fn mark_provider_launch_waiters(&self) {
        self.has_provider_launch_waiters
            .store(true, std::sync::atomic::Ordering::Release);
        self.provider_launch_waiter_notify.notify_waiters();
    }

    pub fn set_held_provider_turns_ready(&self, ready: bool) {
        let mut admission = self
            .provider_launch_admission
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        admission.held_turns_ready = ready && admission.wait.is_none();
    }

    pub fn queued_provider_launch_wait(&self, prompt: &PromptQueueItem) -> Option<String> {
        let admission = self
            .provider_launch_admission
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        admission
            .wait
            .as_deref()
            .or_else(|| prompt.launch_wait().filter(|_| !admission.held_turns_ready))
            .map(str::to_owned)
    }

    /// Only queues with a durable resource wait are retried by the resource scheduler.
    pub fn provider_launch_waiters(&self) -> Vec<(String, String)> {
        use std::sync::atomic::Ordering;
        if !self.has_provider_launch_waiters.load(Ordering::Acquire) {
            return Vec::new();
        }
        let owner = crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut waiting: Vec<_> = owner
            .states
            .iter()
            .filter_map(|(key, state)| {
                let head = state.queued_prompts.front()?;
                (state.active_prompt.is_none() && head.launch_wait().is_some()).then_some((
                    !head.comes_from_person(),
                    head.created_at_ms(),
                    key,
                ))
            })
            .collect();
        if waiting.is_empty()
            && !owner.states.values().any(|state| {
                state
                    .queued_prompts
                    .iter()
                    .any(|prompt| prompt.launch_wait().is_some())
            })
        {
            self.has_provider_launch_waiters
                .store(false, Ordering::Release);
        }
        waiting.sort_unstable();
        waiting
            .into_iter()
            .map(|(_, _, key)| (key.session_id.clone(), key.agent_id.clone()))
            .collect()
    }

    pub fn note_provider_launch_wait(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        prompt_id: &str,
        message: &str,
    ) -> bool {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = owner.ensure_agent_state(session, agent_id);
        let queue = &mut state.queued_prompts;
        if queue.front().is_none_or(|head| head.id() != prompt_id) {
            return false;
        }
        let mut after_submitted_steer = 0;
        let mut changed = false;
        for (index, prompt) in queue.iter_mut().enumerate() {
            if prompt.remote_steer_reserved() {
                after_submitted_steer = index + 1;
            } else if prompt.launch_wait() != Some(message) {
                prompt.set_launch_wait(Some(message.to_owned()));
                changed = true;
            }
        }
        // No waiting turn can overtake a reserved steer or change its position.
        let eligible = &mut queue.make_contiguous()[after_submitted_steer..];
        if !eligible.is_sorted_by_key(|prompt| !prompt.comes_from_person()) {
            eligible.sort_by_key(|prompt| !prompt.comes_from_person());
            changed = true;
        }
        if changed {
            self.mark_provider_launch_waiters();
        }
        changed
    }

    /// Commit delivery settlement while admission/cancellation cannot replace
    /// this prompt. The callback must not reenter this owner.
    pub fn settle_active_remote_dispatch_if_matches(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        prompt_id: &str,
        delivery: RemotePromptDelivery<'_>,
        commit: impl FnOnce(
            &PromptQueueItem,
            &VecDeque<PromptQueueItem>,
            Option<PromptQueueItem>,
            VecDeque<PromptQueueItem>,
        ) -> Result<bool, DaemonError>,
    ) -> Result<Option<PromptQueueItem>, DaemonError> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = owner.ensure_agent_state(session, agent_id);
        let Some(current) = state.active_prompt.as_ref().filter(|prompt| {
            prompt.id() == prompt_id
                && matches!(
                    prompt.durable_delivery_phase(),
                    Some(crate::session::DurablePromptDeliveryPhase::Accepted)
                        | Some(crate::session::DurablePromptDeliveryPhase::Dispatching)
                )
        }) else {
            return Ok(None);
        };
        let mut settled = current.clone();
        let mut queued = state.queued_prompts.clone();
        let next = match delivery {
            RemotePromptDelivery::Delivered(run_id) => {
                settled.set_durable_delivery(
                    crate::session::DurablePromptDeliveryPhase::Delivered,
                    Some(run_id.to_string()),
                    None,
                );
                if settled.status() == PromptStatus::Dispatching {
                    settled.set_status(PromptStatus::Running);
                }
                Some(settled.clone())
            }
            RemotePromptDelivery::WaitingForMemory(reason) => {
                settled.set_durable_delivery(
                    crate::session::DurablePromptDeliveryPhase::Accepted,
                    None,
                    None,
                );
                settled.clear_durable_delivery_failure();
                settled.set_durable_delivery_reconciliation_pending(false);
                if settled.status() == PromptStatus::Cancelling {
                    // The worker proved that no provider turn needs to be cancelled.
                    // Keep the durable cancellation intent for the normal finalizer.
                    Some(settled.clone())
                } else {
                    settled.set_status(PromptStatus::Queued);
                    settled.set_launch_wait(Some(reason.to_owned()));
                    let after_submitted_steer = queued
                        .iter()
                        .rposition(PromptQueueItem::remote_steer_reserved)
                        .map_or(0, |index| index + 1);
                    queued.insert(after_submitted_steer, settled.clone());
                    let eligible = &mut queued.make_contiguous()[after_submitted_steer..];
                    eligible.sort_by_key(|prompt| !prompt.comes_from_person());
                    for prompt in eligible {
                        prompt.set_launch_wait(Some(reason.to_owned()));
                    }
                    None
                }
            }
            RemotePromptDelivery::Rejected => {
                settled.set_status(PromptStatus::Cancelled);
                None
            }
        };
        if !matches!(delivery, RemotePromptDelivery::WaitingForMemory(_)) {
            // The worker answered: nothing behind this prompt waits for that machine any more. A
            // mark left there would start the next one even after this one failed.
            for prompt in &mut queued {
                prompt.set_launch_wait(None);
            }
        }
        if !commit(current, &state.queued_prompts, next.clone(), queued.clone())? {
            return Ok(None);
        }
        if settled.launch_wait().is_some() {
            self.mark_provider_launch_waiters();
        }
        let cleared = next.is_none();
        state.set_active_prompt(next);
        state.queued_prompts = queued;
        drop(owner);
        if cleared {
            self.notify_prompt_cleared();
        }
        Ok(Some(settled))
    }

    /// Keep a successor from replacing this cancellation during physical teardown.
    /// The callback must not reenter the prompt owner.
    pub fn with_cancelling_prompt_if_matches<R>(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        prompt_id: &str,
        finish: impl FnOnce() -> Result<R, DaemonError>,
    ) -> Result<Option<R>, DaemonError> {
        let mut owner = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = owner.ensure_agent_state(session, agent_id);
        if !state.active_prompt.as_ref().is_some_and(|prompt| {
            prompt.id() == prompt_id && prompt.status() == PromptStatus::Cancelling
        }) {
            return Ok(None);
        }
        finish().map(Some)
    }

    pub fn try_claim_active_prompt_delivery_settlement(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        prompt_id: &str,
        provider_run_id: &str,
    ) -> Option<PromptDeliverySettlementClaim> {
        let key = PromptStateKey::new(session.id(), agent_id);
        {
            let mut claims = self
                .delivery_settlement_claims
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !claims.insert(key.clone()) {
                return None;
            }
        }
        let matches = crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .ensure_agent_state(session, agent_id)
            .active_prompt
            .as_ref()
            .is_some_and(|prompt| {
                prompt.id() == prompt_id
                    && prompt.durable_delivery_phase()
                        == Some(crate::session::DurablePromptDeliveryPhase::Dispatching)
                    && prompt.durable_delivery_provider_run_id() == Some(provider_run_id)
            });
        if !matches {
            self.delivery_settlement_claims
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&key);
            return None;
        }
        Some(PromptDeliverySettlementClaim {
            key,
            claims: Arc::clone(&self.delivery_settlement_claims),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn compare_and_mark_active_prompt_delivery_failure(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        prompt_id: &str,
        provider_run_id: &str,
        provider_session_id: &str,
        status_transition: (PromptStatus, PromptStatus),
        failure_reason: &str,
    ) -> Option<PromptQueueItem> {
        let (expected_status, next_status) = status_transition;
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = owner.ensure_agent_state(session, agent_id);
        let active = state.active_prompt.as_mut()?;
        if active.id() != prompt_id
            || active.status() != expected_status
            || active.durable_delivery_phase()
                != Some(crate::session::DurablePromptDeliveryPhase::Dispatching)
            || active.durable_delivery_provider_run_id() != Some(provider_run_id)
            || active.durable_delivery_provider_session_id() != Some(provider_session_id)
        {
            return None;
        }
        if next_status == PromptStatus::Cancelling {
            state.sudo_entry_id = None;
            state.sudo_process_cutoff = None;
        }
        active.set_status(next_status);
        if next_status == PromptStatus::Cancelling {
            active.mark_durable_delivery_failure(
                expected_status == PromptStatus::Cancelling,
                failure_reason,
            );
        } else {
            active.clear_durable_delivery_failure();
        }
        Some(active.clone())
    }

    pub fn compare_and_restore_active_prompt_after_resume_superseded(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        prompt_id: &str,
        provider_run_id: &str,
        failed_provider_session_id: &str,
        current_provider_session_id: &str,
    ) -> Option<(PromptQueueItem, PromptQueueItem)> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = owner
            .ensure_agent_state(session, agent_id)
            .active_prompt
            .as_mut()?;
        if active.id() != prompt_id
            || active.status() != PromptStatus::Cancelling
            || !active.durable_delivery_failure_pending()
            || active.durable_delivery_phase()
                != Some(crate::session::DurablePromptDeliveryPhase::Dispatching)
            || active.durable_delivery_provider_run_id() != Some(provider_run_id)
            || active.durable_delivery_provider_session_id() != Some(failed_provider_session_id)
        {
            return None;
        }
        let previous = active.clone();
        active.set_status(PromptStatus::Dispatching);
        active.set_durable_delivery(
            crate::session::DurablePromptDeliveryPhase::Dispatching,
            Some(provider_run_id.to_string()),
            Some(current_provider_session_id.to_string()),
        );
        active.clear_durable_delivery_failure();
        Some((previous, active.clone()))
    }

    pub fn replay_durable_submission(
        &self,
        session: &RuntimeSession,
        prompt: &PromptQueueItem,
    ) -> Result<Option<PromptSubmissionOutcome>, DaemonError> {
        let Some(operation_id) = prompt.durable_operation_id() else {
            return Ok(None);
        };
        let fingerprint =
            prompt
                .durable_operation_fingerprint()
                .ok_or_else(|| DaemonError::LocalTransport {
                    operation: "replay durable prompt submission",
                    message: format!(
                        "prompt operation `{operation_id}` is missing its request fingerprint"
                    ),
                })?;
        crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .submission_for_durable_operation(session.id(), operation_id, fingerprint, prompt)
    }

    pub fn active_prompt_for_agent(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
    ) -> Option<PromptQueueItem> {
        crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .ensure_agent_state(session, agent_id)
            .active_prompt
            .clone()
    }

    /// What the agent's turn authority holds, for a log line that explains a refused tool call:
    /// the active prompt, how many wait behind it, and the provider's own turn.
    pub fn turn_authority_snapshot(&self, session_id: &str, agent_id: &str) -> serde_json::Value {
        let owner = crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(state) = owner.states.get(&PromptStateKey::new(session_id, agent_id)) else {
            return serde_json::json!({"active_prompt_id": null, "queued": 0, "own_turn": "none"});
        };
        let own_turn = match &state.provider_turn {
            ProviderOwnTurn::None => "none".to_string(),
            ProviderOwnTurn::Pending(pending) => format!(
                "pending on {} ({:?}, {:?})",
                pending.provider_run_id, pending.binding, pending.output
            ),
            ProviderOwnTurn::Adopted { prompt_id, .. } => format!("adopted as {prompt_id}"),
        };
        serde_json::json!({
            "active_prompt_id": state.active_prompt.as_ref().map(PromptQueueItem::id),
            "active_prompt_status": state.active_prompt.as_ref().map(|p| format!("{:?}", p.status())),
            "queued": state.queued_prompts.len(),
            "own_turn": own_turn,
        })
    }

    pub fn active_prompt_for_agent_snapshot(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
    ) -> Option<PromptQueueItem> {
        self.active_prompt_if_tracked(session.id(), agent_id)
            .flatten()
    }

    /// Returns `Some(active_prompt)` when `prompt_state_owner` already tracks `(session_id,
    /// agent_id)`, or `None` when state has not been initialized for that agent yet.
    pub fn active_prompt_if_tracked(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Option<Option<PromptQueueItem>> {
        let key = PromptStateKey::new(session_id, agent_id);
        crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .states
            .get(&key)
            .map(|state| state.active_prompt.clone())
    }

    /// The agent's active prompt and the first one queued behind it, read without creating state.
    pub fn turn_prompts_snapshot(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> (Option<PromptQueueItem>, Option<PromptQueueItem>) {
        let owner = crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        owner
            .states
            .get(&PromptStateKey::new(session_id, agent_id))
            .map_or((None, None), |state| {
                (
                    state.active_prompt.clone(),
                    state.queued_prompts.front().cloned(),
                )
            })
    }

    pub fn active_prompt_agent_id(&self, session: &RuntimeSession) -> Option<String> {
        let owner = crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(focused_agent_id) = session.focused_agent_id() {
            if owner
                .states
                .get(&PromptStateKey::new(session.id(), focused_agent_id))
                .and_then(|state| state.active_prompt.as_ref())
                .is_some()
            {
                return Some(focused_agent_id.to_string());
            }
        }

        let active_agents = owner
            .agent_ids_for_session(session)
            .into_iter()
            .filter(|agent_id| {
                owner
                    .states
                    .get(&PromptStateKey::new(session.id(), agent_id))
                    .and_then(|state| state.active_prompt.as_ref())
                    .is_some()
            })
            .collect::<Vec<_>>();
        if active_agents.len() == 1 {
            active_agents.into_iter().next()
        } else {
            None
        }
    }

    pub fn rooms_with_running_prompts_before(&self, cutoff_ms: u64) -> BTreeSet<String> {
        crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .states
            .iter()
            .filter(|(_, state)| {
                state.active_prompt.as_ref().is_some_and(|prompt| {
                    prompt.status() == PromptStatus::Running && prompt.created_at_ms() <= cutoff_ms
                })
            })
            .map(|(key, _)| key.session_id.clone())
            .collect()
    }

    pub fn has_any_active_prompt(&self, session: &RuntimeSession) -> bool {
        let owner = crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        owner.session_has_active_prompt(session)
    }

    /// Runs `operation` only while no agent of `sessions` has an active
    /// prompt, and holds the prompt state so none can start meanwhile: a sweep
    /// that decided from an earlier look must not end the run a new prompt
    /// was just given. `None` when a prompt became active.
    pub fn while_sessions_idle<R>(
        &self,
        sessions: &[RuntimeSession],
        operation: impl FnOnce() -> Result<R, DaemonError>,
    ) -> Result<Option<R>, DaemonError> {
        let owner = crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if sessions
            .iter()
            .any(|session| owner.session_has_active_prompt(session))
        {
            return Ok(None);
        }
        operation().map(Some)
    }

    pub fn active_prompt_agent_ids(&self, session: &RuntimeSession) -> Vec<String> {
        let owner = crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        owner
            .agent_ids_for_session(session)
            .into_iter()
            .filter(|agent_id| {
                owner
                    .states
                    .get(&PromptStateKey::new(session.id(), agent_id))
                    .and_then(|state| state.active_prompt.as_ref())
                    .is_some()
            })
            .collect()
    }

    #[doc(hidden)]
    pub fn queued_prompt_count_for_agent(&self, session: &RuntimeSession, agent_id: &str) -> usize {
        crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .ensure_agent_state(session, agent_id)
            .queued_prompts
            .len()
    }

    #[doc(hidden)]
    pub fn submit_prepared_prompt(
        &self,
        session: &RuntimeSession,
        prompt: PromptQueueItem,
        force_queue: bool,
    ) -> Result<PromptSubmissionOutcome, DaemonError> {
        self.submit_prepared_prompt_with_queue_policy(session, prompt, force_queue, true)
    }

    pub fn submit_prepared_prompt_with_queue_policy(
        &self,
        session: &RuntimeSession,
        prompt: PromptQueueItem,
        force_queue: bool,
        allow_queue: bool,
    ) -> Result<PromptSubmissionOutcome, DaemonError> {
        Self::into_submission_outcome(self.submit_prepared_prompt_inner(
            session,
            prompt,
            force_queue,
            allow_queue,
            false,
            true,
        )?)
    }

    /// Admits a prompt under the `PromptStateOwner` lock. When the gate is open to start
    /// immediately and `has_provider_run` is false, returns `NeedsProviderRun` without mutating
    /// prompt state so the caller can launch a fresh run first (Row 2886).
    pub fn admit_prepared_prompt_with_queue_policy(
        &self,
        session: &RuntimeSession,
        prompt: PromptQueueItem,
        force_queue: bool,
        allow_queue: bool,
        has_provider_run: bool,
    ) -> Result<PromptAdmissionOutcome, DaemonError> {
        self.submit_prepared_prompt_inner(
            session,
            prompt,
            force_queue,
            allow_queue,
            false,
            has_provider_run,
        )
    }

    /// Submits `prompt` only once `commit` made the resulting `(active, queued)` state durable,
    /// while admission and cancellation cannot replace it: a failed commit leaves in-memory prompt
    /// state untouched (store first, memory second). Returns `(outcome, replayed)`.
    /// The callback must not reenter this owner.
    pub fn submit_prepared_prompt_with_commit(
        &self,
        session: &RuntimeSession,
        mut prompt: PromptQueueItem,
        force_queue: bool,
        allow_queue: bool,
        commit: impl FnOnce(
            Option<&PromptQueueItem>,
            &VecDeque<PromptQueueItem>,
            Option<&crate::durable_prompt_state::EndedTurnSettlement>,
            &PromptSubmissionOutcome,
        ) -> Result<(), DaemonError>,
    ) -> Result<(PromptSubmissionOutcome, bool), DaemonError> {
        let agent_id = prompt.target_agent_id().to_string();
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        if owner.fenced_for_deletion.contains(&agent_id) {
            return Err(agent_being_deleted_error("submit prompt", &agent_id));
        }
        if session
            .agents()
            .iter()
            .any(|agent| agent.id() == agent_id && agent.archived())
        {
            return Err(DaemonError::LocalTransport {
                operation: "submit prompt",
                message: "Unarchive this agent before sending it work.".into(),
            });
        }
        if let (Some(operation_id), Some(fingerprint)) = (
            prompt.durable_operation_id(),
            prompt.durable_operation_fingerprint(),
        ) {
            if let Some(outcome) = owner.submission_for_durable_operation(
                session.id(),
                operation_id,
                fingerprint,
                &prompt,
            )? {
                return Ok((outcome, true));
            }
        }
        let backlog_parked = backlog_parked(session, &agent_id);
        let state = owner.ensure_agent_state(session, &agent_id);
        if let Some(reason) = state
            .queued_prompts
            .iter()
            .find_map(PromptQueueItem::launch_wait)
            .filter(|_| !backlog_parked)
        {
            prompt.set_launch_wait(Some(reason.to_owned()));
        }
        let starts = self.admission_starts(&mut owner, session, &prompt, force_queue);
        let (next_active, next_queued, outcome, has_launch_wait) = if starts {
            let state = owner.ensure_agent_state(session, &agent_id);
            prompt.set_durable_initially_queued(false);
            prompt.set_durable_delivery(
                crate::session::DurablePromptDeliveryPhase::Accepted,
                None,
                None,
            );
            prompt.set_status(PromptStatus::Running);
            let next_queued = state.queued_prompts.clone();
            let outcome = PromptSubmissionOutcome::Started {
                prompt: prompt.clone(),
            };
            (Some(prompt), next_queued, outcome, false)
        } else {
            if !allow_queue {
                return Err(DaemonError::LocalTransport {
                    operation: "send agent message",
                    message: TARGET_BUSY_MESSAGE.to_string(),
                });
            }
            let keeps_id = prompt.durable_operation_id().is_some() || prompt.is_visitor_request();
            let pending_prompt_id = if keeps_id {
                prompt.id().to_string()
            } else {
                owner.next_pending_prompt_id()
            };
            let state = owner.ensure_agent_state(session, &agent_id);
            if state.queued_prompts.len() >= PROMPT_QUEUE_LIMIT && !continues_catalog_task(&prompt)
            {
                crate::logging::warn_with_fields(
                    "daemon.prompt_queue",
                    "agent prompt queue overloaded",
                    serde_json::json!({
                        "session_id": session.id(),
                        "agent_id": agent_id,
                        "prompt_id": prompt.id(),
                        "queued_prompts": state.queued_prompts.len(),
                        "queue_limit": PROMPT_QUEUE_LIMIT,
                    }),
                );
                return Err(DaemonError::LocalTransport {
                    operation: "queue prompt",
                    message: format!(
                        "agent prompt queue overloaded: queued prompt limit {PROMPT_QUEUE_LIMIT} reached"
                    ),
                });
            }
            prompt.set_durable_initially_queued(true);
            prompt.set_durable_delivery(
                crate::session::DurablePromptDeliveryPhase::Accepted,
                None,
                None,
            );
            prompt = prompt.into_pending_queue_item(pending_prompt_id);
            let has_launch_wait = prompt.launch_wait().is_some();
            let mut next_queued = state.queued_prompts.clone();
            if has_launch_wait && prompt.comes_from_person() {
                let after_submitted_steer = next_queued
                    .iter()
                    .rposition(PromptQueueItem::remote_steer_reserved)
                    .map_or(0, |index| index + 1);
                next_queued.push_back(prompt.clone());
                next_queued.make_contiguous()[after_submitted_steer..]
                    .sort_by_key(|queued| !queued.comes_from_person());
            } else if prompt.workflow_run_id().is_some() {
                next_queued.push_back(prompt.clone());
            } else {
                let insert_at = next_queued
                    .iter()
                    .position(|queued| queued.workflow_run_id().is_some())
                    .unwrap_or(next_queued.len());
                next_queued.insert(insert_at, prompt.clone());
            }
            let next_active = state.active_prompt.clone();
            let outcome = PromptSubmissionOutcome::Queued { prompt };
            (next_active, next_queued, outcome, has_launch_wait)
        };
        let ended_turn = self.held_ended_turn(session.id(), &agent_id);
        commit(
            next_active.as_ref(),
            &next_queued,
            ended_turn.as_ref(),
            &outcome,
        )?;
        if has_launch_wait {
            self.mark_provider_launch_waiters();
        }
        let state = owner.ensure_agent_state(session, &agent_id);
        if starts {
            state.set_active_prompt(next_active);
            state.bind_sudo_work();
        } else {
            state.queued_prompts = next_queued;
        }
        Ok((outcome, false))
    }

    /// The prompt whose start was stopped becomes the turn that Stop ends (row 1527). No provider
    /// runs it, so what was queued behind it during the start does not hold it back.
    pub fn submit_prompt_of_stopped_start(
        &self,
        session: &RuntimeSession,
        prompt: PromptQueueItem,
    ) -> Result<PromptSubmissionOutcome, DaemonError> {
        Self::into_submission_outcome(
            self.submit_prepared_prompt_inner(session, prompt, false, false, true, true)?,
        )
    }

    fn into_submission_outcome(
        outcome: PromptAdmissionOutcome,
    ) -> Result<PromptSubmissionOutcome, DaemonError> {
        match outcome {
            PromptAdmissionOutcome::Started { prompt } => {
                Ok(PromptSubmissionOutcome::Started { prompt })
            }
            PromptAdmissionOutcome::Queued { prompt } => {
                Ok(PromptSubmissionOutcome::Queued { prompt })
            }
            PromptAdmissionOutcome::Replayed(outcome) => Ok(outcome),
            PromptAdmissionOutcome::NeedsProviderRun => Err(DaemonError::LocalTransport {
                operation: "submit prompt",
                message: "prompt admission required a provider run".into(),
            }),
        }
    }

    fn submit_prepared_prompt_inner(
        &self,
        session: &RuntimeSession,
        mut prompt: PromptQueueItem,
        force_queue: bool,
        allow_queue: bool,
        stopped_start: bool,
        has_provider_run: bool,
    ) -> Result<PromptAdmissionOutcome, DaemonError> {
        let agent_id = prompt.target_agent_id().to_string();
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        if owner.fenced_for_deletion.contains(&agent_id) {
            return Err(agent_being_deleted_error("submit prompt", &agent_id));
        }
        if session
            .agents()
            .iter()
            .any(|agent| agent.id() == agent_id && agent.archived())
        {
            return Err(DaemonError::LocalTransport {
                operation: "submit prompt",
                message: "Unarchive this agent before sending it work.".into(),
            });
        }
        if let (Some(operation_id), Some(fingerprint)) = (
            prompt.durable_operation_id(),
            prompt.durable_operation_fingerprint(),
        ) {
            if let Some(outcome) = owner.submission_for_durable_operation(
                session.id(),
                operation_id,
                fingerprint,
                &prompt,
            )? {
                return Ok(PromptAdmissionOutcome::Replayed(outcome));
            }
        }
        let backlog_parked = backlog_parked(session, &agent_id);
        let state = owner.ensure_agent_state(session, &agent_id);
        if let Some(reason) = state
            .queued_prompts
            .iter()
            .find_map(PromptQueueItem::launch_wait)
            .filter(|_| !backlog_parked && !stopped_start)
        {
            prompt.set_launch_wait(Some(reason.to_owned()));
        }
        let starts = if stopped_start {
            state.active_prompt.is_none() && !self.holds_ended_turn(session.id(), &agent_id)
        } else {
            self.admission_starts(&mut owner, session, &prompt, force_queue)
        };
        if starts {
            if !has_provider_run {
                return Ok(PromptAdmissionOutcome::NeedsProviderRun);
            }
            let state = owner.ensure_agent_state(session, &agent_id);
            prompt.set_durable_initially_queued(false);
            prompt.set_durable_delivery(
                crate::session::DurablePromptDeliveryPhase::Accepted,
                None,
                None,
            );
            prompt.set_status(PromptStatus::Running);
            state.set_active_prompt(Some(prompt.clone()));
            state.bind_sudo_work();
            Ok(PromptAdmissionOutcome::Started { prompt })
        } else {
            if stopped_start {
                return Err(DaemonError::LocalTransport {
                    operation: "submit prompt",
                    message: "It was stopped before its agent was ready, and another message runs there now."
                        .into(),
                });
            }
            if !allow_queue {
                return Err(DaemonError::LocalTransport {
                    operation: "send agent message",
                    message: TARGET_BUSY_MESSAGE.to_string(),
                });
            }
            let keeps_id = prompt.durable_operation_id().is_some() || prompt.is_visitor_request();
            let pending_prompt_id = if keeps_id {
                prompt.id().to_string()
            } else {
                owner.next_pending_prompt_id()
            };
            let state = owner.ensure_agent_state(session, &agent_id);
            if state.queued_prompts.len() >= PROMPT_QUEUE_LIMIT && !continues_catalog_task(&prompt)
            {
                crate::logging::warn_with_fields(
                    "daemon.prompt_queue",
                    "agent prompt queue overloaded",
                    serde_json::json!({
                        "session_id": session.id(),
                        "agent_id": agent_id,
                        "prompt_id": prompt.id(),
                        "queued_prompts": state.queued_prompts.len(),
                        "queue_limit": PROMPT_QUEUE_LIMIT,
                    }),
                );
                return Err(DaemonError::LocalTransport {
                    operation: "queue prompt",
                    message: format!(
                        "agent prompt queue overloaded: queued prompt limit {PROMPT_QUEUE_LIMIT} reached"
                    ),
                });
            }
            prompt.set_durable_initially_queued(true);
            prompt.set_durable_delivery(
                crate::session::DurablePromptDeliveryPhase::Accepted,
                None,
                None,
            );
            prompt = prompt.into_pending_queue_item(pending_prompt_id);
            if prompt.launch_wait().is_some() {
                self.mark_provider_launch_waiters();
            }
            if prompt.launch_wait().is_some() && prompt.comes_from_person() {
                let after_submitted_steer = state
                    .queued_prompts
                    .iter()
                    .rposition(PromptQueueItem::remote_steer_reserved)
                    .map_or(0, |index| index + 1);
                state.queued_prompts.push_back(prompt.clone());
                state.queued_prompts.make_contiguous()[after_submitted_steer..]
                    .sort_by_key(|queued| !queued.comes_from_person());
            } else if prompt.workflow_run_id().is_some() {
                state.queued_prompts.push_back(prompt.clone());
            } else {
                let insert_at = state
                    .queued_prompts
                    .iter()
                    .position(|queued| queued.workflow_run_id().is_some())
                    .unwrap_or(state.queued_prompts.len());
                state.queued_prompts.insert(insert_at, prompt.clone());
            }
            Ok(PromptAdmissionOutcome::Queued { prompt })
        }
    }

    pub fn complete_active_prompt_only(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
    ) -> Option<PromptQueueItem> {
        self.complete_active_prompt_if_matches(session, agent_id, None)
    }

    /// Fails unless `expected_prompt_id` is still the agent's running prompt, or the agent
    /// still has none.
    pub fn ensure_current_prompt(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        expected_prompt_id: Option<&str>,
    ) -> Result<(), DaemonError> {
        crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .ensure_agent_state(session, agent_id)
            .ensure_current_prompt(expected_prompt_id)
    }

    /// Keep prompt replacement fenced while a synchronous, authorized operation uses it.
    pub fn with_current_prompt<R>(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        expected_prompt_id: Option<&str>,
        operation: impl FnOnce() -> Result<R, crate::error::DaemonError>,
    ) -> Result<R, crate::error::DaemonError> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        owner
            .ensure_agent_state(session, agent_id)
            .ensure_current_prompt(expected_prompt_id)?;
        operation()
    }

    /// Run a synchronous ownership transition while the active prompt cannot change.
    pub fn with_active_prompt<R>(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        operation: impl FnOnce(Option<&PromptQueueItem>) -> Result<R, DaemonError>,
    ) -> Result<R, DaemonError> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        operation(
            owner
                .ensure_agent_state(session, agent_id)
                .active_prompt
                .as_ref(),
        )
    }

    /// Run a synchronous ownership transition while `prompt_id` is in the agent's queue and
    /// cannot leave it, neither activated nor removed; `None` when it already left the queue.
    pub fn with_queued_prompt<R>(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        prompt_id: &str,
        operation: impl FnOnce() -> Result<R, DaemonError>,
    ) -> Result<Option<R>, DaemonError> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !owner
            .ensure_agent_state(session, agent_id)
            .queued_prompts
            .iter()
            .any(|prompt| prompt.id() == prompt_id)
        {
            return Ok(None);
        }
        operation().map(Some)
    }

    /// Run `before_update` and update the queued prompt text under one `prompt_state_owner` lock,
    /// so the prompt cannot start between durable admission (e.g. `/goal`) and stripping the text.
    #[allow(clippy::too_many_arguments)]
    pub fn update_queued_prompt_with(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        prompt_id: &str,
        prompt: impl Into<String>,
        pending_goal: Option<crate::session::PendingGoal>,
        editor: &crate::attachment::RuntimeAttachment,
        before_update: impl FnOnce() -> Result<(), DaemonError>,
    ) -> Result<Option<PromptQueueItem>, DaemonError> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .expect("prompt state owner lock should not be poisoned");
        let state = owner.ensure_agent_state(session, agent_id);
        let Some(queued) = state
            .queued_prompts
            .iter_mut()
            .find(|queued| queued.id() == prompt_id)
        else {
            return Ok(None);
        };
        before_update()?;
        queued.set_prompt(crate::prompt_notes::with_note_request(
            prompt.into(),
            queued.attachments(),
        ));
        queued.mark_queued_text_edited();
        // MP-08/MP-11 R1: text and acquisition provenance change under one
        // queue lock. An automated edit cannot keep a human owner's request.
        *queued = queued.clone().with_source_attachment(editor);
        // Row 1465: a queued `/goal` keeps its goal in step with its edited text.
        if let Some(goal) = pending_goal {
            queued.set_pending_goal(goal);
        }
        Ok(Some(queued.clone()))
    }

    /// Appends a steer onto a queued front prompt that has not yet been activated for provider
    /// dispatch, running `before_update` under the queue lock so receipt persistence and queue
    /// mutation cannot race with queue promotion.
    #[allow(clippy::too_many_arguments)]
    pub fn append_steer_to_queued_prompt_with(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        prompt_id: &str,
        prompt: &str,
        hidden_system_context: &str,
        attachments: Vec<crate::session::PromptAttachment>,
        before_update: impl FnOnce() -> Result<(), DaemonError>,
    ) -> Result<Option<PromptQueueItem>, DaemonError> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .expect("prompt state owner lock should not be poisoned");
        let state = owner.ensure_agent_state(session, agent_id);
        if state.active_prompt.is_some() {
            return Ok(None);
        }
        let Some(queued) = state
            .queued_prompts
            .front_mut()
            .filter(|queued| queued.id() == prompt_id && !queued.remote_steer_reserved())
        else {
            return Ok(None);
        };
        before_update()?;
        queued.append_steer(prompt, hidden_system_context, attachments);
        Ok(Some(queued.clone()))
    }

    pub fn complete_active_prompt_if_matches(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        expected_prompt_id: Option<&str>,
    ) -> Option<PromptQueueItem> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = owner.ensure_agent_state(session, agent_id);
        if expected_prompt_id.is_some_and(|expected_prompt_id| {
            state.active_prompt.as_ref().map(PromptQueueItem::id) != Some(expected_prompt_id)
        }) {
            return None;
        }
        let mut completed = state.take_active_prompt()?;
        completed.set_status(PromptStatus::Completed);
        drop(owner);
        self.notify_prompt_cleared();
        Some(completed)
    }

    /// Complete the active prompt only once `commit` made its ending durable, while admission
    /// and cancellation cannot replace it: a failed commit leaves it active for a retry. The
    /// callback gets the prompt and its queue and must not reenter this owner.
    pub fn complete_active_prompt_with_commit(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        expected_prompt_id: Option<&str>,
        commit: impl FnOnce(&PromptQueueItem, &VecDeque<PromptQueueItem>) -> Result<(), DaemonError>,
    ) -> Result<Option<PromptQueueItem>, DaemonError> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = owner.ensure_agent_state(session, agent_id);
        let Some(current) = state.active_prompt.as_ref().filter(|prompt| {
            expected_prompt_id.is_none_or(|expected_prompt_id| prompt.id() == expected_prompt_id)
        }) else {
            return Ok(None);
        };
        commit(current, &state.queued_prompts)?;
        let mut completed = state
            .take_active_prompt()
            .expect("the active prompt was checked above under this lock");
        // A Stop that marked the turn Cancelling before commit wins over normal completion.
        let status = if completed.status() == PromptStatus::Cancelling {
            PromptStatus::Cancelled
        } else {
            PromptStatus::Completed
        };
        completed.set_status(status);
        drop(owner);
        self.notify_prompt_cleared();
        Ok(Some(completed))
    }

    /// Failure cannot take a turn whose physical cancellation owns settlement.
    pub fn fail_active_prompt_if_matches(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        expected_prompt_id: Option<&str>,
    ) -> Option<PromptQueueItem> {
        let mut owner = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = owner.ensure_agent_state(session, agent_id);
        let current = state.active_prompt.as_ref()?;
        if current.status() == PromptStatus::Cancelling
            || expected_prompt_id.is_some_and(|id| current.id() != id)
        {
            return None;
        }
        let mut completed = state.take_active_prompt()?;
        completed.set_status(PromptStatus::Completed);
        drop(owner);
        self.notify_prompt_cleared();
        Some(completed)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn cancel_active_prompt_only(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
    ) -> Option<PromptQueueItem> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = owner.ensure_agent_state(session, agent_id);
        let mut cancelled = state.take_active_prompt()?;
        cancelled.set_status(PromptStatus::Cancelled);
        drop(owner);
        self.notify_prompt_cleared();
        Some(cancelled)
    }

    /// Takes the active prompt `prompt_id` for its removal; `None` when another turn has the slot
    /// or `take` refuses its status.
    fn take_active_prompt_for_removal(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        prompt_id: Option<&str>,
        take: TurnTake,
    ) -> Option<PromptQueueItem> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = owner.ensure_agent_state(session, agent_id);
        let active = state.active_prompt.as_ref()?;
        if prompt_id.is_some_and(|prompt_id| active.id() != prompt_id)
            || (take == TurnTake::Cancelling && active.status() != PromptStatus::Cancelling)
        {
            return None;
        }
        let taken = state.take_active_prompt();
        drop(owner);
        if taken.is_some() {
            self.notify_prompt_cleared();
        }
        taken
    }

    /// Puts back a turn whose removal was not written, keeping every prompt queued meanwhile. Its
    /// open removal kept the slot empty; should something else hold it, the turn goes to the
    /// queue's head rather than being lost.
    fn restore_removed_turn(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        prompt: PromptQueueItem,
    ) {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = owner.ensure_agent_state(session, agent_id);
        if state.active_prompt.is_none() {
            state.set_active_prompt(Some(prompt));
        } else {
            state.queued_prompts.push_front(prompt);
        }
    }

    pub fn bind_sudo_turn(
        &self,
        session: &RuntimeSession,
        agent: &str,
        prompt: &str,
        entry: &str,
    ) -> bool {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = owner.ensure_agent_state(session, agent);
        if !state
            .active_prompt
            .as_ref()
            .is_some_and(|active| active.id() == prompt && active.status() == PromptStatus::Running)
        {
            return false;
        }
        if state.sudo_entry_id.as_deref() != Some(entry) {
            state.sudo_process_cutoff = crate::runtime::kernel_access::process::birth_cutoff().ok();
        }
        state.sudo_entry_id = Some(entry.into());
        true
    }

    pub fn prompt_is_sudo_bound(
        &self,
        session: &RuntimeSession,
        agent: &str,
        prompt: &str,
    ) -> bool {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = owner.ensure_agent_state(session, agent);
        state.sudo_entry_id.is_some()
            && state
                .active_prompt
                .as_ref()
                .is_some_and(|active| active.id() == prompt)
    }

    /// The running prompt bound to a sudo window, as `(entry_id, prompt_id)`.
    pub fn sudo_bound_prompt(
        &self,
        session: &RuntimeSession,
        agent: &str,
    ) -> Option<(String, String)> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = owner.ensure_agent_state(session, agent);
        let entry = state.sudo_entry_id.clone()?;
        state
            .active_prompt
            .as_ref()
            .filter(|active| active.status() == PromptStatus::Running)
            .map(|active| (entry, active.id().to_owned()))
    }

    /// Returns the cutoff only for the exact running prompt/window binding.
    pub fn sudo_bound_process_cutoff(
        &self,
        session: &RuntimeSession,
        agent: &str,
        entry: &str,
        prompt: &str,
    ) -> Option<u64> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = owner.ensure_agent_state(session, agent);
        if state.sudo_entry_id.as_deref() != Some(entry)
            || !state.active_prompt.as_ref().is_some_and(|active| {
                active.id() == prompt && active.status() == PromptStatus::Running
            })
        {
            return None;
        }
        state.sudo_process_cutoff
    }

    /// Hold `agent` for one sudo window's work; `prompt` is its first turn.
    pub fn hold_sudo_work(&self, session: &RuntimeSession, agent: &str, entry: &str, prompt: &str) {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        owner.ensure_agent_state(session, agent).sudo_work = Some(SudoWorkHold {
            entry_id: entry.into(),
            prompts: BTreeSet::from([prompt.to_owned()]),
        });
    }

    /// Admit a kernel-correlated continuation of the held work.
    pub fn admit_sudo_work_prompt(
        &self,
        session: &RuntimeSession,
        agent: &str,
        entry: &str,
        prompt: &str,
    ) -> bool {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        if owner.fenced_for_deletion.contains(agent) {
            return false;
        }
        let Some(hold) = owner
            .ensure_agent_state(session, agent)
            .sudo_work
            .as_mut()
            .filter(|hold| hold.entry_id == entry)
        else {
            return false;
        };
        hold.prompts.insert(prompt.into());
        true
    }

    pub fn sudo_work_held(&self, session: &RuntimeSession, agent: &str) -> bool {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        owner.ensure_agent_state(session, agent).sudo_work.is_some()
    }

    /// End the window's hold and any binding; regular work keeps running.
    pub fn release_sudo_work(&self, session: &RuntimeSession, agent: &str, entry: &str) {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = owner.ensure_agent_state(session, agent);
        if state
            .sudo_work
            .as_ref()
            .is_some_and(|hold| hold.entry_id == entry)
        {
            state.sudo_work = None;
        }
        if state.sudo_entry_id.as_deref() == Some(entry) {
            state.sudo_entry_id = None;
            state.sudo_process_cutoff = None;
        }
    }

    pub fn begin_cancelling_active_prompt(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
    ) -> Option<PromptQueueItem> {
        self.begin_cancelling_prompt_if_matches(session, agent_id, None)
    }

    pub fn begin_cancelling_prompt_if_matches(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        expected: Option<&str>,
    ) -> Option<PromptQueueItem> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = owner.ensure_agent_state(session, agent_id);
        let active = state.active_prompt.as_mut()?;
        // MP-08/MP-10: compare under the same lock that marks cancellation.
        if expected.is_some_and(|id| active.id() != id && active.pending_prompt_id() != Some(id)) {
            return None;
        }
        state.sudo_entry_id = None;
        state.sudo_process_cutoff = None;
        active.set_status(PromptStatus::Cancelling);
        Some(active.clone())
    }

    /// Takes back a stop that could not be stored: the turn, if it is still the agent's, has the
    /// status it had `before`. Its sudo stays revoked.
    pub fn take_back_cancellation(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        before: &PromptQueueItem,
    ) {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(active) = owner
            .ensure_agent_state(session, agent_id)
            .active_prompt
            .as_mut()
            .filter(|active| {
                active.id() == before.id() && active.status() == PromptStatus::Cancelling
            })
        {
            active.set_status(before.status());
        }
    }

    /// Marks the agent's active turn as one whose question the kernel stopped under.
    pub fn mark_active_prompt_question_wait_stopped(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        prompt_id: &str,
    ) -> bool {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(active) = owner
            .ensure_agent_state(session, agent_id)
            .active_prompt
            .as_mut()
            .filter(|active| active.id() == prompt_id)
        else {
            return false;
        };
        active.set_question_wait_stopped();
        true
    }

    pub fn mark_active_prompt_running(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
    ) -> Option<PromptQueueItem> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = owner
            .ensure_agent_state(session, agent_id)
            .active_prompt
            .as_mut()?;
        active.set_status(PromptStatus::Running);
        Some(active.clone())
    }

    /// The moment between a worker's receipt and its provider's start, held for a test.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_active_prompt_status_for_test(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        status: PromptStatus,
    ) {
        crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .ensure_agent_state(session, agent_id)
            .active_prompt
            .as_mut()
            .expect("an active prompt")
            .set_status(status);
    }

    pub fn mark_active_prompt_delivery(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        prompt_id: &str,
        phase: crate::session::DurablePromptDeliveryPhase,
        provider_run_id: Option<String>,
        provider_session_id: Option<String>,
    ) -> Result<PromptQueueItem, DaemonError> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = owner
            .ensure_agent_state(session, agent_id)
            .active_prompt
            .as_mut()
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: session.id().to_string(),
            })?;
        if active.id() != prompt_id {
            return Err(DaemonError::LocalTransport {
                operation: "mark prompt delivery",
                message: format!(
                    "active prompt `{}` does not match delivery prompt `{prompt_id}`",
                    active.id()
                ),
            });
        }
        if phase == crate::session::DurablePromptDeliveryPhase::Dispatching
            && active.status() == PromptStatus::Cancelling
        {
            if active.durable_delivery_phase()
                != Some(crate::session::DurablePromptDeliveryPhase::Dispatching)
            {
                return Err(DaemonError::LocalTransport {
                    operation: "mark prompt delivery",
                    message: format!(
                        "cancelling prompt `{prompt_id}` cannot start remote dispatch"
                    ),
                });
            }
            // The delivery phase already crossed the durable pre-send boundary. Preserve its
            // receipt identity so cancellation can reconcile the in-flight worker request.
            return Ok(active.clone());
        }
        active.set_durable_delivery(phase, provider_run_id, provider_session_id);
        if phase == crate::session::DurablePromptDeliveryPhase::Delivered
            && active.status() == PromptStatus::Dispatching
        {
            active.set_status(PromptStatus::Running);
        }
        Ok(active.clone())
    }

    /// Records the substitutes the turn of `prompt_id` has run on, while
    /// `provider_run_id` still delivers it.
    pub fn set_active_prompt_delivery_substitutes(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        prompt_id: &str,
        provider_run_id: &str,
        substitutes: Vec<crate::agent::AgentSubstituteProfile>,
    ) -> Option<PromptQueueItem> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = owner
            .ensure_agent_state(session, agent_id)
            .active_prompt
            .as_mut()
            .filter(|active| {
                active.id() == prompt_id
                    && active.durable_delivery_provider_run_id() == Some(provider_run_id)
            })?;
        active.set_durable_delivery_substitutes(substitutes);
        Some(active.clone())
    }

    pub fn replace_active_prompt_if_matches(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        expected: &PromptQueueItem,
        replacement: PromptQueueItem,
    ) -> bool {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = &mut owner.ensure_agent_state(session, agent_id).active_prompt;
        if active.as_ref() != Some(expected) {
            return false;
        }
        *active = Some(replacement);
        true
    }

    pub fn restore_reserved_prompt_if_unclaimed(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        prompt: PromptQueueItem,
        expected_queue: &VecDeque<PromptQueueItem>,
    ) -> bool {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = owner.ensure_agent_state(session, agent_id);
        if state.active_prompt.is_some() || &state.queued_prompts != expected_queue {
            return false;
        }
        state.set_active_prompt(Some(prompt));
        true
    }

    pub fn begin_active_prompt_recovery(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        prompt_id: &str,
    ) -> Result<PromptQueueItem, DaemonError> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = owner
            .ensure_agent_state(session, agent_id)
            .active_prompt
            .as_mut()
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: session.id().to_string(),
            })?;
        if active.id() != prompt_id {
            return Err(DaemonError::LocalTransport {
                operation: "begin prompt recovery",
                message: format!(
                    "active prompt `{}` does not match recovery prompt `{prompt_id}`",
                    active.id()
                ),
            });
        }
        active.begin_durable_recovery_operation();
        Ok(active.clone())
    }

    pub fn mark_active_prompt_recovery_phase(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        prompt_id: &str,
        operation_id: &str,
        phase: crate::session::DurablePromptDeliveryPhase,
    ) -> Result<PromptQueueItem, DaemonError> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = owner
            .ensure_agent_state(session, agent_id)
            .active_prompt
            .as_mut()
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: session.id().to_string(),
            })?;
        if active.id() != prompt_id || !active.mark_durable_recovery_phase(operation_id, phase) {
            return Err(DaemonError::LocalTransport {
                operation: "mark prompt recovery",
                message: format!(
                    "active prompt `{}` does not match recovery operation `{operation_id}` for prompt `{prompt_id}`",
                    active.id()
                ),
            });
        }
        Ok(active.clone())
    }

    pub fn peek_next_queued_prompt(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
    ) -> Option<PromptQueueItem> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        if owner.agent_move_pending(&PromptStateKey::new(session.id(), agent_id)) {
            return None;
        }
        owner
            .ensure_agent_state(session, agent_id)
            .queued_prompts
            .front()
            .filter(|prompt| !prompt.remote_steer_reserved())
            .cloned()
    }

    pub fn reserve_queued_prompt_remote_steer(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        expected_active_prompt_id: &str,
        expected_prompt: &PromptQueueItem,
    ) -> Result<u64, DaemonError> {
        self.reserve_queued_prompt_remote_steer_with_hook(
            session,
            agent_id,
            expected_active_prompt_id,
            expected_prompt,
            || {},
        )
    }

    fn reserve_queued_prompt_remote_steer_with_hook<F>(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        expected_active_prompt_id: &str,
        expected_prompt: &PromptQueueItem,
        before_reserve: F,
    ) -> Result<u64, DaemonError>
    where
        F: FnOnce(),
    {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = owner.ensure_agent_state(session, agent_id);
        let active_prompt =
            state
                .active_prompt
                .as_ref()
                .ok_or_else(|| DaemonError::NoActivePrompt {
                    session_id: session.id().to_string(),
                })?;
        if active_prompt.id() != expected_active_prompt_id
            || active_prompt.status() != PromptStatus::Running
        {
            return Err(DaemonError::LocalTransport {
                operation: "steer remote queued prompt",
                message: "active prompt changed before queued steer reservation".to_string(),
            });
        }
        let queued_prompt = state
            .queued_prompts
            .iter_mut()
            .find(|prompt| prompt.id() == expected_prompt.id())
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "steer remote queued prompt",
                message: format!(
                    "queued prompt `{}` disappeared before steer reservation",
                    expected_prompt.id()
                ),
            })?;
        if &*queued_prompt != expected_prompt || queued_prompt.target_agent_id() != agent_id {
            return Err(DaemonError::LocalTransport {
                operation: "steer remote queued prompt",
                message: format!(
                    "queued prompt `{}` changed before steer reservation",
                    expected_prompt.id()
                ),
            });
        }

        // The reservation and every ordinary activation share this owner lock.
        // A completion cannot observe an unreserved clone and pop it in between.
        before_reserve();
        queued_prompt
            .reserve_remote_steer()
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "steer remote queued prompt",
                message: format!(
                    "queued prompt `{}` already has an in-flight remote steer",
                    expected_prompt.id()
                ),
            })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn activate_next_queued_prompt(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        expected_prompt_id: Option<&str>,
    ) -> Result<Option<PromptQueueItem>, DaemonError> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .expect("prompt state owner lock should not be poisoned");
        if owner.fenced_for_deletion.contains(agent_id) {
            return Ok(None);
        }
        let state = owner.ensure_agent_state(session, agent_id);
        if let Some(active_prompt) = state.active_prompt.as_ref() {
            return Err(DaemonError::LocalTransport {
                operation: "activate queued prompt",
                message: format!(
                    "cannot activate queued prompt for agent `{agent_id}` while active prompt `{}` is still running",
                    active_prompt.id()
                ),
            });
        }
        let Some(front) = state.queued_prompts.front() else {
            return Ok(None);
        };
        if front.remote_steer_reserved() {
            return Ok(None);
        }
        if let Some(expected_prompt_id) = expected_prompt_id {
            if front.id() != expected_prompt_id {
                return Err(DaemonError::LocalTransport {
                    operation: "activate expected queued prompt",
                    message: format!(
                        "expected queued prompt `{}` but prompt owner queue front was `{}`",
                        expected_prompt_id,
                        front.id()
                    ),
                });
            }
        }
        validate_prompt_target_agent("activate queued prompt", agent_id, front)?;
        let mut active = state
            .queued_prompts
            .pop_front()
            .expect("queue front checked above");
        active.set_status(PromptStatus::Running);
        state.set_active_prompt(Some(active.clone()));
        Ok(Some(active))
    }

    pub fn activate_next_queued_prompt_for_dispatch(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        expected_prompt_id: Option<&str>,
    ) -> Result<Option<PromptQueueItem>, DaemonError> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .expect("prompt state owner lock should not be poisoned");
        if owner.fenced_for_deletion.contains(agent_id)
            || owner.execution_transition_pending(&PromptStateKey::new(session.id(), agent_id))
            || owner.agent_profile_waiting_for_settlement(agent_id)
            || self.holds_ended_turn(session.id(), agent_id)
        {
            return Ok(None);
        }
        let state = owner.ensure_agent_state(session, agent_id);
        Self::activate_owned_queued_prompt(state, agent_id, expected_prompt_id)
    }

    /// Opportunistic queue dispatch claims only the head it observed, while idle.
    /// Preparation runs only for the eligible head, under this lock; it must
    /// not reenter the prompt owner. This keeps workspace claims with the winner.
    /// Preparation answers `false` to leave the head queued for whoever ends it.
    /// Another admission or completion may win between the caller's peek and
    /// this lock; that is deferred work, not a provider initialization failure.
    pub fn try_activate_next_queued_prompt_for_dispatch(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        expected_prompt_id: &str,
        prepare: impl FnOnce(&PromptQueueItem) -> Result<bool, DaemonError>,
    ) -> Result<Option<PromptQueueItem>, DaemonError> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .expect("prompt state owner lock should not be poisoned");
        if owner.fenced_for_deletion.contains(agent_id)
            || owner.execution_transition_pending(&PromptStateKey::new(session.id(), agent_id))
            || owner.agent_profile_waiting_for_settlement(agent_id)
            || self.holds_ended_turn(session.id(), agent_id)
        {
            return Ok(None);
        }
        let state = owner.ensure_agent_state(session, agent_id);
        if state.active_prompt.is_some()
            || state.queued_prompts.front().is_none_or(|front| {
                front.id() != expected_prompt_id
                    || front.remote_steer_reserved()
                    || !state.sudo_admits(front.id())
            })
        {
            return Ok(None);
        }
        let front = state
            .queued_prompts
            .front()
            .expect("eligible head checked above");
        validate_prompt_target_agent("activate queued prompt", agent_id, front)?;
        if !prepare(front)? {
            return Ok(None);
        }
        Self::activate_owned_queued_prompt(state, agent_id, Some(expected_prompt_id))
    }

    fn activate_owned_queued_prompt(
        state: &mut OwnedAgentPromptState,
        agent_id: &str,
        expected_prompt_id: Option<&str>,
    ) -> Result<Option<PromptQueueItem>, DaemonError> {
        if let Some(active_prompt) = state.active_prompt.as_ref() {
            return Err(DaemonError::LocalTransport {
                operation: "activate queued prompt",
                message: format!(
                    "cannot activate queued prompt for agent `{agent_id}` while active prompt `{}` is still running",
                    active_prompt.id()
                ),
            });
        }
        let Some(front) = state.queued_prompts.front() else {
            return Ok(None);
        };
        if front.notification_expired(crate::session::unix_epoch_ms()) {
            return Err(DaemonError::LocalTransport {
                operation: "activate queued prompt",
                message: "notification expired before delivery".into(),
            });
        }
        if front.remote_steer_reserved() || !state.sudo_admits(front.id()) {
            return Ok(None);
        }
        if let Some(expected_prompt_id) = expected_prompt_id {
            if front.id() != expected_prompt_id {
                return Err(DaemonError::LocalTransport {
                    operation: "activate expected queued prompt",
                    message: format!(
                        "expected queued prompt `{}` but prompt owner queue front was `{}`",
                        expected_prompt_id,
                        front.id()
                    ),
                });
            }
        }
        validate_prompt_target_agent("activate queued prompt", agent_id, front)?;
        let queued_id = front.id().to_string();
        let mut active = state
            .queued_prompts
            .pop_front()
            .expect("queue front checked above")
            .with_id(queued_id);
        active.set_status(PromptStatus::Dispatching);
        state.set_active_prompt(Some(active.clone()));
        state.bind_sudo_work();
        Ok(Some(active))
    }

    /// Makes `prompt`, the provider's own turn on `provider_run_id`, the agent's running turn
    /// only while the agent has no prompt at all, active or queued: it never displaces or
    /// overtakes a kernel prompt. Otherwise the turn is recorded as pending, and adopted once the
    /// agent's prompts have left (see `provider_turn_pending`).
    ///
    /// `binding` applies only to a turn reported for the first time: a pending turn keeps the
    /// binding it was recorded with. A held binding runs the turn under the held task's prompt id;
    /// a fresh one under `fresh_prompt`.
    pub fn adopt_provider_turn(
        &self,
        session: &RuntimeSession,
        fresh_prompt: PromptQueueItem,
        provider_run_id: &str,
        binding: OwnTurnBinding,
    ) -> ProviderTurnAdoption {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .expect("prompt state owner lock should not be poisoned");
        if owner
            .fenced_for_deletion
            .contains(fresh_prompt.target_agent_id())
        {
            return ProviderTurnAdoption::Pending { newly: false };
        }
        let state = owner.ensure_agent_state(session, fresh_prompt.target_agent_id());
        let (newly, binding, output) = match &state.provider_turn {
            ProviderOwnTurn::Pending(pending) if pending.provider_run_id == provider_run_id => {
                (false, pending.binding.clone(), pending.output.clone())
            }
            _ => (true, binding, PendingTurnOutput::BehindPrompt),
        };
        if state.active_prompt.is_some()
            || !state.queued_prompts.is_empty()
            || matches!(output, PendingTurnOutput::Folded { .. })
        {
            state.provider_turn = ProviderOwnTurn::Pending(PendingOwnTurn {
                provider_run_id: provider_run_id.to_string(),
                binding,
                output,
            });
            return ProviderTurnAdoption::Pending { newly };
        }
        let mut prompt = match &binding {
            OwnTurnBinding::Held { prompt_id } => fresh_prompt.with_id(prompt_id.clone()),
            OwnTurnBinding::Fresh => fresh_prompt,
        };
        prompt.set_status(PromptStatus::Running);
        state.provider_turn = ProviderOwnTurn::Adopted {
            provider_run_id: provider_run_id.to_string(),
            prompt_id: prompt.id().to_string(),
        };
        state.set_active_prompt(Some(prompt.clone()));
        ProviderTurnAdoption::Adopted {
            prompt: Box::new(prompt),
            binding,
            segment_open: matches!(output, PendingTurnOutput::HeldSegment),
        }
    }

    /// One step: a pending turn bound to a held task on `provider_run_id` whose output still
    /// follows the prompt it waits behind now records it under the held prompt. Returns that
    /// prompt, whose resumed boundary the caller appends before the output; `None` when the
    /// turn is not pending, not held, or its segment is already open.
    pub fn open_pending_held_segment(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        provider_run_id: &str,
    ) -> Option<String> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .expect("prompt state owner lock should not be poisoned");
        let state = owner
            .states
            .get_mut(&PromptStateKey::new(session.id(), agent_id))?;
        let ProviderOwnTurn::Pending(pending) = &mut state.provider_turn else {
            return None;
        };
        let OwnTurnBinding::Held { prompt_id } = &pending.binding else {
            return None;
        };
        if pending.provider_run_id != provider_run_id {
            return None;
        }
        match &mut pending.output {
            PendingTurnOutput::BehindPrompt => pending.output = PendingTurnOutput::HeldSegment,
            PendingTurnOutput::Folded { output, .. }
                if *output == FoldedTurnOutput::BeforeHeldSegment =>
            {
                *output = FoldedTurnOutput::BeforeSteeringBoundary;
            }
            _ => return None,
        }
        Some(prompt_id.clone())
    }

    /// The delivery receipt records a fold once; only output processing writes its boundaries.
    pub fn fold_pending_held_turn(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        provider_run_id: &str,
        prompt: &PromptQueueItem,
    ) {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .expect("prompt state owner lock should not be poisoned");
        let Some(state) = owner
            .states
            .get_mut(&PromptStateKey::new(session.id(), agent_id))
        else {
            return;
        };
        if !state
            .active_prompt
            .as_ref()
            .is_some_and(|p| p.id() == prompt.id())
        {
            return;
        }
        let ProviderOwnTurn::Pending(pending) = &mut state.provider_turn else {
            return;
        };
        if pending.provider_run_id != provider_run_id
            || !matches!(pending.binding, OwnTurnBinding::Held { .. })
        {
            return;
        }
        let output = match pending.output {
            PendingTurnOutput::BehindPrompt => FoldedTurnOutput::BeforeHeldSegment,
            PendingTurnOutput::HeldSegment => FoldedTurnOutput::BeforeSteeringBoundary,
            PendingTurnOutput::Folded { .. } => return,
        };
        pending.output = PendingTurnOutput::Folded {
            into: Box::new(prompt.clone()),
            output,
        };
    }

    /// Take the boundary once, after the held segment is open and before that batch's chunks.
    pub fn take_folded_held_boundary(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        provider_run_id: &str,
    ) -> Option<(String, Box<PromptQueueItem>)> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .expect("prompt state owner lock should not be poisoned");
        let state = owner
            .states
            .get_mut(&PromptStateKey::new(session.id(), agent_id))?;
        let ProviderOwnTurn::Pending(pending) = &mut state.provider_turn else {
            return None;
        };
        if pending.provider_run_id != provider_run_id {
            return None;
        }
        let OwnTurnBinding::Held { prompt_id } = &pending.binding else {
            return None;
        };
        let PendingTurnOutput::Folded { into, output } = &mut pending.output else {
            return None;
        };
        if *output != FoldedTurnOutput::BeforeSteeringBoundary {
            return None;
        }
        *output = FoldedTurnOutput::SteeringBoundary;
        Some((prompt_id.clone(), into.clone()))
    }

    /// Whether a turn on `provider_run_id` bound to the held `prompt_id` waits for adoption.
    pub fn provider_turn_pending_for_held(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: &str,
        prompt_id: &str,
    ) -> bool {
        let owner = crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .expect("prompt state owner lock should not be poisoned");
        owner
            .states
            .get(&PromptStateKey::new(session_id, agent_id))
            .is_some_and(|state| match &state.provider_turn {
                ProviderOwnTurn::Pending(pending) => {
                    pending.provider_run_id == provider_run_id
                        && matches!(&pending.binding, OwnTurnBinding::Held { prompt_id: held } if held == prompt_id)
                }
                _ => false,
            })
    }

    /// The active prompt when it belongs to this run's adopted provider turn.
    pub fn adopted_provider_turn(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        run_id: &str,
    ) -> Option<PromptQueueItem> {
        let owner = crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .expect("prompt state owner lock should not be poisoned");
        let state = owner
            .states
            .get(&PromptStateKey::new(session.id(), agent_id))?;
        let ProviderOwnTurn::Adopted {
            provider_run_id,
            prompt_id,
        } = &state.provider_turn
        else {
            return None;
        };
        let active = state.active_prompt.as_ref()?;
        (provider_run_id == run_id && active.id() == prompt_id).then(|| active.clone())
    }

    /// Whether a turn the provider started on `provider_run_id` waits for adoption.
    pub fn provider_turn_pending(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        provider_run_id: &str,
    ) -> bool {
        let owner = crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .expect("prompt state owner lock should not be poisoned");
        owner
            .states
            .get(&PromptStateKey::new(session.id(), agent_id))
            .is_some_and(|state| {
                matches!(&state.provider_turn, ProviderOwnTurn::Pending(pending) if pending.provider_run_id == provider_run_id)
            })
    }

    /// The provider is no longer running a turn of its own. Returns a turn that ended while it
    /// still waited for adoption.
    pub fn end_provider_turn(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        provider_run_id: &str,
    ) -> Option<PendingOwnTurn> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .expect("prompt state owner lock should not be poisoned");
        let state = owner
            .states
            .get_mut(&PromptStateKey::new(session.id(), agent_id))?;
        let same_run = match &state.provider_turn {
            ProviderOwnTurn::Pending(pending) => pending.provider_run_id == provider_run_id,
            ProviderOwnTurn::Adopted {
                provider_run_id: run,
                ..
            } => run == provider_run_id,
            ProviderOwnTurn::None => false,
        };
        if !same_run {
            return None;
        }
        match std::mem::take(&mut state.provider_turn) {
            ProviderOwnTurn::Pending(pending) => Some(pending),
            ProviderOwnTurn::None | ProviderOwnTurn::Adopted { .. } => None,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn activate_prompt(
        &self,
        session: &RuntimeSession,
        mut prompt: PromptQueueItem,
    ) -> Result<PromptQueueItem, DaemonError> {
        let agent_id = prompt.target_agent_id().to_string();
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .expect("prompt state owner lock should not be poisoned");
        if owner.fenced_for_deletion.contains(&agent_id) {
            return Err(agent_being_deleted_error("activate prompt", &agent_id));
        }
        let state = owner.ensure_agent_state(session, &agent_id);
        if let Some(active_prompt) = state.active_prompt.as_ref() {
            if active_prompt.id() != prompt.id() {
                return Err(DaemonError::LocalTransport {
                    operation: "activate prompt",
                    message: format!(
                        "cannot activate prompt `{}` for agent `{agent_id}` while active prompt `{}` is still running",
                        prompt.id(),
                        active_prompt.id()
                    ),
                });
            }
        }
        state
            .queued_prompts
            .retain(|queued| queued.id() != prompt.id());
        prompt.set_status(PromptStatus::Running);
        state.set_active_prompt(Some(prompt.clone()));
        Ok(prompt)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn sync_external_active_prompt(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        active_prompt: Option<PromptQueueItem>,
    ) -> bool {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .expect("prompt state owner lock should not be poisoned");
        if owner.fenced_for_deletion.contains(agent_id) {
            return false;
        }
        let state = owner.ensure_agent_state(session, agent_id);
        match active_prompt {
            Some(mut prompt) => {
                if prompt.target_agent_id() != agent_id {
                    crate::logging::warn_with_fields(
                        "daemon.prompt_state",
                        "ignored external active prompt with mismatched target agent",
                        serde_json::json!({
                            "session_id": session.id(),
                            "agent_id": agent_id,
                            "prompt_id": prompt.id(),
                            "prompt_target_agent_id": prompt.target_agent_id(),
                        }),
                    );
                    return false;
                }
                if state
                    .active_prompt
                    .as_ref()
                    .is_some_and(|active| active.is_chariox_owned())
                {
                    return false;
                }
                prompt.set_status(PromptStatus::Running);
                if state.active_prompt.as_ref() == Some(&prompt) {
                    return false;
                }
                state.set_active_prompt(Some(prompt));
                true
            }
            None => {
                if state
                    .active_prompt
                    .as_ref()
                    .is_some_and(|active| active.is_external())
                {
                    state.set_active_prompt(None);
                    drop(owner);
                    self.notify_prompt_cleared();
                    return true;
                }
                false
            }
        }
    }

    /// Returns the removed prompts: none of them reached a provider.
    pub fn remove_queued_prompts_by_workflow_run(
        &self,
        session: &RuntimeSession,
        workflow_run_id: &str,
    ) -> Vec<PromptQueueItem> {
        self.take_queued_prompts_matching(session, |prompt| {
            prompt.workflow_run_id() == Some(workflow_run_id)
        })
    }

    pub fn remove_queued_prompts_for_agent(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
    ) -> usize {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .expect("prompt state owner lock should not be poisoned");
        let state = owner.ensure_agent_state(session, agent_id);
        let removed = state.queued_prompts.len();
        state.queued_prompts.clear();
        drop(owner);
        if removed > 0 {
            self.notify_prompt_cleared();
        }
        removed
    }

    pub fn remove_queued_metaagent_event_prompts_for_agent(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        source_attachment_id: &str,
    ) -> usize {
        self.remove_queued_prompts_matching(session, |prompt| {
            prompt.target_agent_id() == agent_id
                && prompt.source_attachment_id() == source_attachment_id
                && prompt.prompt().trim()
                    == crate::scheduler::prompt_injection::METAAGENT_EVENT_VISIBLE_PROMPT
        })
    }

    pub fn expire_queued_notifications(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        now: u64,
    ) -> usize {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = owner.ensure_agent_state(session, agent_id);
        let before = state.queued_prompts.len();
        // Steer reservation and promotion use this same owner lock.
        state
            .queued_prompts
            .retain(|prompt| !prompt.notification_expired(now) || prompt.remote_steer_reserved());
        let removed = before - state.queued_prompts.len();
        drop(owner);
        if removed > 0 {
            self.notify_prompt_cleared();
        }
        removed
    }

    pub fn remove_queued_prompt(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        prompt_id: &str,
    ) -> Option<PromptQueueItem> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .expect("prompt state owner lock should not be poisoned");
        let state = owner.ensure_agent_state(session, agent_id);
        let index = state
            .queued_prompts
            .iter()
            .position(|prompt| prompt.id() == prompt_id)?;
        let removed = state.queued_prompts.remove(index);
        drop(owner);
        if removed.is_some() {
            self.notify_prompt_cleared();
        }
        removed
    }

    /// Puts back a prompt `remove_queued_prompt` took out, at its old place.
    pub fn restore_queued_prompt(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        position: usize,
        prompt: PromptQueueItem,
    ) {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .expect("prompt state owner lock should not be poisoned");
        let queue = &mut owner.ensure_agent_state(session, agent_id).queued_prompts;
        if prompt.launch_wait().is_some() {
            self.mark_provider_launch_waiters();
        }
        queue.insert(position.min(queue.len()), prompt);
    }

    /// The person or a guest writes into the agent's running turn: `Ok` names that turn (`None`: whichever runs),
    /// `Err` a waiting message sent into it, which counts for whoever wrote it.
    pub fn mark_turn_written_by(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        turn_or_waiting: Result<(crate::session::PromptWriter, Option<&str>), &str>,
        at_ms: u64,
    ) -> Option<WroteInTurn> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = owner.ensure_agent_state(session, agent_id);
        let (writer, turn) = match turn_or_waiting {
            Ok(written) => written,
            Err(waiting) => {
                let queued = state
                    .queued_prompts
                    .iter()
                    .find(|queued| queued.id() == waiting)?;
                (queued.writer()?, None)
            }
        };
        let active = state
            .active_prompt
            .as_mut()
            .filter(|active| turn.is_none_or(|turn| active.id() == turn))?;
        active.mark_written_by(writer, at_ms);
        Some(WroteInTurn {
            turn: active.id().to_owned(),
            writer,
            at_ms,
        })
    }

    /// The message did not reach that turn. The other messages keep their marks.
    pub fn take_back_written_by(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        wrote: &WroteInTurn,
    ) {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = owner.ensure_agent_state(session, agent_id);
        if let Some(active) = state
            .active_prompt
            .as_mut()
            .filter(|active| active.id() == wrote.turn)
        {
            active.take_back_written_by(wrote.writer, wrote.at_ms);
        }
    }

    pub fn mark_queued_prompt_edited_by_another(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        prompt_id: &str,
        guest_at_ms: Option<u64>,
    ) {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(queued) = owner
            .ensure_agent_state(session, agent_id)
            .queued_prompts
            .iter_mut()
            .find(|queued| queued.id() == prompt_id)
        {
            queued.mark_not_the_persons();
            if let Some(at_ms) = guest_at_ms {
                queued.mark_written_by(crate::session::PromptWriter::Guest, at_ms);
            }
        }
    }

    pub fn set_queued_prompt_local_steer_submitted(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        prompt_id: &str,
        submitted: bool,
    ) -> bool {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .expect("prompt state owner lock should not be poisoned");
        let state = owner.ensure_agent_state(session, agent_id);
        let Some(queued) = state
            .queued_prompts
            .iter_mut()
            .find(|queued| queued.id() == prompt_id)
        else {
            return false;
        };
        queued.set_local_steer_submitted(submitted);
        true
    }

    /// Joins a queue-mode occurrence to the agent's waiting notification prompt, under the queue lock, so several occurrences cost one
    /// turn. Only a prompt that is still waiting joins: never the running prompt, a
    /// prompt being steered, or a person's or agent's prompt. Returns the prompt and
    /// whether it changed; an occurrence it already carries leaves it as it is.
    pub fn join_queued_notification(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        notification: crate::session::QueuedNotification,
        deadline_ms: u64,
        render: impl FnOnce(&[crate::session::QueuedNotification]) -> String,
    ) -> Option<(PromptQueueItem, bool)> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .expect("prompt state owner lock should not be poisoned");
        let state = owner.ensure_agent_state(session, agent_id);
        let queued = state.queued_prompts.iter_mut().find(|queued| {
            queued.prompt_origin() == crate::session::PromptOrigin::Notification
                && queued.status() == PromptStatus::Queued
                && queued
                    .queued_notifications()
                    .first()
                    .is_some_and(|lead| lead.batch_instruction.is_some())
                // A person's edit of its text stays as written: a later occurrence queues its own turn.
                && !queued.queued_text_edited()
                && !queued.remote_steer_reserved()
                && !queued.local_steer_submitted()
        })?;
        if queued
            .queued_notifications()
            .iter()
            .any(|carried| carried.sequence == notification.sequence)
        {
            return Some((queued.clone(), false));
        }
        let mut notifications = queued.queued_notifications().to_vec();
        notifications.push(notification.clone());
        let text = render(&notifications);
        queued.join_queued_notification(notification, deadline_ms, text);
        Some((queued.clone(), true))
    }

    pub fn state_parts(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
    ) -> (Option<PromptQueueItem>, VecDeque<PromptQueueItem>) {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .expect("prompt state owner lock should not be poisoned");
        let state = owner.ensure_agent_state(session, agent_id);
        (state.active_prompt.clone(), state.queued_prompts.clone())
    }

    pub fn project_into_session(&self, session: &mut RuntimeSession) {
        let (projected_states, read) = {
            let owner =
                crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                    .expect("prompt state owner lock should not be poisoned");
            // Numbered under the lock the states are read under: the numbers follow the reads.
            let read = crate::session::next_read_order();
            let states = owner
                .agent_ids_for_session(session)
                .into_iter()
                .map(|agent_id| {
                    let state = owner
                        .states
                        .get(&PromptStateKey::new(session.id(), &agent_id))
                        .cloned()
                        .unwrap_or_default();
                    (agent_id, state.active_prompt, state.queued_prompts)
                })
                .collect::<Vec<_>>();
            (states, read)
        };
        for (agent_id, active_prompt, queued_prompts) in projected_states {
            session.mirror_agent_prompt_state(&agent_id, active_prompt, queued_prompts);
        }
        session.set_turn_state_read(read);
    }

    pub fn restore_session_state(&self, session: &RuntimeSession) {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .expect("prompt state owner lock should not be poisoned");
        let restored_agent_ids = session
            .prompt_states()
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        let mut cleared = false;
        owner.states.retain(|key, state| {
            if key.session_id != session.id() || restored_agent_ids.contains(&key.agent_id) {
                return true;
            }
            if state.active_prompt.is_some() || !state.queued_prompts.is_empty() {
                cleared = true;
            }
            // Keep only an idle agent's sudo hold; the mirror has no prompts.
            state.sudo_entry_id = None;
            state.sudo_process_cutoff = None;
            state.active_prompt = None;
            state.queued_prompts.clear();
            state.sudo_work.is_some()
        });
        for agent_id in session.prompt_states().keys() {
            let mut restored = OwnedAgentPromptState::from_session(session, agent_id);
            if restored
                .queued_prompts
                .iter()
                .any(|prompt| prompt.launch_wait().is_some())
            {
                self.mark_provider_launch_waiters();
            }
            // A live sudo hold is kernel memory, not mirror state: keep the fence.
            if let Some(previous) = owner
                .states
                .get(&PromptStateKey::new(session.id(), agent_id))
            {
                restored.sudo_work = previous.sudo_work.clone();
                if previous.active_prompt.as_ref().map(PromptQueueItem::id)
                    == restored.active_prompt.as_ref().map(PromptQueueItem::id)
                {
                    restored.sudo_entry_id = previous.sudo_entry_id.clone();
                    restored.sudo_process_cutoff = previous.sudo_process_cutoff;
                }
            }
            if restored.active_prompt.is_none()
                && restored.queued_prompts.is_empty()
                && restored.sudo_work.is_none()
            {
                if owner
                    .states
                    .remove(&PromptStateKey::new(session.id(), agent_id))
                    .is_some_and(|prev| {
                        prev.active_prompt.is_some() || !prev.queued_prompts.is_empty()
                    })
                {
                    cleared = true;
                }
            } else {
                if owner
                    .states
                    .get(&PromptStateKey::new(session.id(), agent_id))
                    .is_some_and(|prev| {
                        (prev.active_prompt.is_some() && restored.active_prompt.is_none())
                            || prev.queued_prompts.len() > restored.queued_prompts.len()
                    })
                {
                    cleared = true;
                }
                owner
                    .states
                    .insert(PromptStateKey::new(session.id(), agent_id), restored);
            }
        }
        drop(owner);
        if cleared {
            self.notify_prompt_cleared();
        }
    }

    pub fn remove_session(&self, session_id: &str) {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .expect("prompt state owner lock should not be poisoned");
        owner.states.retain(|key, _| key.session_id != session_id);
        self.ended_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|key, _| key.session_id != session_id);
    }

    pub fn remove_agent(&self, session_id: &str, agent_id: &str) {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .expect("prompt state owner lock should not be poisoned");
        let key = PromptStateKey::new(session_id, agent_id);
        owner.states.remove(&key);
        self.ended_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&key);
    }

    pub fn is_fenced_for_deletion(&self, agent_id: &str) -> bool {
        let owner = crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        owner.fenced_for_deletion.contains(agent_id)
    }

    pub fn unfence_for_deletion<'a>(&self, agent_ids: impl IntoIterator<Item = &'a str>) {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        for agent_id in agent_ids {
            owner.fenced_for_deletion.remove(agent_id);
        }
    }

    pub fn while_agent_not_fenced<R>(
        &self,
        agent_id: &str,
        operation: &'static str,
        action: impl FnOnce() -> Result<R, DaemonError>,
    ) -> Result<R, DaemonError> {
        let owner = crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if owner.fenced_for_deletion.contains(agent_id) {
            return Err(agent_being_deleted_error(operation, agent_id));
        }
        action()
    }

    /// Evaluates a deletion plan and atomically fences the selected agent IDs
    /// under one `prompt_state_owner` critical section so no prompt, turn
    /// adoption, or message can be admitted to any selected agent afterward.
    pub fn plan_and_fence_deletion<R>(
        &self,
        plan: impl FnOnce(&mut DeletionFenceView<'_>) -> Result<(R, Vec<String>), DaemonError>,
    ) -> Result<R, DaemonError> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut view = DeletionFenceView {
            owner: &mut owner,
            ended_turns: &self.ended_turns,
        };
        let (result, to_fence) = plan(&mut view)?;
        for agent_id in to_fence {
            owner.fenced_for_deletion.insert(agent_id);
        }
        Ok(result)
    }

    fn remove_queued_prompts_matching(
        &self,
        session: &RuntimeSession,
        should_remove: impl FnMut(&PromptQueueItem) -> bool,
    ) -> usize {
        self.take_queued_prompts_matching(session, should_remove)
            .len()
    }

    fn take_queued_prompts_matching(
        &self,
        session: &RuntimeSession,
        mut should_remove: impl FnMut(&PromptQueueItem) -> bool,
    ) -> Vec<PromptQueueItem> {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .expect("prompt state owner lock should not be poisoned");
        let mut agent_ids = session
            .agents()
            .iter()
            .map(|agent| agent.id().to_string())
            .collect::<Vec<_>>();
        agent_ids.extend(session.prompt_states().keys().cloned());
        agent_ids.extend(
            owner
                .states
                .keys()
                .filter(|key| key.session_id == session.id())
                .map(|key| key.agent_id.clone()),
        );
        agent_ids.sort();
        agent_ids.dedup();

        let mut removed = Vec::new();
        for agent_id in agent_ids {
            let state = owner.ensure_agent_state(session, &agent_id);
            for prompt in std::mem::take(&mut state.queued_prompts) {
                if should_remove(&prompt) {
                    removed.push(prompt);
                } else {
                    state.queued_prompts.push_back(prompt);
                }
            }
        }
        drop(owner);
        if !removed.is_empty() {
            self.notify_prompt_cleared();
        }
        removed
    }
}

fn validate_prompt_target_agent(
    operation: &'static str,
    agent_id: &str,
    prompt: &PromptQueueItem,
) -> Result<(), DaemonError> {
    if prompt.target_agent_id() == agent_id {
        return Ok(());
    }
    Err(DaemonError::LocalTransport {
        operation,
        message: format!(
            "prompt `{}` targets agent `{}` but is stored under agent `{agent_id}`",
            prompt.id(),
            prompt.target_agent_id()
        ),
    })
}

impl PromptStateOwnerState {
    fn submission_for_durable_operation(
        &self,
        session_id: &str,
        operation_id: &str,
        fingerprint: &str,
        requested: &PromptQueueItem,
    ) -> Result<Option<PromptSubmissionOutcome>, DaemonError> {
        let prompt = self
            .states
            .iter()
            .filter(|(key, _)| key.session_id == session_id)
            .flat_map(|(_, state)| {
                state
                    .active_prompt
                    .iter()
                    .chain(state.queued_prompts.iter())
            })
            .find(|prompt| {
                prompt.durable_operation_id() == Some(operation_id)
                    && (!operation_id.starts_with(
                        crate::durable_state::workflow_dispatch_intents::OPERATION_PREFIX,
                    ) || (prompt.workflow_run_id() == requested.workflow_run_id()
                        && prompt.workflow_node_run_id() == requested.workflow_node_run_id()
                        && prompt.target_agent_id() == requested.target_agent_id()))
            });
        let Some(prompt) = prompt else {
            return Ok(None);
        };
        if prompt.durable_operation_fingerprint() != Some(fingerprint) {
            return Err(DaemonError::LocalTransport {
                operation: "replay durable prompt submission",
                message: format!(
                    "operation id `{operation_id}` was already used for a different prompt request"
                ),
            });
        }
        let initially_queued = prompt.durable_initially_queued().unwrap_or_else(|| {
            prompt.status() == PromptStatus::Queued || prompt.pending_prompt_id().is_some()
        });
        Ok(Some(if initially_queued {
            PromptSubmissionOutcome::Queued {
                prompt: prompt.clone(),
            }
        } else {
            PromptSubmissionOutcome::Started {
                prompt: prompt.clone(),
            }
        }))
    }

    fn session_has_active_prompt(&self, session: &RuntimeSession) -> bool {
        self.agent_ids_for_session(session)
            .into_iter()
            .any(|agent_id| {
                self.states
                    .get(&PromptStateKey::new(session.id(), &agent_id))
                    .and_then(|state| state.active_prompt.as_ref())
                    .is_some()
            })
    }

    fn agent_ids_for_session(&self, session: &RuntimeSession) -> Vec<String> {
        let mut agent_ids = session
            .agents()
            .iter()
            .map(|agent| agent.id().to_string())
            .collect::<Vec<_>>();
        agent_ids.extend(session.prompt_states().keys().cloned());
        agent_ids.extend(
            self.states
                .keys()
                .filter(|key| key.session_id == session.id())
                .map(|key| key.agent_id.clone()),
        );
        agent_ids.sort();
        agent_ids.dedup();
        agent_ids
    }

    fn next_pending_prompt_id(&self) -> String {
        // These identities survive promotion and persistence; independent
        // owners and restarts must not reuse a time/counter-derived value.
        format!("pending-prompt-{:032x}", rand::random::<u128>())
    }

    fn ensure_agent_state(
        &mut self,
        session: &RuntimeSession,
        agent_id: &str,
    ) -> &mut OwnedAgentPromptState {
        let key = PromptStateKey::new(session.id(), agent_id);
        self.states.entry(key).or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stale_failure_cannot_take_cancellation_or_its_queued_successor() {
        let owner = PromptStateOwner::default();
        let session = RuntimeSession::new(
            "failure-cancellation",
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "daemon",
        );
        let PromptSubmissionOutcome::Started { prompt } = owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new("first", "client", "agent", "first", PromptStatus::Queued),
                false,
            )
            .unwrap()
        else {
            panic!("the first prompt starts")
        };
        owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new("next", "client", "agent", "next", PromptStatus::Queued),
                false,
            )
            .unwrap();
        owner
            .begin_cancelling_active_prompt(&session, "agent")
            .unwrap();
        assert!(owner
            .fail_active_prompt_if_matches(&session, "agent", Some(prompt.id()))
            .is_none());
        assert_eq!(
            owner
                .active_prompt_for_agent(&session, "agent")
                .unwrap()
                .status(),
            PromptStatus::Cancelling
        );
        assert_eq!(owner.queued_prompt_count_for_agent(&session, "agent"), 1);
        assert_eq!(
            owner
                .complete_active_prompt_if_matches(&session, "agent", Some(prompt.id()))
                .unwrap()
                .id(),
            prompt.id(),
            "the existing completion owner keeps its completion behavior",
        );
        assert_eq!(owner.queued_prompt_count_for_agent(&session, "agent"), 1);
    }

    #[test]
    fn no_queue_admission_rejects_a_busy_target_without_mutation() {
        let owner = PromptStateOwner::default();
        let session = RuntimeSession::new(
            "session-direct-message",
            crate::session::ProjectId::test(),
            None,
            "workspace-direct-message",
            "worktree-direct-message",
            "machine-direct-message",
            "daemon-direct-message",
        );
        let active = PromptQueueItem::new(
            "active-prompt",
            "attachment-1",
            "agent-1",
            "active task",
            PromptStatus::Queued,
        );
        assert!(matches!(
            owner
                .submit_prepared_prompt(&session, active, false)
                .expect("first prompt should start"),
            PromptSubmissionOutcome::Started { .. }
        ));

        let message = PromptQueueItem::new(
            "agent-message",
            "attachment-2",
            "agent-1",
            "new information",
            PromptStatus::Queued,
        );
        assert!(owner
            .submit_prepared_prompt_with_queue_policy(&session, message, false, false)
            .is_err());
        assert_eq!(owner.queued_prompt_count_for_agent(&session, "agent-1"), 0);
        assert_eq!(
            owner
                .active_prompt_for_agent(&session, "agent-1")
                .expect("first prompt should remain active")
                .id(),
            "active-prompt"
        );
    }

    #[test]
    fn row2886_admit_requires_provider_run_only_when_starting_and_keeps_replay_idempotent() {
        let owner = PromptStateOwner::default();
        let session = RuntimeSession::new(
            "session-row2886",
            crate::session::ProjectId::test(),
            None,
            "workspace-row2886",
            "worktree-row2886",
            "machine-row2886",
            "daemon-row2886",
        );

        let idle_prompt = PromptQueueItem::new(
            "idle-without-run",
            "attachment-1",
            "target-agent",
            "hello",
            PromptStatus::Queued,
        );
        assert_eq!(
            owner
                .admit_prepared_prompt_with_queue_policy(
                    &session,
                    idle_prompt.clone(),
                    false,
                    true,
                    false
                )
                .unwrap(),
            PromptAdmissionOutcome::NeedsProviderRun
        );
        assert!(owner
            .active_prompt_for_agent(&session, "target-agent")
            .is_none());
        assert_eq!(
            owner.queued_prompt_count_for_agent(&session, "target-agent"),
            0
        );

        assert_eq!(
            owner
                .admit_prepared_prompt_with_queue_policy(&session, idle_prompt, false, false, false)
                .unwrap(),
            PromptAdmissionOutcome::NeedsProviderRun
        );
        assert!(owner
            .active_prompt_for_agent(&session, "target-agent")
            .is_none());

        let forced = PromptQueueItem::new(
            "forced-without-run",
            "attachment-1",
            "target-agent",
            "wait in queue",
            PromptStatus::Queued,
        );
        let PromptAdmissionOutcome::Queued {
            prompt: forced_queued,
        } = owner
            .admit_prepared_prompt_with_queue_policy(&session, forced, true, true, false)
            .unwrap()
        else {
            panic!("forced queue must queue even without a provider run");
        };
        assert!(owner
            .active_prompt_for_agent(&session, "target-agent")
            .is_none());
        assert_eq!(
            owner.queued_prompt_count_for_agent(&session, "target-agent"),
            1
        );
        assert!(owner
            .remove_queued_prompt(&session, "target-agent", forced_queued.id())
            .is_some());
        assert_eq!(
            owner.queued_prompt_count_for_agent(&session, "target-agent"),
            0
        );

        let active = PromptQueueItem::new(
            "active-durable",
            "attachment-1",
            "target-agent",
            "active work",
            PromptStatus::Queued,
        )
        .with_durable_operation("op-2886", "fp-2886");
        assert!(matches!(
            owner
                .admit_prepared_prompt_with_queue_policy(
                    &session,
                    active.clone(),
                    false,
                    true,
                    true
                )
                .unwrap(),
            PromptAdmissionOutcome::Started { .. }
        ));

        let concurrent = PromptQueueItem::new(
            "concurrent-no-run",
            "attachment-1",
            "target-agent",
            "while active",
            PromptStatus::Queued,
        );
        assert!(owner
            .admit_prepared_prompt_with_queue_policy(
                &session,
                concurrent.clone(),
                false,
                false,
                false
            )
            .is_err());
        assert_eq!(
            owner.queued_prompt_count_for_agent(&session, "target-agent"),
            0
        );

        assert!(matches!(
            owner
                .admit_prepared_prompt_with_queue_policy(&session, active, false, true, false)
                .unwrap(),
            PromptAdmissionOutcome::Replayed(PromptSubmissionOutcome::Started { ref prompt })
                if prompt.id() == "active-durable"
        ));
        assert_eq!(
            owner
                .active_prompt_for_agent(&session, "target-agent")
                .unwrap()
                .id(),
            "active-durable"
        );

        assert!(matches!(
            owner
                .admit_prepared_prompt_with_queue_policy(&session, concurrent, false, true, false)
                .unwrap(),
            PromptAdmissionOutcome::Queued { .. }
        ));
        assert_eq!(
            owner.queued_prompt_count_for_agent(&session, "target-agent"),
            1
        );
    }

    #[test]
    fn r6_expiry_preserves_ordinary_prompts_and_reserved_notification_steers() {
        let owner = PromptStateOwner::default();
        let session = RuntimeSession::new(
            "session",
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "kernel",
        );
        let notification = |id| {
            PromptQueueItem::new(id, "attachment", "agent", id, PromptStatus::Queued)
                .with_notification_deadline(1)
        };
        let reserved = notification("reserved");
        let hold = reserved.reserve_remote_steer().unwrap();
        for prompt in [
            notification("expired"),
            reserved.clone(),
            PromptQueueItem::new(
                "ordinary",
                "attachment",
                "agent",
                "ordinary",
                PromptStatus::Queued,
            ),
        ] {
            owner
                .submit_prepared_prompt(&session, prompt, true)
                .unwrap();
        }
        assert_eq!(owner.expire_queued_notifications(&session, "agent", 2), 1);
        let (_, queue) = owner.state_parts(&session, "agent");
        assert_eq!(
            queue.iter().map(|p| p.prompt()).collect::<Vec<_>>(),
            vec!["reserved", "ordinary"]
        );
        assert!(reserved.release_remote_steer(hold));
        assert_eq!(owner.expire_queued_notifications(&session, "agent", 2), 1);
    }

    #[test]
    fn submit_prepared_prompt_rejects_queue_overflow() {
        let owner = PromptStateOwner::default();
        let session = RuntimeSession::new(
            "session-1",
            crate::session::ProjectId::test(),
            None,
            "workspace-1",
            "worktree-1",
            "machine-1",
            "daemon-1",
        );

        for index in 0..PROMPT_QUEUE_LIMIT {
            let outcome = owner
                .submit_prepared_prompt(
                    &session,
                    PromptQueueItem::new(
                        format!("prompt-{index}"),
                        "attachment-1",
                        "agent-1",
                        "queued",
                        PromptStatus::Queued,
                    ),
                    true,
                )
                .expect("prompt should fit while under queue limit");
            assert!(matches!(outcome, PromptSubmissionOutcome::Queued { .. }));
        }

        let error = owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    "prompt-overflow",
                    "attachment-1",
                    "agent-1",
                    "overflow",
                    PromptStatus::Queued,
                ),
                true,
            )
            .expect_err("queue limit should reject overflow prompt");

        assert!(error.to_string().contains("agent prompt queue overloaded"));
        assert_eq!(
            owner.queued_prompt_count_for_agent(&session, "agent-1"),
            PROMPT_QUEUE_LIMIT
        );
    }

    /// Row 664: a tool-refresh continuation is the next turn of a task the agent already took
    /// on. A full queue still takes it; a new request is still refused.
    #[test]
    fn row664_a_full_queue_still_takes_a_catalog_continuation() {
        let owner = PromptStateOwner::default();
        let session = RuntimeSession::new(
            "session-1",
            crate::session::ProjectId::test(),
            None,
            "workspace-1",
            "worktree-1",
            "machine-1",
            "daemon-1",
        );
        for index in 0..PROMPT_QUEUE_LIMIT {
            owner
                .submit_prepared_prompt(
                    &session,
                    PromptQueueItem::new(
                        format!("prompt-{index}"),
                        "attachment-1",
                        "agent-1",
                        "queued",
                        PromptStatus::Queued,
                    ),
                    true,
                )
                .expect("prompt should fit while under queue limit");
        }
        let continuation = PromptQueueItem::new(
            "task-catalog:prompt-loader",
            "attachment-1",
            "agent-1",
            "open example.com in my browser",
            PromptStatus::Queued,
        )
        .with_durable_operation("task-catalog:prompt-loader", "task:prompt-loader:2");
        let outcome = owner
            .submit_prepared_prompt(&session, continuation, true)
            .expect("the continuation takes its place");
        assert!(matches!(outcome, PromptSubmissionOutcome::Queued { .. }));
        let error = owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    "prompt-overflow",
                    "attachment-1",
                    "agent-1",
                    "overflow",
                    PromptStatus::Queued,
                ),
                true,
            )
            .expect_err("a new request is still refused");
        assert!(error.to_string().contains("agent prompt queue overloaded"));
    }

    #[test]
    fn durable_submission_replay_does_not_duplicate_active_or_queued_prompts() {
        let owner = PromptStateOwner::default();
        let session = RuntimeSession::new(
            "session-durable",
            crate::session::ProjectId::test(),
            None,
            "workspace-1",
            "worktree-1",
            "machine-1",
            "daemon-1",
        );
        let first = PromptQueueItem::new(
            "prompt-active",
            "attachment-1",
            "agent-1",
            "active",
            PromptStatus::Queued,
        );
        owner
            .submit_prepared_prompt(&session, first, false)
            .expect("active prompt should submit");
        let durable = PromptQueueItem::new(
            "prompt-durable-draft",
            "attachment-1",
            "agent-1",
            "queued once",
            PromptStatus::Queued,
        )
        .with_durable_operation("command-1", "fingerprint-1");
        let queued = owner
            .submit_prepared_prompt(&session, durable.clone(), false)
            .expect("durable prompt should queue");
        let replayed = owner
            .submit_prepared_prompt(&session, durable, false)
            .expect("durable prompt should replay");

        let queued_id = match queued {
            PromptSubmissionOutcome::Queued { prompt } => prompt.id().to_string(),
            other => panic!("expected queued prompt, got {other:?}"),
        };
        match replayed {
            PromptSubmissionOutcome::Queued { prompt } => assert_eq!(prompt.id(), queued_id),
            other => panic!("expected replayed queued prompt, got {other:?}"),
        }
        assert_eq!(owner.queued_prompt_count_for_agent(&session, "agent-1"), 1);

        let conflict = PromptQueueItem::new(
            "prompt-conflict",
            "attachment-1",
            "agent-1",
            "different",
            PromptStatus::Queued,
        )
        .with_durable_operation("command-1", "fingerprint-2");
        assert!(owner
            .submit_prepared_prompt(&session, conflict, false)
            .expect_err("fingerprint drift should conflict")
            .to_string()
            .contains("already used for a different prompt request"));
    }

    #[test]
    fn active_prompt_delivery_phase_tracks_matching_provider_acknowledgement() {
        let owner = PromptStateOwner::default();
        let session = RuntimeSession::new(
            "session-delivery",
            crate::session::ProjectId::test(),
            None,
            "workspace-1",
            "worktree-1",
            "machine-1",
            "daemon-1",
        );
        let prompt = PromptQueueItem::new(
            "prompt-delivery",
            "attachment-1",
            "agent-1",
            "deliver once",
            PromptStatus::Queued,
        )
        .with_durable_operation("command-delivery", "fingerprint-delivery");
        let PromptSubmissionOutcome::Started { prompt } = owner
            .submit_prepared_prompt(&session, prompt, false)
            .expect("prompt should start")
        else {
            panic!("prompt should be active");
        };
        assert_eq!(
            prompt.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Accepted)
        );

        let dispatching = owner
            .mark_active_prompt_delivery(
                &session,
                "agent-1",
                prompt.id(),
                crate::session::DurablePromptDeliveryPhase::Dispatching,
                Some("provider-run-1".to_string()),
                None,
            )
            .expect("dispatching phase should persist");
        assert_eq!(
            dispatching.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Dispatching)
        );
        assert_eq!(
            dispatching.durable_delivery_provider_run_id(),
            Some("provider-run-1")
        );

        let delivered = owner
            .mark_active_prompt_delivery(
                &session,
                "agent-1",
                prompt.id(),
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some("provider-run-1".to_string()),
                Some("provider-session-1".to_string()),
            )
            .expect("delivery acknowledgement should persist");
        assert_eq!(
            delivered.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Delivered)
        );
        assert_eq!(delivered.status(), PromptStatus::Running);
        assert_eq!(
            delivered.durable_delivery_provider_session_id(),
            Some("provider-session-1")
        );
        assert!(owner
            .mark_active_prompt_delivery(
                &session,
                "agent-1",
                "another-prompt",
                crate::session::DurablePromptDeliveryPhase::Delivered,
                None,
                None,
            )
            .is_err());
    }

    #[test]
    fn mp08_mp10_queue_promotion_preserves_identity_and_claim_fences() {
        let owner = PromptStateOwner::default();
        let session = RuntimeSession::new(
            "session-1",
            crate::session::ProjectId::test(),
            None,
            "workspace-1",
            "worktree-1",
            "machine-1",
            "daemon-1",
        );
        let mut queued_ids = Vec::new();
        for (id, text) in [
            ("active", "active"),
            ("first", "first"),
            ("second", "second"),
        ] {
            let outcome = owner
                .submit_prepared_prompt(
                    &session,
                    PromptQueueItem::new(id, "attachment-1", "agent-1", text, PromptStatus::Queued),
                    false,
                )
                .expect("normal prompt admission");
            if let PromptSubmissionOutcome::Queued { prompt } = outcome {
                queued_ids.push(prompt.id().to_string());
            }
        }
        assert_eq!(queued_ids.len(), 2);
        assert!(owner
            .try_activate_next_queued_prompt_for_dispatch(
                &session,
                "agent-1",
                &queued_ids[0],
                |_| Ok(true),
            )
            .expect("busy is ordinary contention")
            .is_none());
        owner
            .complete_active_prompt_only(&session, "agent-1")
            .expect("complete active turn");
        let first = owner
            .activate_next_queued_prompt_for_dispatch(&session, "agent-1", Some(&queued_ids[0]))
            .expect("another dispatcher claims the first head")
            .expect("first queued turn");
        assert_eq!(first.prompt(), "first");
        assert_eq!(
            first.id(),
            queued_ids[0],
            "promotion keeps the native display binding"
        );
        owner
            .complete_active_prompt_only(&session, "agent-1")
            .expect("complete rival turn");
        assert!(owner
            .try_activate_next_queued_prompt_for_dispatch(
                &session,
                "agent-1",
                &queued_ids[0],
                |_| Ok(true),
            )
            .expect("consumed head is ordinary contention")
            .is_none());
        assert_eq!(
            owner
                .peek_next_queued_prompt(&session, "agent-1")
                .unwrap()
                .id(),
            queued_ids[1]
        );
        let second = owner
            .try_activate_next_queued_prompt_for_dispatch(
                &session,
                "agent-1",
                &queued_ids[1],
                |_| Ok(true),
            )
            .expect("current idle head can progress")
            .expect("second queued turn");
        assert_eq!(second.prompt(), "second");
        assert_eq!(
            second.id(),
            queued_ids[1],
            "each queued turn retains its own identity"
        );
        assert!(owner.peek_next_queued_prompt(&session, "agent-1").is_none());
    }

    #[test]
    fn cancelling_accepted_prompt_cannot_transition_to_dispatching() {
        let owner = PromptStateOwner::default();
        let session = RuntimeSession::new(
            "session-cancel-before-dispatch",
            crate::session::ProjectId::test(),
            None,
            "workspace-1",
            "worktree-1",
            "machine-1",
            "daemon-1",
        );
        let PromptSubmissionOutcome::Started { prompt } = owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    "prompt-cancel-before-dispatch",
                    "attachment-1",
                    "agent-1",
                    "cancel before remote dispatch",
                    PromptStatus::Queued,
                ),
                false,
            )
            .expect("prompt should be admitted")
        else {
            panic!("prompt should start");
        };
        assert_eq!(
            prompt.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Accepted)
        );
        owner
            .begin_cancelling_active_prompt(&session, "agent-1")
            .expect("accepted prompt should enter cancellation");

        let error = owner
            .mark_active_prompt_delivery(
                &session,
                "agent-1",
                prompt.id(),
                crate::session::DurablePromptDeliveryPhase::Dispatching,
                None,
                None,
            )
            .expect_err("cancellation must win before the dispatching boundary");

        assert!(error.to_string().contains("cannot start remote dispatch"));
        let active = owner
            .active_prompt_for_agent(&session, "agent-1")
            .expect("same prompt should remain active for cancellation");
        assert_eq!(active.id(), prompt.id());
        assert_eq!(active.status(), PromptStatus::Cancelling);
        assert_eq!(
            active.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Accepted)
        );
    }

    #[test]
    fn cancelling_dispatching_prompt_keeps_receipt_identity() {
        let owner = PromptStateOwner::default();
        let session = RuntimeSession::new(
            "session-cancel-during-dispatch",
            crate::session::ProjectId::test(),
            None,
            "workspace-1",
            "worktree-1",
            "machine-1",
            "daemon-1",
        );
        let PromptSubmissionOutcome::Started { prompt } = owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    "prompt-cancel-during-dispatch",
                    "attachment-1",
                    "agent-1",
                    "cancel while remote dispatch is in flight",
                    PromptStatus::Queued,
                ),
                false,
            )
            .expect("prompt should be admitted")
        else {
            panic!("prompt should start");
        };
        owner
            .mark_active_prompt_delivery(
                &session,
                "agent-1",
                prompt.id(),
                crate::session::DurablePromptDeliveryPhase::Dispatching,
                Some("worker-run-1".to_string()),
                None,
            )
            .expect("dispatching phase should persist");
        owner
            .begin_cancelling_active_prompt(&session, "agent-1")
            .expect("dispatching prompt should enter cancellation");

        let active = owner
            .mark_active_prompt_delivery(
                &session,
                "agent-1",
                prompt.id(),
                crate::session::DurablePromptDeliveryPhase::Dispatching,
                None,
                None,
            )
            .expect("already-dispatching prompt must remain eligible for receipt reconciliation");

        assert_eq!(active.status(), PromptStatus::Cancelling);
        assert_eq!(
            active.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Dispatching)
        );
        assert_eq!(
            active.durable_delivery_provider_run_id(),
            Some("worker-run-1")
        );
    }

    #[test]
    fn activate_next_queued_prompt_rejects_when_active_prompt_exists() {
        let owner = PromptStateOwner::default();
        let session = RuntimeSession::new(
            "session-1",
            crate::session::ProjectId::test(),
            None,
            "workspace-1",
            "worktree-1",
            "machine-1",
            "daemon-1",
        );
        let started = owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    "prompt-active",
                    "attachment-1",
                    "agent-1",
                    "active",
                    PromptStatus::Queued,
                ),
                false,
            )
            .expect("first prompt should start");
        assert!(matches!(started, PromptSubmissionOutcome::Started { .. }));
        let queued = owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    "prompt-queued",
                    "attachment-1",
                    "agent-1",
                    "queued",
                    PromptStatus::Queued,
                ),
                false,
            )
            .expect("second prompt should queue");
        let queued_prompt_id = match queued {
            PromptSubmissionOutcome::Queued { prompt } => {
                assert!(prompt.id().starts_with("pending-prompt-"));
                assert_eq!(prompt.pending_prompt_id(), Some(prompt.id()));
                prompt.id().to_string()
            }
            PromptSubmissionOutcome::Started { .. } => panic!("second prompt should queue"),
        };

        let error = owner
            .activate_next_queued_prompt(&session, "agent-1", Some(&queued_prompt_id))
            .expect_err("queued prompt must not activate while active prompt is running");

        assert!(error.to_string().contains("cannot activate queued prompt"));
        assert_eq!(
            owner
                .active_prompt_for_agent_snapshot(&session, "agent-1")
                .as_ref()
                .map(|prompt| prompt.id()),
            Some("prompt-active")
        );
        assert_eq!(
            owner
                .peek_next_queued_prompt(&session, "agent-1")
                .as_ref()
                .map(|prompt| prompt.id()),
            Some(queued_prompt_id.as_str())
        );
    }

    #[test]
    fn queued_prompt_promotes_with_new_real_prompt_id() {
        let owner = PromptStateOwner::default();
        let session = RuntimeSession::new(
            "session-1",
            crate::session::ProjectId::test(),
            None,
            "workspace-1",
            "worktree-1",
            "machine-1",
            "daemon-1",
        );
        owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    "draft-active",
                    "attachment-1",
                    "agent-1",
                    "active",
                    PromptStatus::Queued,
                ),
                false,
            )
            .expect("first prompt should start");
        let pending_prompt_id = match owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    "draft-queued",
                    "attachment-1",
                    "agent-1",
                    "queued",
                    PromptStatus::Queued,
                ),
                false,
            )
            .expect("second prompt should queue")
        {
            PromptSubmissionOutcome::Queued { prompt } => {
                assert!(prompt.id().starts_with("pending-prompt-"));
                assert_eq!(prompt.pending_prompt_id(), Some(prompt.id()));
                prompt.id().to_string()
            }
            PromptSubmissionOutcome::Started { .. } => panic!("second prompt should queue"),
        };

        let completed = owner
            .complete_active_prompt_only(&session, "agent-1")
            .expect("active prompt should complete");
        assert_eq!(completed.id(), "draft-active");

        let started = owner
            .activate_next_queued_prompt_for_dispatch(&session, "agent-1", Some(&pending_prompt_id))
            .expect("queued prompt should activate")
            .expect("queued prompt should exist");

        assert_eq!(started.id(), pending_prompt_id);
        assert_eq!(started.pending_prompt_id(), None);
        assert_eq!(started.prompt(), "queued");
        assert_eq!(started.status(), PromptStatus::Dispatching);
        assert!(owner.peek_next_queued_prompt(&session, "agent-1").is_none());

        let running = owner
            .mark_active_prompt_running(&session, "agent-1")
            .expect("dispatching prompt should become running");
        assert_eq!(running.id(), pending_prompt_id);
        assert_eq!(running.status(), PromptStatus::Running);
    }

    #[test]
    fn remote_steer_reservation_and_completion_share_the_queue_owner_lock() {
        let owner = PromptStateOwner::default();
        let session = RuntimeSession::new(
            "session-remote-steer-reservation",
            crate::session::ProjectId::test(),
            None,
            "workspace-remote-steer-reservation",
            "worktree-remote-steer-reservation",
            "machine-1",
            "daemon-1",
        );
        owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    "prompt-active",
                    "attachment-1",
                    "agent-1",
                    "active",
                    PromptStatus::Queued,
                ),
                false,
            )
            .expect("first prompt should start");
        owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    "prompt-queued",
                    "attachment-1",
                    "agent-1",
                    "queued",
                    PromptStatus::Queued,
                ),
                false,
            )
            .expect("second prompt should queue");

        let queued = owner
            .peek_next_queued_prompt(&session, "agent-1")
            .expect("queued prompt should exist before reservation");
        let reservation_entered = std::sync::Arc::new(std::sync::Barrier::new(2));
        let reservation_continue = std::sync::Arc::new(std::sync::Barrier::new(2));
        let reservation = std::thread::scope(|scope| {
            let reservation_entered_for_thread = std::sync::Arc::clone(&reservation_entered);
            let reservation_continue_for_thread = std::sync::Arc::clone(&reservation_continue);
            let reservation_owner = &owner;
            let reservation_session = &session;
            let reservation_queued = &queued;
            let reservation_thread = scope.spawn(move || {
                reservation_owner.reserve_queued_prompt_remote_steer_with_hook(
                    reservation_session,
                    "agent-1",
                    "prompt-active",
                    reservation_queued,
                    || {
                        reservation_entered_for_thread.wait();
                        reservation_continue_for_thread.wait();
                    },
                )
            });

            reservation_entered.wait();
            assert!(matches!(
                owner.state.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            ));

            let activation_start = std::sync::Arc::new(std::sync::Barrier::new(2));
            let activation_start_for_thread = std::sync::Arc::clone(&activation_start);
            let completion_owner = &owner;
            let completion_session = &session;
            let completion_queued = &queued;
            let completion_thread = scope.spawn(move || {
                activation_start_for_thread.wait();
                completion_owner
                    .complete_active_prompt_only(completion_session, "agent-1")
                    .expect("active prompt should complete after reservation commits");
                completion_owner.activate_next_queued_prompt_for_dispatch(
                    completion_session,
                    "agent-1",
                    Some(completion_queued.id()),
                )
            });
            activation_start.wait();
            reservation_continue.wait();

            let reservation = reservation_thread
                .join()
                .expect("reservation thread should not panic")
                .expect("exact queue item should reserve under the owner lock");
            let activation = completion_thread
                .join()
                .expect("completion thread should not panic")
                .expect("completion should defer reserved prompt activation");
            assert!(activation.is_none());
            reservation
        });

        assert!(owner.peek_next_queued_prompt(&session, "agent-1").is_none());
        assert!(owner
            .active_prompt_for_agent_snapshot(&session, "agent-1")
            .is_none());

        assert!(queued.release_remote_steer(reservation));
        assert_eq!(
            owner
                .peek_next_queued_prompt(&session, "agent-1")
                .as_ref()
                .map(PromptQueueItem::id),
            Some(queued.id())
        );
        assert_eq!(
            owner
                .activate_next_queued_prompt_for_dispatch(&session, "agent-1", Some(queued.id()),)
                .expect("released prompt should be activatable")
                .expect("queued prompt should remain in place")
                .id(),
            queued.id()
        );
    }

    #[test]
    fn stale_completion_cannot_consume_a_promoted_prompt() {
        let owner = PromptStateOwner::default();
        let session = RuntimeSession::new(
            "session-stale-completion",
            crate::session::ProjectId::test(),
            None,
            "workspace-stale-completion",
            "worktree-stale-completion",
            "machine-1",
            "daemon-1",
        );
        owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    "prompt-first",
                    "attachment-1",
                    "agent-1",
                    "first",
                    PromptStatus::Queued,
                ),
                false,
            )
            .expect("first prompt should start");
        let pending_prompt_id = match owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    "prompt-queued",
                    "attachment-2",
                    "agent-1",
                    "second",
                    PromptStatus::Queued,
                ),
                false,
            )
            .expect("second prompt should queue")
        {
            PromptSubmissionOutcome::Queued { prompt } => prompt.id().to_string(),
            PromptSubmissionOutcome::Started { .. } => panic!("second prompt should queue"),
        };

        owner
            .complete_active_prompt_if_matches(&session, "agent-1", Some("prompt-first"))
            .expect("the matching first prompt should complete");
        owner
            .activate_next_queued_prompt_for_dispatch(&session, "agent-1", Some(&pending_prompt_id))
            .expect("queued prompt activation should succeed")
            .expect("queued prompt should promote");

        assert!(owner
            .complete_active_prompt_if_matches(&session, "agent-1", Some("prompt-first"))
            .is_none());
        assert_eq!(
            owner
                .active_prompt_for_agent(&session, "agent-1")
                .map(|prompt| prompt.id().to_string()),
            Some(pending_prompt_id)
        );
    }

    #[test]
    fn project_into_session_uses_owned_prompt_state() {
        let owner = PromptStateOwner::default();
        let mut session = RuntimeSession::new(
            "session-1",
            crate::session::ProjectId::test(),
            None,
            "workspace-1",
            "worktree-1",
            "machine-1",
            "daemon-1",
        );
        session.set_agents(vec![crate::agent::AgentInstance::new(
            "agent-1",
            "agent-1",
            session.id(),
            None,
            "codex",
            None,
            None,
            None,
            crate::agent::GridPosition::new(0, 0, 1, 1),
        )]);
        let active = owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    "prompt-active",
                    "attachment-1",
                    "agent-1",
                    "active",
                    PromptStatus::Queued,
                ),
                false,
            )
            .expect("active prompt should submit");
        assert!(matches!(active, PromptSubmissionOutcome::Started { .. }));
        let queued = owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    "prompt-queued",
                    "attachment-1",
                    "agent-1",
                    "queued",
                    PromptStatus::Queued,
                ),
                false,
            )
            .expect("queued prompt should submit");
        assert!(matches!(queued, PromptSubmissionOutcome::Queued { .. }));
        assert!(session.active_prompt_for_agent("agent-1").is_none());
        assert!(session.queued_prompts_for_agent("agent-1").is_none());

        owner.project_into_session(&mut session);

        assert_eq!(
            session
                .active_prompt_for_agent("agent-1")
                .map(|prompt| prompt.prompt()),
            Some("active")
        );
        assert_eq!(
            session
                .queued_prompts_for_agent("agent-1")
                .and_then(|queued| queued.front())
                .map(|prompt| prompt.prompt()),
            Some("queued")
        );
    }

    #[test]
    fn projection_does_not_rehydrate_unrestored_session_mirror() {
        let owner = PromptStateOwner::default();
        let mut session = RuntimeSession::new(
            "session-1",
            crate::session::ProjectId::test(),
            None,
            "workspace-1",
            "worktree-1",
            "machine-1",
            "daemon-1",
        );
        session.mirror_agent_prompt_state(
            "agent-1",
            Some(PromptQueueItem::new(
                "stale-prompt",
                "attachment-1",
                "agent-1",
                "stale",
                PromptStatus::Running,
            )),
            VecDeque::new(),
        );

        assert!(session.active_prompt_for_agent("agent-1").is_some());
        assert!(owner
            .active_prompt_for_agent_snapshot(&session, "agent-1")
            .is_none());

        owner.project_into_session(&mut session);

        assert!(session.active_prompt_for_agent("agent-1").is_none());
    }

    #[test]
    fn active_prompt_lookup_does_not_rehydrate_unrestored_session_mirror() {
        let owner = PromptStateOwner::default();
        let mut session = RuntimeSession::new(
            "session-1",
            crate::session::ProjectId::test(),
            None,
            "workspace-1",
            "worktree-1",
            "machine-1",
            "daemon-1",
        );
        session.mirror_agent_prompt_state(
            "agent-1",
            Some(PromptQueueItem::new(
                "stale-prompt",
                "attachment-1",
                "agent-1",
                "stale",
                PromptStatus::Running,
            )),
            VecDeque::new(),
        );

        assert!(owner.active_prompt_for_agent(&session, "agent-1").is_none());
        assert!(owner
            .active_prompt_for_agent_snapshot(&session, "agent-1")
            .is_none());
    }

    #[test]
    fn submit_prepared_prompt_ignores_unrestored_session_mirror() {
        let owner = PromptStateOwner::default();
        let mut session = RuntimeSession::new(
            "session-1",
            crate::session::ProjectId::test(),
            None,
            "workspace-1",
            "worktree-1",
            "machine-1",
            "daemon-1",
        );
        session.mirror_agent_prompt_state(
            "agent-1",
            Some(PromptQueueItem::new(
                "stale-prompt",
                "attachment-1",
                "agent-1",
                "stale",
                PromptStatus::Running,
            )),
            VecDeque::new(),
        );

        let outcome = owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    "fresh-prompt",
                    "attachment-1",
                    "agent-1",
                    "fresh",
                    PromptStatus::Queued,
                ),
                false,
            )
            .expect("fresh prompt should submit");

        let started = match outcome {
            PromptSubmissionOutcome::Started { prompt } => prompt,
            PromptSubmissionOutcome::Queued { prompt } => {
                panic!("stale mirror queued fresh prompt as `{}`", prompt.id())
            }
        };
        assert_eq!(started.id(), "fresh-prompt");
        assert_eq!(
            owner
                .active_prompt_for_agent_snapshot(&session, "agent-1")
                .as_ref()
                .map(|prompt| prompt.id()),
            Some("fresh-prompt")
        );
    }

    #[test]
    fn reserved_prompt_restore_preserves_other_agents_and_rejects_replacement() {
        let owner = PromptStateOwner::default();
        let mut session = RuntimeSession::new(
            "session-1",
            crate::session::ProjectId::test(),
            None,
            "workspace-1",
            "worktree-1",
            "machine-1",
            "daemon-1",
        );
        let original = PromptQueueItem::new(
            "original",
            "attachment-1",
            "agent-1",
            "first",
            PromptStatus::Running,
        );
        session.mirror_agent_prompt_state("agent-1", Some(original.clone()), VecDeque::new());
        owner.restore_session_state(&session);
        owner
            .complete_active_prompt_if_matches(&session, "agent-1", Some("original"))
            .expect("first prompt should be reserved");
        owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    "other",
                    "attachment-2",
                    "agent-2",
                    "other",
                    PromptStatus::Queued,
                ),
                false,
            )
            .expect("another agent should accept work");
        let other_before = owner.state_parts(&session, "agent-2");
        assert!(owner.restore_reserved_prompt_if_unclaimed(
            &session,
            "agent-1",
            original.clone(),
            &VecDeque::new(),
        ));
        assert_eq!(owner.state_parts(&session, "agent-2"), other_before);
        assert_eq!(
            owner.state_parts(&session, "agent-1").0,
            Some(original.clone())
        );

        owner
            .complete_active_prompt_if_matches(&session, "agent-1", Some("original"))
            .expect("first prompt should be reserved again");
        owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    "replacement",
                    "attachment-1",
                    "agent-1",
                    "new",
                    PromptStatus::Queued,
                ),
                false,
            )
            .expect("replacement prompt should start");
        let replacement = owner.state_parts(&session, "agent-1");
        assert!(!owner.restore_reserved_prompt_if_unclaimed(
            &session,
            "agent-1",
            original,
            &VecDeque::new(),
        ));
        assert_eq!(owner.state_parts(&session, "agent-1"), replacement);
        assert_eq!(owner.state_parts(&session, "agent-2"), other_before);
    }

    #[test]
    fn restore_session_state_hydrates_owner_before_projection() {
        let owner = PromptStateOwner::default();
        let mut session = RuntimeSession::new(
            "session-1",
            crate::session::ProjectId::test(),
            None,
            "workspace-1",
            "worktree-1",
            "machine-1",
            "daemon-1",
        );
        session.mirror_agent_prompt_state(
            "agent-1",
            Some(PromptQueueItem::new(
                "restored-prompt",
                "attachment-1",
                "agent-1",
                "restored",
                PromptStatus::Running,
            )),
            VecDeque::from([PromptQueueItem::new(
                "restored-queued",
                "attachment-1",
                "agent-1",
                "queued",
                PromptStatus::Queued,
            )]),
        );

        owner.restore_session_state(&session);
        session.mirror_agent_prompt_state("agent-1", None, VecDeque::new());

        assert!(session.active_prompt_for_agent("agent-1").is_none());
        owner.project_into_session(&mut session);

        assert_eq!(
            session
                .active_prompt_for_agent("agent-1")
                .map(|prompt| prompt.id()),
            Some("restored-prompt")
        );
        assert_eq!(
            session
                .queued_prompts_for_agent("agent-1")
                .and_then(|queued| queued.front())
                .map(|prompt| prompt.id()),
            Some("restored-queued")
        );
    }

    #[test]
    fn restore_session_state_replaces_removed_prompt_states() {
        let owner = PromptStateOwner::default();
        let mut restored_with_prompt = RuntimeSession::new(
            "session-1",
            crate::session::ProjectId::test(),
            None,
            "workspace-1",
            "worktree-1",
            "machine-1",
            "daemon-1",
        );
        restored_with_prompt.mirror_agent_prompt_state(
            "agent-1",
            Some(PromptQueueItem::new(
                "restored-prompt",
                "attachment-1",
                "agent-1",
                "restored",
                PromptStatus::Running,
            )),
            VecDeque::new(),
        );
        owner.restore_session_state(&restored_with_prompt);
        assert!(owner
            .active_prompt_for_agent_snapshot(&restored_with_prompt, "agent-1")
            .is_some());

        let mut restored_without_prompt = RuntimeSession::new(
            "session-1",
            crate::session::ProjectId::test(),
            None,
            "workspace-1",
            "worktree-1",
            "machine-1",
            "daemon-1",
        );
        restored_without_prompt.set_agents(vec![crate::agent::AgentInstance::new(
            "agent-1",
            "agent-1",
            restored_without_prompt.id(),
            None,
            "codex",
            None,
            None,
            None,
            crate::agent::GridPosition::new(0, 0, 1, 1),
        )]);

        owner.restore_session_state(&restored_without_prompt);
        owner.project_into_session(&mut restored_without_prompt);

        assert!(restored_without_prompt
            .active_prompt_for_agent("agent-1")
            .is_none());
        assert!(owner
            .active_prompt_for_agent_snapshot(&restored_without_prompt, "agent-1")
            .is_none());
    }

    #[test]
    fn queued_prompt_activation_rejects_prompt_stored_under_wrong_agent() {
        let owner = PromptStateOwner::default();
        let session = RuntimeSession::new(
            "session-1",
            crate::session::ProjectId::test(),
            None,
            "workspace-1",
            "worktree-1",
            "machine-1",
            "daemon-1",
        );
        let queued_prompt = PromptQueueItem::new(
            "prompt-wrong-agent",
            "attachment-1",
            "agent-2",
            "queued",
            PromptStatus::Queued,
        );
        crate::runtime::checked_lock::lock_watched("prompt_state_owner", &owner.state)
            .expect("prompt state lock should not be poisoned")
            .states
            .insert(
                PromptStateKey::new(session.id(), "agent-1"),
                OwnedAgentPromptState {
                    sudo_entry_id: None,
                    sudo_process_cutoff: None,
                    sudo_work: None,
                    provider_turn: ProviderOwnTurn::None,
                    active_prompt: None,
                    queued_prompts: VecDeque::from([queued_prompt]),
                },
            );

        let error = owner
            .activate_next_queued_prompt_for_dispatch(
                &session,
                "agent-1",
                Some("prompt-wrong-agent"),
            )
            .expect_err("mismatched queued prompt target must be rejected");

        assert!(error.to_string().contains("prompt `prompt-wrong-agent`"));
        assert!(error.to_string().contains("targets agent `agent-2`"));
        assert!(error.to_string().contains("stored under agent `agent-1`"));
        assert!(owner
            .active_prompt_for_agent_snapshot(&session, "agent-1")
            .is_none());
        assert_eq!(
            owner
                .peek_next_queued_prompt(&session, "agent-1")
                .as_ref()
                .map(|prompt| prompt.id()),
            Some("prompt-wrong-agent")
        );
    }

    #[test]
    fn external_active_prompt_sync_ignores_prompt_targeting_different_agent() {
        let owner = PromptStateOwner::default();
        let session = RuntimeSession::new(
            "session-1",
            crate::session::ProjectId::test(),
            None,
            "workspace-1",
            "worktree-1",
            "machine-1",
            "daemon-1",
        );
        let external_prompt = PromptQueueItem::external_observed_running(
            "codex",
            "thread-1",
            "user-1",
            "agent-2",
            "external prompt",
        );

        let changed = owner.sync_external_active_prompt(&session, "agent-1", Some(external_prompt));

        assert!(!changed);
        assert!(owner
            .active_prompt_for_agent_snapshot(&session, "agent-1")
            .is_none());
    }

    #[test]
    fn activate_prompt_rejects_replacing_different_active_prompt() {
        let owner = PromptStateOwner::default();
        let session = RuntimeSession::new(
            "session-1",
            crate::session::ProjectId::test(),
            None,
            "workspace-1",
            "worktree-1",
            "machine-1",
            "daemon-1",
        );
        let active = owner
            .activate_prompt(
                &session,
                PromptQueueItem::new(
                    "prompt-active",
                    "attachment-1",
                    "agent-1",
                    "active",
                    PromptStatus::Queued,
                ),
            )
            .expect("first prompt should activate");
        assert_eq!(active.status(), PromptStatus::Running);

        let error = owner
            .activate_prompt(
                &session,
                PromptQueueItem::new(
                    "prompt-replacement",
                    "attachment-1",
                    "agent-1",
                    "replacement",
                    PromptStatus::Queued,
                ),
            )
            .expect_err("different active prompt must not be replaced");

        assert!(error.to_string().contains("cannot activate prompt"));
        assert_eq!(
            owner
                .active_prompt_for_agent_snapshot(&session, "agent-1")
                .as_ref()
                .map(|prompt| prompt.id()),
            Some("prompt-active")
        );
    }
}

/// A turn that the person or a guest wrote into, and the mark to take back if their message does not arrive there.
#[derive(Debug)]
pub struct WroteInTurn {
    turn: String,
    writer: crate::session::PromptWriter,
    at_ms: u64,
}

impl WroteInTurn {
    /// Whether the mark stays when the delivery ended so (`Ok`: whether the message is in the turn). In doubt the turn
    /// gets no words of a call: the person's mark goes unless the message may be there, a guest's only when it surely
    /// is not.
    pub fn stays(&self, delivered: Result<bool, &DaemonError>) -> bool {
        match (delivered, self.writer) {
            (Ok(arrived), _) => arrived,
            (Err(error), crate::session::PromptWriter::Person) => error.steer_may_have_arrived(),
            (Err(error), crate::session::PromptWriter::Guest) => !error.steer_was_refused(),
        }
    }
}

#[cfg(test)]
#[path = "prompt_state/dispatch_intent_tests.rs"]
mod dispatch_intent_tests;

/// A paused task parks its notes on purpose; they resume with the task and must not hold back
/// the owner's own prompt.
fn backlog_parked(session: &RuntimeSession, agent_id: &str) -> bool {
    session
        .metaagent_task(agent_id)
        .is_some_and(|task| task.status() == crate::session::MetaagentTaskStatus::Paused)
}

impl PromptStateOwner {
    /// Whether admitting `prompt` now starts its turn rather than queueing it.
    fn admission_starts(
        &self,
        owner: &mut PromptStateOwnerState,
        session: &RuntimeSession,
        prompt: &PromptQueueItem,
        force_queue: bool,
    ) -> bool {
        let agent_id = prompt.target_agent_id();
        let key = PromptStateKey::new(session.id(), agent_id);
        let profile_transition_pending = owner.execution_transition_pending(&key)
            || owner.agent_profile_waiting_for_settlement(agent_id);
        let continues_resumed_task =
            continues_owner_resumed_task(prompt) && !owner.queue_promotions.contains(&key);
        let backlog_parked = backlog_parked(session, agent_id);
        let state = owner.ensure_agent_state(session, agent_id);
        // Admission inherits the backlog's launch wait (see the submit path).
        let launch_wait = prompt.launch_wait().is_some()
            || (!backlog_parked
                && state
                    .queued_prompts
                    .iter()
                    .any(|queued| queued.launch_wait().is_some()));
        // Detached queue promotion can still be preparing Project/Vault
        // inputs after a profile claim is released or a run becomes ready.
        // Its backlog reserves admission until the oldest turn is activated.
        !force_queue
            && !profile_transition_pending
            && !self.holds_ended_turn(session.id(), agent_id)
            && state.active_prompt.is_none()
            && (state.queued_prompts.is_empty()
                || backlog_parked
                || (continues_resumed_task && !launch_wait)
                || state.sudo_holds(prompt.id()))
            && state.sudo_admits(prompt.id())
    }

    /// Whether a prompt submitted now would wait in its agent's queue instead of starting
    /// (Row 1465: a queued `/goal` starts its goal with its own turn).
    pub fn admission_would_queue(
        &self,
        session: &RuntimeSession,
        prompt: &PromptQueueItem,
        force_queue: bool,
    ) -> bool {
        let mut owner =
            crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        !self.admission_starts(&mut owner, session, prompt, force_queue)
    }

    /// Holds (or, with `None`, forgets) the agent's turn whose removal is durable and whose
    /// settlement is not published yet; it stays held until `release_ended_turn`.
    pub fn hold_ended_turn(
        &self,
        session_id: &str,
        agent_id: &str,
        ended_turn: Option<crate::durable_prompt_state::EndedTurnSettlement>,
    ) {
        let key = PromptStateKey::new(session_id, agent_id);
        let mut ended_turns = self
            .ended_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match ended_turn {
            Some(ended_turn) => {
                ended_turns.insert(key, ended_turn);
            }
            None => {
                ended_turns.remove(&key);
            }
        }
    }

    pub fn held_ended_turn(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Option<crate::durable_prompt_state::EndedTurnSettlement> {
        self.ended_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&PromptStateKey::new(session_id, agent_id))
            .cloned()
    }

    /// The agent's next turn waits while the turn before it is held or its removal is being
    /// written: it starts after that turn's outcome is published, never before.
    pub fn holds_ended_turn(&self, session_id: &str, agent_id: &str) -> bool {
        let key = PromptStateKey::new(session_id, agent_id);
        self.removing_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&key)
            || self
                .ended_turns
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(&key)
    }

    /// The settlement the agent's stored prompt state carries: its held turn's. A removal still
    /// being written is not in it: only that removal's own append may store it.
    pub fn stored_ended_turn(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Option<crate::durable_prompt_state::EndedTurnSettlement> {
        self.held_ended_turn(session_id, agent_id)
    }

    /// The one way a turn ends: fences the agent's slot, then, under the writes every other
    /// prompt-state write takes, takes the turn (`prompt_id`, else whichever is active, as `take`
    /// allows) and builds its ended record with `ended`. `None` when no such turn is active.
    /// Until the returned removal commits or drops, checkpoints wait.
    pub fn begin_turn_removal(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        prompt_id: Option<&str>,
        take: TurnTake,
        ended: impl FnOnce(&PromptQueueItem) -> crate::durable_prompt_state::EndedTurnSettlement,
    ) -> Option<TurnRemoval<'_>> {
        let checkpoints = self
            .turn_removals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = PromptStateKey::new(session.id(), agent_id);
        self.removing_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key.clone());
        let writes = self.lock_prompt_state_writes();
        let Some(taken) = self.take_active_prompt_for_removal(session, agent_id, prompt_id, take)
        else {
            drop(writes);
            self.removing_turns
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&key);
            return None;
        };
        let ended_turn = ended(&taken);
        Some(TurnRemoval {
            owner: self,
            key,
            session: session.clone(),
            taken,
            ended_turn,
            committed: false,
            _writes: writes,
            _checkpoints: checkpoints,
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn turn_removal_open(&self) -> bool {
        self.turn_removals.try_lock().is_err()
    }

    /// Waits for any turn removal being written and keeps new ones out while held.
    pub fn lock_turn_removals(&self) -> std::sync::MutexGuard<'_, ()> {
        self.turn_removals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Held from reading an agent's prompt state to storing it (`prompt_state_writes`).
    pub fn lock_prompt_state_writes(&self) -> std::sync::MutexGuard<'_, ()> {
        self.prompt_state_writes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Every held ended turn, as (session, agent, turn).
    pub fn held_ended_turns(
        &self,
    ) -> Vec<(
        String,
        String,
        crate::durable_prompt_state::EndedTurnSettlement,
    )> {
        self.ended_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(key, ended_turn)| {
                (
                    key.session_id.clone(),
                    key.agent_id.clone(),
                    ended_turn.clone(),
                )
            })
            .collect()
    }

    /// Takes the held ended turn of `prompt_id`; only one caller gets it, so its settlement is
    /// published once.
    pub fn release_ended_turn(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> Option<crate::durable_prompt_state::EndedTurnSettlement> {
        let key = PromptStateKey::new(session_id, agent_id);
        let mut ended_turns = self
            .ended_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if ended_turns.get(&key)?.prompt.id() != prompt_id {
            return None;
        }
        ended_turns.remove(&key)
    }

    pub fn set_room_setup(&self, store: crate::session::RoomSetupStore) {
        crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .room_setup = store;
    }

    pub fn set_agent_profile_admission(&self, agents: crate::agent::AgentServiceStore) {
        crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .agent_profiles = Some(agents);
    }

    pub fn set_agent_move_admission(&self, store: crate::agent_move::AgentMoveStore) {
        crate::runtime::checked_lock::lock_watched("prompt_state_owner", &self.state)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .agent_move_admission = Some(store);
    }
}
impl PromptStateOwnerState {
    fn agent_profile_waiting_for_settlement(&self, agent_id: &str) -> bool {
        self.agent_profiles
            .as_ref()
            .is_some_and(|agents| agents.has_pending_profile(agent_id))
    }

    fn agent_move_pending(&self, key: &PromptStateKey) -> bool {
        self.agent_move_admission
            .as_ref()
            .is_some_and(|store| store.dispatch_fenced(&key.session_id, &key.agent_id))
    }

    /// A Room's own setup (git init, worktree) holds every prompt to it until it ends.
    fn execution_transition_pending(&self, key: &PromptStateKey) -> bool {
        self.profile_transitions.contains_key(key)
            || self.agent_move_pending(key)
            || self.room_setup.holds_prompts(&key.session_id)
    }
}
