// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::sync::{Mutex as StdMutex, RwLock as StdRwLock};

use tokio::sync::Notify;

use crate::error::DaemonError;
use crate::runtime::workspace_coordinator::WorkspaceOperationClaimSnapshot;
use crate::session::{PromptQueueItem, RuntimeSession, SessionStatus};

use super::{
    AgentActiveTurnProjection, AgentPromptRuntimeStatus, AgentRuntimeActivity,
    AgentRuntimeProjectionStore, AgentRuntimeStatus, AgentTurnRuntimePhase,
    ProjectionInvariantHealthSnapshot, SessionProjectionHealthSnapshot,
    WorkspaceCoordinationHealthSnapshot,
};

mod invariant;
mod resolution;
mod workspace_coordination;

#[derive(Clone, Default)]
pub struct SessionStateProjectionStore {
    state: Arc<StdRwLock<SessionProjectionState>>,
    changes: Arc<SessionProjectionChangeSignal>,
    session_changes: Arc<StdMutex<HashMap<String, Arc<SessionProjectionChangeSignal>>>>,
}

#[derive(Default)]
struct SessionProjectionState {
    session_states: HashMap<String, Arc<RuntimeSession>>,
    session_list: Option<Arc<[Arc<RuntimeSession>]>>,
    projection_revision: u64,
    external_working_generation: u64,
    next_external_observation_generation: u64,
    // Read-model-only provider activity. This must never feed RuntimeSession,
    // PromptStateOwner, prompt admission, or prompt settlement authority.
    external_observed_activity:
        HashMap<(String, String, String), ExternalObservedActivityProjection>,
    // Read-model-only mark while a provider run is starting for a message (row 2092).
    starting_prompt_activity: HashMap<(String, String), StartingPromptActivityProjection>,
}

#[derive(Default)]
struct ExternalObservedActivityProjection {
    latest_observation_generation: u64,
    active_prompt: Option<PromptQueueItem>,
}

#[derive(Clone, Copy, Default)]
struct StartingPromptActivityProjection {
    count: usize,
    started_at_ms: u64,
}

/// Clears the read-model "starting for a message" mark when the start settles, stops or fails.
pub struct StartingPromptRunGuard {
    projection: SessionStateProjectionStore,
    session_id: String,
    agent_id: String,
}

impl Drop for StartingPromptRunGuard {
    fn drop(&mut self) {
        self.projection
            .end_starting_prompt_run(&self.session_id, &self.agent_id);
    }
}

impl SessionStateProjectionStore {
    pub fn get(&self, session_id: &str) -> Option<RuntimeSession> {
        self.get_shared(session_id)
            .map(|session| session.as_ref().clone())
    }

    pub fn list(&self) -> Option<Vec<RuntimeSession>> {
        self.list_shared().map(|sessions| {
            sessions
                .iter()
                .map(|session| session.as_ref().clone())
                .collect()
        })
    }

    pub fn get_shared(&self, session_id: &str) -> Option<Arc<RuntimeSession>> {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .session_states
            .get(session_id)
            .cloned()
    }

    pub fn list_shared(&self) -> Option<Arc<[Arc<RuntimeSession>]>> {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .session_list
            .clone()
    }

    #[allow(
        clippy::type_complexity,
        reason = "Keep the explicit room_list_snapshot state or return type at the existing boundary"
    )]
    pub fn room_list_snapshot(
        &self,
    ) -> (
        Option<Arc<[Arc<RuntimeSession>]>>,
        BTreeMap<String, BTreeSet<String>>,
        u64,
        u64,
    ) {
        let state = self
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (
            state.session_list.clone(),
            projected_working_agents(&state),
            state.projection_revision,
            state.external_working_generation,
        )
    }

    pub fn has_warmed_list(&self) -> bool {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .session_list
            .is_some()
    }

    pub fn update(&self, session: RuntimeSession) -> bool {
        self.update_then(session, |_| {})
    }

    /// Publishes a copy and hands `agreed` what stands published for it, before another publisher
    /// can change that: a second projection written there agrees with this one.
    pub(crate) fn update_then(
        &self,
        mut session: RuntimeSession,
        agreed: impl FnOnce(&RuntimeSession),
    ) -> bool {
        if session.status() == SessionStatus::Ended {
            return self.remove_then(session.id(), || agreed(&session));
        }
        let session_id = session.id().to_string();
        let changed = {
            let mut state = self
                .state
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(current) = state.session_states.get(&session_id) {
                session.preserve_newer_attachment_membership(current);
                session.keep_newer_state_of(current);
            }
            agreed(&session);
            let session = Arc::new(session);
            let external_activity_changed =
                prune_external_observed_activity(&mut state, session.as_ref());
            let list_changed = upsert_session(&mut state.session_list, session.clone());
            let session_changed = state
                .session_states
                .get(&session_id)
                .is_none_or(|existing| existing.as_ref() != session.as_ref());
            // An equal copy still says when it was read, which later ones are compared with.
            state.session_states.insert(session_id.clone(), session);
            let changed = list_changed || session_changed || external_activity_changed;
            if changed {
                state.projection_revision = state.projection_revision.saturating_add(1);
                if external_activity_changed {
                    state.external_working_generation =
                        state.external_working_generation.saturating_add(1);
                }
            }
            changed
        };
        if !changed {
            return false;
        }
        self.changes.record_change();
        self.session_change_signal(&session_id).record_change();
        true
    }

    /// Hands `read` the published copy while no publisher can change it. False: there is none.
    pub fn with_published(&self, session_id: &str, read: impl FnOnce(&RuntimeSession)) -> bool {
        let state = self
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let published = state.session_states.get(session_id);
        if let Some(session) = published {
            read(session);
        }
        published.is_some()
    }

    /// Patch metadata without re-entering prompt or managed-activity ownership.
    pub fn note_session_activity(&self, session_id: &str, timestamp_ms: u64) {
        self.patch_session(session_id, |current| {
            if timestamp_ms <= current.last_activity_at_ms() {
                return None;
            }
            let mut session = current.clone();
            session.note_activity_at(timestamp_ms);
            Some(session)
        });
    }

    pub fn update_attachment_membership(&self, source: &RuntimeSession) -> bool {
        self.patch_session(source.id(), |current| {
            let mut session = current.clone();
            session
                .preserve_newer_attachment_membership(source)
                .then_some(session)
        })
    }

    pub fn clear_parked_provider_run(&self, session_id: &str, provider_run_id: &str) -> bool {
        self.patch_session(session_id, |current| {
            if current.active_provider_run_id() != Some(provider_run_id) {
                return None;
            }
            let mut session = current.clone();
            session.set_active_provider_run(None);
            if session.status() == SessionStatus::Active {
                session.transition_to(SessionStatus::Parked);
            }
            Some(session)
        })
    }

    fn patch_session(
        &self,
        session_id: &str,
        patch: impl FnOnce(&RuntimeSession) -> Option<RuntimeSession>,
    ) -> bool {
        {
            let mut state = self
                .state
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(session) = state
                .session_states
                .get(session_id)
                .and_then(|current| patch(current))
            else {
                return false;
            };
            let session = Arc::new(session);
            upsert_session(&mut state.session_list, session.clone());
            state.session_states.insert(session_id.to_owned(), session);
            state.projection_revision = state.projection_revision.saturating_add(1);
        }
        self.changes.record_change();
        self.session_change_signal(session_id).record_change();
        true
    }

    pub fn update_list(&self, sessions: Vec<RuntimeSession>) {
        let mut sessions = sessions
            .into_iter()
            .filter(|session| session.status() != SessionStatus::Ended)
            .collect::<Vec<_>>();
        let changed_session_ids = sessions
            .iter()
            .map(|session| session.id().to_string())
            .collect::<Vec<_>>();
        let changed = {
            let mut state = self
                .state
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut changed = false;
            let mut external_activity_changed = false;
            for session in &mut sessions {
                if let Some(current) = state.session_states.get(session.id()) {
                    session.preserve_newer_attachment_membership(current);
                    session.keep_newer_state_of(current);
                }
            }
            let sessions = sessions.into_iter().map(Arc::new).collect::<Vec<_>>();
            for session in &sessions {
                external_activity_changed |=
                    prune_external_observed_activity(&mut state, session.as_ref());
                changed |= state
                    .session_states
                    .insert(session.id().to_string(), session.clone())
                    .is_none_or(|existing| existing != *session);
            }
            let session_list = Arc::<[Arc<RuntimeSession>]>::from(
                sessions
                    .into_iter()
                    .filter(|session| !session.is_hidden())
                    .collect::<Vec<_>>(),
            );
            if state.session_list.as_deref() != Some(session_list.as_ref()) {
                state.session_list = Some(session_list);
                changed = true;
            }
            if changed || external_activity_changed {
                state.projection_revision = state.projection_revision.saturating_add(1);
            }
            if external_activity_changed {
                state.external_working_generation =
                    state.external_working_generation.saturating_add(1);
            }
            changed || external_activity_changed
        };
        if !changed {
            return;
        }
        self.changes.record_change();
        for session_id in changed_session_ids {
            self.session_change_signal(&session_id).record_change();
        }
    }

    pub fn remove(&self, session_id: &str) -> bool {
        self.remove_then(session_id, || {})
    }

    /// Removes the Room, running `agreed` while no reader can copy the published Room back into a
    /// second projection.
    pub fn remove_then(&self, session_id: &str, agreed: impl FnOnce()) -> bool {
        {
            let mut state = self
                .state
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            agreed();
            let existed = state.session_states.remove(session_id).is_some();
            if !existed {
                return false;
            }
            state
                .external_observed_activity
                .retain(|(projected_session_id, _, _), _| projected_session_id != session_id);
            state
                .starting_prompt_activity
                .retain(|(projected_session_id, _), _| projected_session_id != session_id);
            if let Some(session_list) = state.session_list.take() {
                let mut session_list = session_list.iter().cloned().collect::<Vec<_>>();
                session_list.retain(|session| session.id() != session_id);
                state.session_list = Some(session_list.into());
            }
            state.projection_revision = state.projection_revision.saturating_add(1);
            state.external_working_generation = state.external_working_generation.saturating_add(1);
        }
        self.changes.record_change();
        self.session_change_signal(session_id).record_change();
        self.session_changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id);
        true
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn sync_external_observed_active_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
        external_session_id: &str,
        active_prompt: Option<PromptQueueItem>,
    ) -> bool {
        let generation = self.begin_external_observation(session_id, agent_id, external_session_id);
        self.sync_external_observed_active_prompt_generation(
            session_id,
            agent_id,
            external_session_id,
            generation,
            active_prompt,
        )
    }

    pub fn begin_external_observation(
        &self,
        session_id: &str,
        agent_id: &str,
        external_session_id: &str,
    ) -> u64 {
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.next_external_observation_generation =
            state.next_external_observation_generation.saturating_add(1);
        let generation = state.next_external_observation_generation;
        state
            .external_observed_activity
            .entry((
                session_id.to_string(),
                agent_id.to_string(),
                external_session_id.to_string(),
            ))
            .or_default()
            .latest_observation_generation = generation;
        generation
    }

    pub fn sync_external_observed_active_prompt_generation(
        &self,
        session_id: &str,
        agent_id: &str,
        external_session_id: &str,
        observation_generation: u64,
        active_prompt: Option<PromptQueueItem>,
    ) -> bool {
        let key = (
            session_id.to_string(),
            agent_id.to_string(),
            external_session_id.to_string(),
        );
        let changed = {
            let mut state = self
                .state
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let valid_target = state.session_states.get(session_id).is_some_and(|session| {
                session.status() != SessionStatus::Ended
                    && session.agents().iter().any(|agent| agent.id() == agent_id)
            });
            let projected_prompt = valid_target.then_some(active_prompt).flatten();
            let activity_changed = {
                let entry = state.external_observed_activity.entry(key).or_default();
                if entry.latest_observation_generation != observation_generation
                    || entry.active_prompt.as_ref().map(PromptQueueItem::id)
                        == projected_prompt.as_ref().map(PromptQueueItem::id)
                {
                    false
                } else {
                    entry.active_prompt = projected_prompt;
                    true
                }
            };
            if activity_changed {
                state.external_working_generation =
                    state.external_working_generation.saturating_add(1);
                state.projection_revision = state.projection_revision.saturating_add(1);
            }
            activity_changed
        };
        if changed {
            self.changes.record_change();
            self.session_change_signal(session_id).record_change();
        }
        changed
    }

    /// Marks `agent_id` in `session_id` as working in read models while its provider run is
    /// starting for a message, so other devices and reloaded views show it working and offer Stop.
    pub fn begin_starting_prompt_run(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> StartingPromptRunGuard {
        let key = (session_id.to_string(), agent_id.to_string());
        let became_starting = {
            let mut state = self
                .state
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = state.starting_prompt_activity.entry(key).or_default();
            let first = entry.count == 0;
            entry.count = entry.count.saturating_add(1);
            if first {
                entry.started_at_ms = crate::session::unix_epoch_ms();
                state.external_working_generation =
                    state.external_working_generation.saturating_add(1);
                state.projection_revision = state.projection_revision.saturating_add(1);
            }
            first
        };
        if became_starting {
            self.changes.record_change();
            self.session_change_signal(session_id).record_change();
        }
        StartingPromptRunGuard {
            projection: self.clone(),
            session_id: session_id.to_string(),
            agent_id: agent_id.to_string(),
        }
    }

    pub fn is_starting_prompt_run(&self, session_id: &str, agent_id: &str) -> bool {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .starting_prompt_activity
            .contains_key(&(session_id.to_string(), agent_id.to_string()))
    }

    fn end_starting_prompt_run(&self, session_id: &str, agent_id: &str) {
        let key = (session_id.to_string(), agent_id.to_string());
        let cleared = {
            let mut state = self
                .state
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let removed = match state.starting_prompt_activity.get_mut(&key) {
                Some(entry) if entry.count > 1 => {
                    entry.count -= 1;
                    false
                }
                Some(_) => {
                    state.starting_prompt_activity.remove(&key);
                    true
                }
                None => false,
            };
            if removed {
                state.external_working_generation =
                    state.external_working_generation.saturating_add(1);
                state.projection_revision = state.projection_revision.saturating_add(1);
            }
            removed
        };
        if cleared {
            self.changes.record_change();
            self.session_change_signal(session_id).record_change();
        }
    }

    pub fn project_external_observed_activity(
        &self,
        session_id: &str,
        activity: &mut BTreeMap<String, AgentRuntimeActivity>,
    ) {
        let state = self
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now_ms = crate::session::unix_epoch_ms();
        for (agent_id, agent_activity) in activity {
            if let Some((_, prompt)) = state
                .external_observed_activity
                .iter()
                .filter_map(|(key, activity)| {
                    activity.active_prompt.as_ref().map(|prompt| (key, prompt))
                })
                .filter(|((projected_session_id, projected_agent_id, _), _)| {
                    projected_session_id == session_id && projected_agent_id == agent_id
                })
                .max_by(|left, right| {
                    left.1
                        .created_at_ms()
                        .cmp(&right.1.created_at_ms())
                        .then_with(|| left.1.id().cmp(right.1.id()))
                })
            {
                if agent_activity.status == AgentRuntimeStatus::Error
                    || agent_activity.busy
                    || agent_activity.active_turn.is_some()
                {
                    continue;
                }
                let Some(external) = prompt.external_observed_id() else {
                    continue;
                };
                agent_activity.status = AgentRuntimeStatus::Working;
                agent_activity.prompt_status = AgentPromptRuntimeStatus::Running;
                agent_activity.busy = true;
                agent_activity.active_prompt_count = agent_activity.active_prompt_count.max(1);
                agent_activity.unread_idle_output = false;
                for control in agent_activity
                    .queued_prompt_controls
                    .values_mut()
                    .filter(|control| control.status == "queued")
                {
                    control.can_steer = false;
                    control.steer_disabled_reason = Some(
                        super::queued_prompt_controls::QUEUED_PROMPT_STEER_EXTERNAL_REASON
                            .to_string(),
                    );
                }
                agent_activity.active_turn = Some(AgentActiveTurnProjection {
                    prompt_id: prompt.id().to_string(),
                    provider_run_id: None,
                    source_attachment_id: Some(prompt.source_attachment_id().to_string()),
                    prompt_origin: Some(prompt.prompt_origin()),
                    external_provider: Some(external.provider),
                    external_provider_session_id: Some(external.provider_session_id),
                    external_provider_turn_id: Some(external.provider_turn_id),
                    status: AgentPromptRuntimeStatus::Running,
                    phase: AgentTurnRuntimePhase::Streaming,
                    started_at_ms: Some(prompt.created_at_ms()),
                });
                continue;
            }
            if agent_activity.status == AgentRuntimeStatus::Error
                || agent_activity.busy
                || agent_activity.active_turn.is_some()
            {
                continue;
            }
            let Some(starting) = state
                .starting_prompt_activity
                .get(&(session_id.to_string(), agent_id.clone()))
            else {
                continue;
            };
            agent_activity.status = AgentRuntimeStatus::Working;
            if matches!(
                agent_activity.prompt_status,
                AgentPromptRuntimeStatus::None | AgentPromptRuntimeStatus::Queued
            ) {
                agent_activity.prompt_status = AgentPromptRuntimeStatus::Dispatching;
            }
            agent_activity.busy = true;
            agent_activity.active_prompt_count = agent_activity.active_prompt_count.max(1);
            agent_activity.unread_idle_output = false;
            agent_activity.waiting = false;
            agent_activity.liveness = super::AgentLiveness::of_provider(
                &AgentRuntimeStatus::Working,
                None,
                Some(starting.started_at_ms),
                None,
                now_ms,
            );
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn external_observed_working_agents(&self) -> BTreeMap<String, BTreeSet<String>> {
        let state = self
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        external_observed_working_agents(&state)
    }

    pub fn change_sequence(&self) -> u64 {
        self.changes.sequence()
    }

    pub async fn wait_for_change_after(&self, sequence: u64) {
        self.changes.wait_for_change_after(sequence).await;
    }

    pub fn record_session_change(&self, session_id: &str) {
        self.session_change_signal(session_id).record_change();
    }

    pub fn record_session_activity_change(&self, session_id: &str) {
        {
            let mut state = self
                .state
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.projection_revision = state.projection_revision.saturating_add(1);
        }
        self.changes.record_change();
        self.session_change_signal(session_id).record_change();
    }

    pub fn session_change_sequence(&self, session_id: &str) -> u64 {
        self.session_change_signal(session_id).sequence()
    }

    pub async fn wait_for_session_change_after(&self, session_id: &str, sequence: u64) {
        self.session_change_signal(session_id)
            .wait_for_change_after(sequence)
            .await;
    }

    pub fn health_snapshot(&self) -> SessionProjectionHealthSnapshot {
        let state = self
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (active_prompts, queued_prompts) = projected_session_prompt_counts(
            state
                .session_states
                .values()
                .map(|session| session.as_ref()),
        );
        SessionProjectionHealthSnapshot {
            projected_sessions: state.session_states.len(),
            projected_session_list_entries: state.session_list.as_ref().map(|list| list.len()),
            active_prompts,
            queued_prompts,
        }
    }

    pub fn workspace_coordination_snapshot(
        &self,
        active_operation_claims: Vec<WorkspaceOperationClaimSnapshot>,
    ) -> WorkspaceCoordinationHealthSnapshot {
        workspace_coordination::snapshot(self.projected_sessions(), active_operation_claims)
    }

    pub fn invariant_snapshot(
        &self,
        agent_runtime: &AgentRuntimeProjectionStore,
        canonical_agents: &[crate::agent::AgentInstance],
        active_turns: &std::collections::BTreeMap<String, crate::app::ActiveTurnState>,
        provider_runs: &[crate::provider::RuntimeProviderRun],
    ) -> ProjectionInvariantHealthSnapshot {
        invariant::snapshot(
            self.all_projected_sessions(),
            agent_runtime,
            canonical_agents,
            active_turns,
            provider_runs,
        )
    }

    pub fn resolve_session_ref_id(
        &self,
        session_ref: &str,
        workspace_id: Option<&str>,
    ) -> Option<String> {
        resolution::resolve_session_ref_id(self.projected_sessions(), session_ref, workspace_id)
    }

    pub fn resolve_session_ref_id_from_warmed_list(
        &self,
        session_ref: &str,
        workspace_id: Option<&str>,
    ) -> Option<Result<String, DaemonError>> {
        if !self.has_warmed_list() {
            return None;
        }
        Some(resolution::resolve_session_ref_id_from_sessions(
            self.projected_sessions(),
            session_ref,
            workspace_id,
        ))
    }

    pub fn resolve_session_ref(
        &self,
        session_ref: &str,
        workspace_id: Option<&str>,
    ) -> Option<RuntimeSession> {
        let session_id = self.resolve_session_ref_id(session_ref, workspace_id)?;
        self.get(&session_id)
    }

    pub fn session_id_for_attachment(&self, attachment_id: &str) -> Option<String> {
        self.projected_sessions()
            .into_iter()
            .find(|session| session.has_attachment(attachment_id))
            .map(|session| session.id().to_string())
    }

    pub fn projected_sessions(&self) -> Vec<RuntimeSession> {
        self.projected_sessions_shared()
            .into_iter()
            .map(|session| session.as_ref().clone())
            .collect()
    }

    /// Every projected session, including the hidden ones the session list leaves out.
    fn all_projected_sessions(&self) -> Vec<RuntimeSession> {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .session_states
            .values()
            .map(|session| session.as_ref().clone())
            .collect()
    }

    pub fn projected_sessions_shared(&self) -> Vec<Arc<RuntimeSession>> {
        let state = self
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.session_list.as_ref().map_or_else(
            || state.session_states.values().cloned().collect(),
            |sessions| sessions.iter().cloned().collect(),
        )
    }

    fn session_change_signal(&self, session_id: &str) -> Arc<SessionProjectionChangeSignal> {
        self.session_changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(session_id.to_string())
            .or_default()
            .clone()
    }
}

#[derive(Debug, Default)]
struct SessionProjectionChangeSignal {
    sequence: AtomicU64,
    notify: Notify,
}

impl SessionProjectionChangeSignal {
    fn sequence(&self) -> u64 {
        self.sequence.load(Ordering::Acquire)
    }

    fn record_change(&self) {
        self.sequence.fetch_add(1, Ordering::AcqRel);
        self.notify.notify_waiters();
    }

    async fn wait_for_change_after(&self, sequence: u64) {
        if self.sequence() != sequence {
            return;
        }
        let notified = self.notify.notified();
        if self.sequence() != sequence {
            return;
        }
        notified.await;
    }
}

fn prune_external_observed_activity(
    state: &mut SessionProjectionState,
    session: &RuntimeSession,
) -> bool {
    let previous_active = external_observed_working_agents(state);
    state
        .external_observed_activity
        .retain(|(projected_session_id, projected_agent_id, _), _| {
            projected_session_id != session.id()
                || (session.status() != SessionStatus::Ended
                    && session
                        .agents()
                        .iter()
                        .any(|agent| agent.id() == projected_agent_id))
        });
    previous_active != external_observed_working_agents(state)
}

fn external_observed_working_agents(
    state: &SessionProjectionState,
) -> BTreeMap<String, BTreeSet<String>> {
    let mut agents = BTreeMap::<String, BTreeSet<String>>::new();
    for ((session_id, agent_id, _), activity) in &state.external_observed_activity {
        if activity.active_prompt.is_some() {
            agents
                .entry(session_id.clone())
                .or_default()
                .insert(agent_id.clone());
        }
    }
    agents
}

fn projected_working_agents(state: &SessionProjectionState) -> BTreeMap<String, BTreeSet<String>> {
    let mut agents = external_observed_working_agents(state);
    for (session_id, agent_id) in state.starting_prompt_activity.keys() {
        agents
            .entry(session_id.clone())
            .or_default()
            .insert(agent_id.clone());
    }
    agents
}

fn upsert_session(
    session_list: &mut Option<Arc<[Arc<RuntimeSession>]>>,
    session: Arc<RuntimeSession>,
) -> bool {
    let Some(existing_list) = session_list.as_ref() else {
        return false;
    };
    let mut updated_list = existing_list.iter().cloned().collect::<Vec<_>>();
    if session.is_hidden() {
        let before_len = updated_list.len();
        updated_list.retain(|existing| existing.id() != session.id());
        if updated_list.len() == before_len {
            return false;
        }
        *session_list = Some(updated_list.into());
        return true;
    }
    if let Some(existing) = updated_list
        .iter_mut()
        .find(|existing| existing.id() == session.id())
    {
        if existing.as_ref() == session.as_ref() {
            return false;
        }
        *existing = session;
    } else {
        updated_list.push(session);
    }
    *session_list = Some(updated_list.into());
    true
}

fn projected_session_prompt_counts<'a>(
    sessions: impl IntoIterator<Item = &'a RuntimeSession>,
) -> (usize, usize) {
    sessions
        .into_iter()
        .flat_map(|session| session.prompt_states().values())
        .fold((0, 0), |(active_count, queued_count), prompt_state| {
            (
                active_count + usize::from(prompt_state.active_prompt().is_some()),
                queued_count + prompt_state.queued_prompts().len(),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::runtime::projection::test_support::{
        attach_cli, launch_dev_stub_provider, submit_prompt,
    };
    use crate::{DaemonApp, DaemonConfig};

    fn session(id: &str) -> RuntimeSession {
        RuntimeSession::new(
            id,
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "daemon",
        )
    }

    fn agent(session_id: &str, agent_id: &str) -> crate::agent::AgentInstance {
        crate::agent::AgentInstance::new(
            agent_id,
            agent_id,
            session_id,
            None,
            "codex",
            None,
            None,
            None,
            crate::agent::GridPosition::new(0, 0, 1, 1),
        )
    }

    #[test]
    fn hidden_sessions_remain_addressable_but_do_not_enter_warmed_list() {
        let store = SessionStateProjectionStore::default();
        let visible = session("visible");
        store.update_list(vec![visible.clone()]);

        let mut hidden = session("hidden");
        hidden.set_hidden(true);
        store.update(hidden.clone());

        assert_eq!(store.get("hidden"), Some(hidden));
        assert_eq!(store.list(), Some(vec![visible]));
    }

    #[test]
    fn hidden_sessions_are_filtered_when_list_is_warmed_from_mixed_snapshot() {
        let store = SessionStateProjectionStore::default();
        let visible = session("visible");
        let mut hidden = session("hidden");
        hidden.set_hidden(true);

        store.update_list(vec![visible.clone(), hidden.clone()]);

        assert_eq!(store.get("hidden"), Some(hidden));
        assert_eq!(store.list(), Some(vec![visible]));
    }

    #[test]
    fn identical_session_update_does_not_publish_projection_change() {
        let store = SessionStateProjectionStore::default();
        let session = session("session-1");
        store.update(session.clone());
        let global_sequence = store.change_sequence();
        let session_sequence = store.session_change_sequence(session.id());

        store.update(session.clone());

        assert_eq!(store.get(session.id()), Some(session));
        assert_eq!(store.change_sequence(), global_sequence);
        assert_eq!(
            store.session_change_sequence("session-1"),
            session_sequence,
            "identical session snapshots must not wake scoped subscribers"
        );
    }

    #[test]
    fn identical_warmed_list_update_does_not_publish_projection_change() {
        let store = SessionStateProjectionStore::default();
        let first = session("session-1");
        let second = session("session-2");
        store.update_list(vec![first.clone(), second.clone()]);
        let global_sequence = store.change_sequence();
        let first_sequence = store.session_change_sequence(first.id());
        let second_sequence = store.session_change_sequence(second.id());

        store.update_list(vec![first.clone(), second.clone()]);

        assert_eq!(store.list(), Some(vec![first, second]));
        assert_eq!(store.change_sequence(), global_sequence);
        assert_eq!(store.session_change_sequence("session-1"), first_sequence);
        assert_eq!(store.session_change_sequence("session-2"), second_sequence);
    }

    #[test]
    fn warmed_list_reads_reuse_one_immutable_snapshot() {
        let store = SessionStateProjectionStore::default();
        store.update_list(vec![session("session-1"), session("session-2")]);

        let first = store.list_shared().expect("list should be warmed");
        let second = store.list_shared().expect("list should remain warmed");

        assert!(Arc::ptr_eq(&first, &second));
        assert!(Arc::ptr_eq(&first[0], &second[0]));
    }

    #[test]
    fn warming_list_publishes_even_when_session_snapshot_already_exists() {
        let store = SessionStateProjectionStore::default();
        let session = session("session-1");
        store.update(session.clone());
        let global_sequence = store.change_sequence();

        store.update_list(vec![session.clone()]);

        assert_eq!(store.list(), Some(vec![session]));
        assert!(
            store.change_sequence() > global_sequence,
            "warming the session list changes projection availability"
        );
    }

    #[test]
    fn health_snapshot_counts_projected_prompt_state() {
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace",
                "worktree",
            ))
            .expect("session should be created");
        let session_id = session.id().to_string();
        let agent_id = agent.id().to_string();
        let attachment_id = attach_cli(&mut app, &session_id, "cli-health-counts");
        launch_dev_stub_provider(&mut app, &session_id, &agent_id);
        submit_prompt(&mut app, &session_id, &attachment_id, &agent_id, "active");
        submit_prompt(&mut app, &session_id, &attachment_id, &agent_id, "queued 1");
        submit_prompt(&mut app, &session_id, &attachment_id, &agent_id, "queued 2");
        submit_prompt(&mut app, &session_id, &attachment_id, &agent_id, "queued 3");
        let session = crate::app::KernelSessionReadService::new(&app)
            .session_snapshot(&session_id)
            .expect("session snapshot should load");
        let store = SessionStateProjectionStore::default();
        store.update(session);

        let snapshot = store.health_snapshot();

        assert_eq!(snapshot.projected_sessions, 1);
        assert_eq!(snapshot.active_prompts, 1);
        assert_eq!(snapshot.queued_prompts, 3);
    }

    #[tokio::test]
    async fn session_scoped_wait_wakes_for_matching_session_update() {
        let store = SessionStateProjectionStore::default();
        let sequence = store.session_change_sequence("session-1");
        let waiter = {
            let store = store.clone();
            tokio::spawn(async move {
                store
                    .wait_for_session_change_after("session-1", sequence)
                    .await;
            })
        };

        store.update(session("session-1"));

        tokio::time::timeout(std::time::Duration::from_secs(1), waiter)
            .await
            .expect("matching session projection waiter should wake")
            .expect("matching session projection waiter task should complete");
        assert!(store.session_change_sequence("session-1") > sequence);
    }

    #[tokio::test]
    async fn session_scoped_wait_does_not_wake_for_unrelated_session_update() {
        let store = SessionStateProjectionStore::default();
        let sequence = store.session_change_sequence("session-1");

        store.update(session("session-2"));

        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(50),
                store.wait_for_session_change_after("session-1", sequence),
            )
            .await
            .is_err(),
            "unrelated session projection update should not wake scoped waiter"
        );
    }

    #[tokio::test]
    async fn external_observed_activity_publishes_only_identity_changes() {
        let store = SessionStateProjectionStore::default();
        let mut projected_session = session("session-1");
        projected_session.set_agents(vec![agent("session-1", "agent-1")]);
        store.update(projected_session);
        let prompt = PromptQueueItem::external_observed_running(
            "codex",
            "provider-session-1",
            "provider-turn-1",
            "agent-1",
            "external prompt",
        );

        let global_sequence = store.change_sequence();
        let scoped_sequence = store.session_change_sequence("session-1");
        let global_waiter = {
            let store = store.clone();
            tokio::spawn(async move { store.wait_for_change_after(global_sequence).await })
        };
        let scoped_waiter = {
            let store = store.clone();
            tokio::spawn(async move {
                store
                    .wait_for_session_change_after("session-1", scoped_sequence)
                    .await
            })
        };
        tokio::task::yield_now().await;

        assert!(store.sync_external_observed_active_prompt(
            "session-1",
            "agent-1",
            "provider-session-1",
            Some(prompt.clone()),
        ));
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            global_waiter
                .await
                .expect("global projection waiter task should complete");
            scoped_waiter
                .await
                .expect("scoped projection waiter task should complete");
        })
        .await
        .expect("external activity should wake global and scoped waiters");
        assert!(store.change_sequence() > global_sequence);
        assert!(store.session_change_sequence("session-1") > scoped_sequence);

        let active_global_sequence = store.change_sequence();
        let active_scoped_sequence = store.session_change_sequence("session-1");
        assert!(!store.sync_external_observed_active_prompt(
            "session-1",
            "agent-1",
            "provider-session-1",
            Some(prompt),
        ));
        assert_eq!(store.change_sequence(), active_global_sequence);
        assert_eq!(
            store.session_change_sequence("session-1"),
            active_scoped_sequence
        );

        let global_waiter = {
            let store = store.clone();
            tokio::spawn(async move { store.wait_for_change_after(active_global_sequence).await })
        };
        let scoped_waiter = {
            let store = store.clone();
            tokio::spawn(async move {
                store
                    .wait_for_session_change_after("session-1", active_scoped_sequence)
                    .await
            })
        };
        tokio::task::yield_now().await;

        assert!(store.sync_external_observed_active_prompt(
            "session-1",
            "agent-1",
            "provider-session-1",
            None,
        ));
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            global_waiter
                .await
                .expect("global projection waiter task should complete after clear");
            scoped_waiter
                .await
                .expect("scoped projection waiter task should complete after clear");
        })
        .await
        .expect("clearing external activity should wake global and scoped waiters");
        assert!(store.change_sequence() > active_global_sequence);
        assert!(store.session_change_sequence("session-1") > active_scoped_sequence);
    }

    #[test]
    fn settled_external_observation_rejects_older_delayed_generation() {
        let store = SessionStateProjectionStore::default();
        let mut projected_session = session("session-1");
        projected_session.set_agents(vec![agent("session-1", "agent-1")]);
        store.update_list(vec![projected_session]);
        let prompt = PromptQueueItem::external_observed_running(
            "codex",
            "provider-session-1",
            "provider-turn-1",
            "agent-1",
            "external prompt",
        );

        let older = store.begin_external_observation("session-1", "agent-1", "provider-session-1");
        assert!(store.sync_external_observed_active_prompt_generation(
            "session-1",
            "agent-1",
            "provider-session-1",
            older,
            Some(prompt.clone()),
        ));
        let (_, working, working_revision, working_generation) = store.room_list_snapshot();
        assert_eq!(
            working,
            BTreeMap::from([(
                "session-1".to_string(),
                BTreeSet::from(["agent-1".to_string()]),
            )])
        );

        let settled =
            store.begin_external_observation("session-1", "agent-1", "provider-session-1");
        assert!(store.sync_external_observed_active_prompt_generation(
            "session-1",
            "agent-1",
            "provider-session-1",
            settled,
            None,
        ));
        assert!(!store.sync_external_observed_active_prompt_generation(
            "session-1",
            "agent-1",
            "provider-session-1",
            older,
            Some(prompt),
        ));

        let (sessions, working, settled_revision, settled_generation) = store.room_list_snapshot();
        assert_eq!(sessions.expect("session list should be atomic").len(), 1);
        assert!(working.is_empty());
        assert!(settled_revision > working_revision);
        assert!(settled_generation > working_generation);
    }

    #[test]
    fn external_observed_activity_is_bounded_to_live_session_agents() {
        let store = SessionStateProjectionStore::default();
        let prompt = PromptQueueItem::external_observed_running(
            "codex",
            "provider-session-1",
            "provider-turn-1",
            "agent-1",
            "external prompt",
        );
        assert!(!store.sync_external_observed_active_prompt(
            "session-1",
            "agent-1",
            "provider-session-1",
            Some(prompt.clone()),
        ));

        let mut projected_session = session("session-1");
        projected_session.set_agents(vec![agent("session-1", "agent-1")]);
        store.update(projected_session.clone());
        assert!(store.sync_external_observed_active_prompt(
            "session-1",
            "agent-1",
            "provider-session-1",
            Some(prompt.clone()),
        ));
        let mut activity = BTreeMap::from([(
            "agent-1".to_string(),
            AgentRuntimeActivity {
                status: AgentRuntimeStatus::Idle,
                prompt_status: AgentPromptRuntimeStatus::None,
                busy: false,
                active_prompt_count: 0,
                queued_prompt_count: 1,
                unread_idle_output: true,
                waiting: false,
                queued_prompt_controls: BTreeMap::from([(
                    "queued-1".to_string(),
                    crate::runtime::projection::AgentQueuedPromptControlProjection {
                        prompt_id: "queued-1".to_string(),
                        status: "queued".to_string(),
                        can_steer: true,
                        can_cancel: true,
                        steer_disabled_reason: None,
                        cancel_disabled_reason: None,
                    },
                )]),
                active_turn: None,
                last_completed_turn: None,
                liveness: Default::default(),
            },
        )]);
        store.project_external_observed_activity("session-1", &mut activity);
        assert_eq!(
            store.external_observed_working_agents(),
            BTreeMap::from([(
                "session-1".to_string(),
                BTreeSet::from(["agent-1".to_string()]),
            )])
        );
        assert_eq!(
            activity["agent-1"]
                .active_turn
                .as_ref()
                .and_then(|turn| turn.source_attachment_id.as_deref()),
            Some("external:codex")
        );
        assert!(
            !activity["agent-1"].unread_idle_output,
            "working external activity must clear the idle-only unread state"
        );
        let queued_control = &activity["agent-1"].queued_prompt_controls["queued-1"];
        assert!(
            !queued_control.can_steer,
            "queued prompts cannot steer a provider turn started outside Chariox"
        );
        assert_eq!(
            queued_control.steer_disabled_reason.as_deref(),
            Some(crate::runtime::projection::QUEUED_PROMPT_STEER_EXTERNAL_REASON)
        );

        projected_session.set_agents(Vec::new());
        store.update(projected_session.clone());
        assert!(store.external_observed_working_agents().is_empty());
        assert!(!store.sync_external_observed_active_prompt(
            "session-1",
            "agent-1",
            "provider-session-1",
            None,
        ));
        assert!(!store.sync_external_observed_active_prompt(
            "session-1",
            "agent-1",
            "provider-session-1",
            Some(prompt.clone()),
        ));

        projected_session.set_agents(vec![agent("session-1", "agent-1")]);
        assert!(projected_session.transition_to(SessionStatus::Ended));
        store.update(projected_session);
        assert!(!store.sync_external_observed_active_prompt(
            "session-1",
            "agent-1",
            "provider-session-1",
            Some(prompt),
        ));
    }
}
