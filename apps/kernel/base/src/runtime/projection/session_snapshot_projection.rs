use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{
    queued_prompt_controls_projection, AgentQueuedPromptControlProjection, ProjectionMetadata,
};
use crate::agent::AgentState;
use crate::app::{ActivePromptState, ActiveTurnPhase, ActiveTurnState, DaemonApp};
use crate::error::DaemonError;
use crate::provider::{ProviderRunState, RuntimeProviderRun};
use crate::session::{PromptOrigin, PromptQueueItem, PromptStatus, RuntimeSession};

pub const SESSION_SNAPSHOT_PROJECTION_VERSION: u64 = 5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSnapshotProjection {
    pub processes: Vec<crate::runtime::process_resources::SessionProcess>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jobs: Vec<crate::local::JobView>,
    pub room_workflows: super::RoomWorkflowInventory,
    pub metadata: ProjectionMetadata,
    pub session: RuntimeSession,
    pub provider_run: Option<RuntimeProviderRun>,
    pub agent_activity: BTreeMap<String, AgentRuntimeActivity>,
    /// The revision followers were last told for each sub-agent tree this user may read.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_tree_revs: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRuntimeStatus {
    Idle,
    Working,
    Error,
    EndedDeadline,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentPromptRuntimeStatus {
    None,
    Queued,
    Dispatching,
    Running,
    Cancelling,
    Settling,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentTurnRuntimePhase {
    Accepted,
    /// The provider is reading the context: show "Reading context" with the elapsed time.
    AwaitingFirstOutput,
    /// The model reasons before it answers and streams nothing readable: show "Thinking".
    Thinking,
    Streaming,
    Settling,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRuntimeActivity {
    pub status: AgentRuntimeStatus,
    pub prompt_status: AgentPromptRuntimeStatus,
    pub busy: bool,
    pub active_prompt_count: usize,
    pub queued_prompt_count: usize,
    #[serde(default)]
    pub unread_idle_output: bool,
    /// The agent has armed waits or events and will be woken by them.
    #[serde(default, skip_serializing_if = "crate::session::is_false")]
    pub waiting: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub queued_prompt_controls: BTreeMap<String, AgentQueuedPromptControlProjection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_turn: Option<AgentActiveTurnProjection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_completed_turn: Option<crate::git_observer::CompletedGitTurnActionProjection>,
    /// What the agent waits on and how long it has been quiet.
    #[serde(default, skip_serializing_if = "super::AgentLiveness::is_quiet")]
    pub liveness: super::AgentLiveness,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentActiveTurnProjection {
    pub prompt_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_attachment_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_origin: Option<PromptOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_provider_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_provider_turn_id: Option<String>,
    pub status: AgentPromptRuntimeStatus,
    pub phase: AgentTurnRuntimePhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<u64>,
}

impl SessionSnapshotProjection {
    // MP-08 / MP-10 / MP-11: one policy for local, hosted and replay snapshots.
    pub fn redacted_for_user(
        mut self,
        user_id: &str,
        history: &crate::durable_state::DurableKernelStateStore,
    ) -> Result<Self, DaemonError> {
        self.room_workflows = super::RoomWorkflowInventory::project_with_history(
            &self.session,
            user_id,
            Some(history),
        )?;
        // Read before redaction: a sub-agent root is not in the redacted agent list.
        let session = &self.session;
        self.agent_tree_revs.retain(|root, _| {
            session
                .agents()
                .iter()
                .find(|agent| agent.id() == root)
                .is_some_and(|agent| {
                    session.can_view_tree_agent_owned_by(user_id, agent.owner_user_id())
                })
        });
        self.jobs
            .retain(|job| self.session.can_view_agent_work(user_id, &job.agent_id));
        self.processes
            .retain(|process| process.visible_to_user(&self.session, user_id));
        self.session = self
            .session
            .redacted_for_user_with_workflow_history(user_id, history)?;
        self.agent_activity = crate::boundary_helpers::redact_agent_activity_for_session(
            self.agent_activity,
            &self.session,
            user_id,
        );
        if self
            .provider_run
            .as_ref()
            .and_then(|run| run.agent_instance_id())
            .is_some_and(|agent_id| {
                !self
                    .session
                    .agents()
                    .iter()
                    .any(|agent| agent.id() == agent_id && agent.visible_in_freeform())
            })
        {
            self.provider_run = None;
        }
        Ok(self)
    }

    pub fn from_daemon_app(
        app: &mut DaemonApp,
        session_id: &str,
        last_event_id: u64,
    ) -> Result<Self, DaemonError> {
        Self::from_daemon_app_for_user(app, session_id, last_event_id, None)
    }

    pub fn from_daemon_app_for_user(
        app: &mut DaemonApp,
        session_id: &str,
        last_event_id: u64,
        unread_for_user_id: Option<&str>,
    ) -> Result<Self, DaemonError> {
        let mut session = app.session_state_store().get_session(session_id)?;
        let mut agents = app.agents().get_session_agents(session_id);
        clear_focus_on_stopped_deadline_agents(&app.durable_state_store(), session_id, &mut agents);
        session.set_agents(agents);
        session.project_room_interactions();
        app.project_session_runtime_view(&mut session);
        let provider_run = session
            .active_provider_run_id()
            .and_then(|provider_run_id| {
                app.providers()
                    .get_run(provider_run_id)
                    .ok()
                    .or_else(|| app.provider_run_projection_store().get(provider_run_id))
            });
        let prompt_activity = app.prompt_activity_store();
        let prompt_activity = prompt_activity.read();
        let active_turns = app.active_turn_store().snapshot();
        let completed_git_turn_snapshots = app.completed_git_turn_snapshot_store();
        let now_ms = crate::session::unix_epoch_ms();
        let mut agent_activity = agent_activity_for_session_projection(
            &session,
            |agent_id| {
                app.providers()
                    .get_run_for_agent(session.id(), agent_id)
                    .or_else(|| {
                        app.provider_run_projection_store()
                            .get_for_agent(session.id(), agent_id)
                    })
            },
            &prompt_activity,
            &active_turns,
            now_ms,
            unread_for_user_id,
            |agent_id| {
                completed_git_turn_snapshots.latest_projection_for_agent(session.id(), agent_id)
            },
        );
        drop(prompt_activity);
        floor_unattached_provider_waits(&mut agent_activity, app.started_at_ms(), now_ms);
        app.session_state_projection_store()
            .project_external_observed_activity(session.id(), &mut agent_activity);
        let processes = crate::runtime::process_resources::for_session(
            session_id,
            app.providers(),
            &app.room_terminals(),
        );
        super::annotate_waits(
            &mut agent_activity,
            &processes,
            &super::YieldedSources::of_room(
                &app.durable_state_store(),
                session_id,
                &app.agents().get_session_sub_agents(session_id),
            ),
            &super::SourceLabels::of_session(&session)
                .with_agents(&app.agents().list_agents())
                .with_kernel_names(
                    app.remote_relay_inventory_projection_store()
                        .kernel_display_names(),
                ),
        );
        annotate_deadline_ends(&mut agent_activity, &app.durable_state_store(), session_id)?;
        Ok(Self {
            jobs: Vec::new(),
            processes,
            room_workflows: super::RoomWorkflowInventory::project(
                &session,
                unread_for_user_id.unwrap_or(crate::session::DEFAULT_LOCAL_USER_ID),
            ),
            metadata: ProjectionMetadata::new(SESSION_SNAPSHOT_PROJECTION_VERSION, last_event_id),
            session,
            provider_run,
            agent_activity,
            agent_tree_revs: crate::agent::tree_rev::published_revs(session_id),
        })
    }
}

/// Agents stopped by a kernel deadline never project as `Focused` in Room or agent listings.
pub fn clear_focus_on_stopped_deadline_agents(
    store: &crate::durable_state::DurableKernelStateStore,
    session_id: &str,
    agents: &mut [crate::agent::AgentInstance],
) {
    let Ok(stopped) = store.stopped_deadline_agents(session_id) else {
        return;
    };
    if stopped.is_empty() {
        return;
    }
    for agent in agents {
        if agent.state() == AgentState::Focused && stopped.iter().any(|id| id == agent.id()) {
            agent.set_state(AgentState::Idle);
        }
    }
}

pub fn annotate_deadline_ends(
    activity: &mut BTreeMap<String, AgentRuntimeActivity>,
    store: &crate::durable_state::DurableKernelStateStore,
    room: &str,
) -> Result<(), DaemonError> {
    for agent in store.stopped_deadline_agents(room)? {
        if let Some(activity) = activity.get_mut(&agent) {
            activity.status = AgentRuntimeStatus::EndedDeadline;
            activity.busy = false;
            activity.prompt_status = AgentPromptRuntimeStatus::None;
            activity.active_turn = None;
            activity.active_prompt_count = 0;
            activity.queued_prompt_count = 0;
            activity.queued_prompt_controls.clear();
            activity.unread_idle_output = false;
            activity.waiting = false;
            activity.liveness = Default::default();
        }
    }
    Ok(())
}

pub fn agent_activity_for_session_projection(
    session: &RuntimeSession,
    provider_run_for_agent: impl Fn(&str) -> Option<RuntimeProviderRun>,
    prompt_activity: &BTreeMap<String, ActivePromptState>,
    active_turns: &BTreeMap<String, ActiveTurnState>,
    now_ms: u64,
    unread_for_user_id: Option<&str>,
    completed_turn_for_agent: impl Fn(
        &str,
    )
        -> Option<crate::git_observer::CompletedGitTurnActionProjection>,
) -> BTreeMap<String, AgentRuntimeActivity> {
    let mut activity = BTreeMap::new();

    for agent in session.agents() {
        let prompt_state = session.prompt_states().get(agent.id());
        let active_prompt = prompt_state.and_then(|state| state.active_prompt());
        let queued_prompt_count = prompt_state
            .map(|state| state.queued_prompts().len())
            .unwrap_or(0);
        let provider_run = provider_run_for_agent(agent.id());
        let provider_turn_activity =
            active_turn_for_session_agent(active_turns, session.id(), agent.id());
        let provider_prompt_activity = provider_turn_activity
            .and_then(|turn| prompt_activity.get(&turn.provider_run_id))
            .or_else(|| {
                provider_run
                    .as_ref()
                    .and_then(|run| prompt_activity.get(run.id()))
            });
        let prompt_status = match active_prompt.map(PromptQueueItem::status) {
            Some(PromptStatus::Cancelling) => AgentPromptRuntimeStatus::Cancelling,
            Some(PromptStatus::Dispatching) => AgentPromptRuntimeStatus::Dispatching,
            Some(PromptStatus::Running) => {
                let settlement_requested = provider_turn_activity
                    .map(|state| state.settlement_requested)
                    .or_else(|| provider_prompt_activity.map(|state| state.settlement_requested))
                    .unwrap_or(false);
                if settlement_requested {
                    AgentPromptRuntimeStatus::Settling
                } else {
                    AgentPromptRuntimeStatus::Running
                }
            }
            Some(PromptStatus::Queued) => AgentPromptRuntimeStatus::Queued,
            Some(PromptStatus::Completed) | Some(PromptStatus::Cancelled) | None => {
                if provider_turn_activity.is_some_and(|state| state.settlement_requested) {
                    AgentPromptRuntimeStatus::Settling
                } else if provider_turn_activity.is_some() {
                    AgentPromptRuntimeStatus::Running
                } else if queued_prompt_count > 0 {
                    AgentPromptRuntimeStatus::Queued
                } else {
                    AgentPromptRuntimeStatus::None
                }
            }
        };
        let provider_busy = provider_turn_activity.is_some()
            && provider_run.as_ref().is_none_or(|run| {
                matches!(
                    run.state(),
                    ProviderRunState::Starting | ProviderRunState::Running
                )
            });
        let active_turn = provider_turn_activity
            .map(|turn| {
                let active_prompt_for_turn = active_prompt
                    .filter(|prompt| prompt_matches_active_turn(prompt, &turn.prompt_id));
                let prompt_origin = active_prompt_for_turn
                    .map(PromptQueueItem::prompt_origin)
                    .or(turn.prompt_origin);
                let external_observed_id = active_prompt_for_turn
                    .and_then(PromptQueueItem::external_observed_id)
                    .or_else(|| turn.external_observed_id.clone());
                active_turn_projection(
                    turn.prompt_id.clone(),
                    Some(turn.provider_run_id.clone()),
                    active_prompt_for_turn
                        .map(|prompt| prompt.source_attachment_id().to_string())
                        .or_else(|| turn.source_attachment_id.clone()),
                    prompt_origin,
                    external_observed_id,
                    prompt_status.clone(),
                    AgentTurnRuntimePhase::from(&turn.phase),
                    Some(turn.started_at_ms),
                )
            })
            .or_else(|| {
                active_prompt.map(|prompt| {
                    active_turn_projection(
                        prompt.id().to_string(),
                        provider_run.as_ref().map(|run| run.id().to_string()),
                        Some(prompt.source_attachment_id().to_string()),
                        Some(prompt.prompt_origin()),
                        prompt.external_observed_id(),
                        prompt_status.clone(),
                        AgentTurnRuntimePhase::Accepted,
                        Some(prompt.created_at_ms()),
                    )
                })
            });
        let live = session.agent_live_status(agent.id());
        let prompt_busy = agent_prompt_runtime_status_is_active_prompt(&prompt_status);
        let status =
            if prompt_busy || provider_busy || live == crate::session::AgentLiveStatus::Working {
                AgentRuntimeStatus::Working
            } else if agent.state() == AgentState::Error {
                AgentRuntimeStatus::Error
            } else {
                AgentRuntimeStatus::Idle
            };
        let active_prompt_count = usize::from(
            agent_prompt_runtime_status_is_active_prompt(&prompt_status) || active_turn.is_some(),
        );
        let liveness = super::AgentLiveness::of_provider(
            &status,
            provider_run
                .as_ref()
                .map(RuntimeProviderRun::last_output_at_ms),
            // A managed leased turn may only have the prompt owner's admitted
            // state here. Its transition to Running is later than queue creation.
            provider_turn_activity
                .map(|turn| turn.started_at_ms)
                .or_else(|| active_prompt.map(PromptQueueItem::updated_at_ms)),
            provider_prompt_activity.and_then(ActivePromptState::running_tool),
            now_ms,
        );
        activity.insert(
            agent.id().to_string(),
            AgentRuntimeActivity {
                busy: status == AgentRuntimeStatus::Working,
                active_prompt_count,
                queued_prompt_count,
                unread_idle_output: status == AgentRuntimeStatus::Idle
                    && live == crate::session::AgentLiveStatus::Inactive
                    && unread_for_user_id.is_some_and(|user_id| {
                        session.agent_has_unread_output(user_id, agent.id())
                    }),
                waiting: status == AgentRuntimeStatus::Idle
                    && live == crate::session::AgentLiveStatus::Waiting,
                queued_prompt_controls: queued_prompt_controls_projection(
                    prompt_state,
                    active_turn.as_ref().and_then(|turn| turn.prompt_origin),
                ),
                status,
                prompt_status,
                active_turn,
                last_completed_turn: completed_turn_for_agent(agent.id()),
                liveness,
            },
        );
    }

    activity
}

/// Floors provider-wait clocks at `floor_ms` for `Working` agents that have no live provider run
/// attached (e.g., cold-restarted prompts restored before recovery launches a provider run).
pub fn floor_unattached_provider_waits(
    activity: &mut BTreeMap<String, AgentRuntimeActivity>,
    floor_ms: u64,
    now_ms: u64,
) {
    for entry in activity.values_mut() {
        if entry.status == AgentRuntimeStatus::Working
            && entry
                .active_turn
                .as_ref()
                .and_then(|turn| turn.provider_run_id.as_deref())
                .is_none()
        {
            entry.liveness.floor_provider_wait(floor_ms, now_ms);
        }
    }
}

pub fn active_turn_for_session_agent<'a>(
    active_turns: &'a BTreeMap<String, ActiveTurnState>,
    session_id: &str,
    agent_id: &str,
) -> Option<&'a ActiveTurnState> {
    active_turns
        .values()
        .filter(|turn| turn.session_id == session_id && turn.agent_id == agent_id)
        .max_by(|left, right| {
            left.started_at_ms
                .cmp(&right.started_at_ms)
                .then_with(|| left.provider_run_id.cmp(&right.provider_run_id))
        })
}

fn prompt_matches_active_turn(prompt: &PromptQueueItem, active_turn_prompt_id: &str) -> bool {
    prompt.id() == active_turn_prompt_id
        || prompt.pending_prompt_id() == Some(active_turn_prompt_id)
}

fn agent_prompt_runtime_status_is_active_prompt(status: &AgentPromptRuntimeStatus) -> bool {
    matches!(
        status,
        AgentPromptRuntimeStatus::Running
            | AgentPromptRuntimeStatus::Dispatching
            | AgentPromptRuntimeStatus::Cancelling
            | AgentPromptRuntimeStatus::Settling
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "Preserve the existing active_turn_projection operation signature and explicit context arguments"
)]
fn active_turn_projection(
    prompt_id: String,
    provider_run_id: Option<String>,
    source_attachment_id: Option<String>,
    prompt_origin: Option<PromptOrigin>,
    external_observed_id: Option<crate::history::ExternalProviderObservedId>,
    status: AgentPromptRuntimeStatus,
    phase: AgentTurnRuntimePhase,
    started_at_ms: Option<u64>,
) -> AgentActiveTurnProjection {
    let external = external_observed_id;
    AgentActiveTurnProjection {
        prompt_id,
        provider_run_id,
        source_attachment_id,
        prompt_origin,
        external_provider: external.as_ref().map(|metadata| metadata.provider.clone()),
        external_provider_session_id: external
            .as_ref()
            .map(|metadata| metadata.provider_session_id.clone()),
        external_provider_turn_id: external.map(|metadata| metadata.provider_turn_id),
        status,
        phase,
        started_at_ms,
    }
}

impl From<&ActiveTurnPhase> for AgentTurnRuntimePhase {
    fn from(value: &ActiveTurnPhase) -> Self {
        match value {
            ActiveTurnPhase::Accepted => Self::Accepted,
            ActiveTurnPhase::AwaitingFirstOutput => Self::AwaitingFirstOutput,
            ActiveTurnPhase::Thinking => Self::Thinking,
            ActiveTurnPhase::Streaming => Self::Streaming,
            ActiveTurnPhase::Settling => Self::Settling,
        }
    }
}

#[cfg(test)]
mod tests;
