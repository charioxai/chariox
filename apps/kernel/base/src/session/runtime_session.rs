// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::agent::AgentInstance;
use crate::provider::ExternalProviderImportMetadata;

use super::agent_triggers::{AgentTrigger, AgentTriggers, TriggerDelivery, TriggerDeliveryState};
use super::metaagent_task::{MetaagentTask, MetaagentTaskStatus};
use super::project_id::ProjectId;
#[cfg(any(test, feature = "test-support"))]
use super::prompt_queue::PromptSubmissionOutcome;
use super::prompt_queue::{AgentPromptState, DurablePromptPrivateState, PromptQueueItem};
use super::prompt_runtime::PromptRuntimeState;
use super::queued_metaagent_task::QueuedMetaagentTask;
use super::room_setup::RoomSetupState;
use super::runtime_interactions::RuntimeInteraction;
use super::runtime_worktrees::{RuntimeWorktreeAssignment, WorktreeIsolationMode};
use super::session_config::SessionConfigState;
use super::session_identity::{
    default_session_members, default_session_owner_user_id, CollaborationLevel,
    SessionAgentDefaults, SessionInvite, SessionMember,
};
use super::session_lifecycle::{
    KernelRestartReconciliation, SchedulerState, SessionExecutionMode, SessionStatus,
};
use super::types::unix_epoch_ms;
use super::workflow_definition::WorkflowDefinition;
use super::workflow_diagnostics::{
    WorkflowConsole, WorkflowFailureCause, WorkflowFailureEvent, WorkflowFailureKind,
};
use super::workflow_instances::{
    WorkflowEndpointRuntimeInstance, WorkflowEndpointRuntimeInstanceStatus,
};
use super::workflow_publication::{
    WorkflowEventDeliveryReceipt, WorkflowPublicationDefinition, WorkflowPublicationSnapshot,
};
use super::workflow_run_records::WorkflowNodeRun;
use super::workflow_runs::WorkflowRun;
use super::workflow_scheduling::{
    WorkflowPromptQueueDefinition, WorkflowQueuedPrompt, WorkflowQueuedPromptStatus,
    WorkflowScheduleDefinition, WorkflowWatchdogDefinition,
};
use super::workflow_turns::{WorkflowNodeRunStatus, WorkflowRunStatus};
use super::workspace_links::WorkspaceLinkDefinition;

mod ended_room;
mod projection;
mod workflow_visibility;
mod workflows;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCollaborationAgentCounts {
    pub owned_agent_count: usize,
    pub other_user_agent_count: usize,
    pub total_agent_count: usize,
    pub collaborator_count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentOutputReadState {
    latest_output_sequence: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    seen_sequences_by_user: BTreeMap<String, u64>,
    #[serde(skip)]
    latest_unsequenced_output: u64,
    #[serde(skip)]
    seen_unsequenced_by_user: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct WorkflowPublicationState {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    workflow_publications: Vec<WorkflowPublicationDefinition>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    workflow_publication_snapshots: BTreeMap<String, WorkflowPublicationSnapshot>,
    // Delivery receipts are normalized in durable_event_delivery_receipts. Keep legacy
    // deserialization for migration, but never duplicate the receipt cache into session payloads.
    #[serde(default, skip_serializing)]
    workflow_event_delivery_receipts: BTreeMap<String, WorkflowEventDeliveryReceipt>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DurableWorkflowHotState {
    pub workflows: Vec<WorkflowDefinition>,
    pub workflow_prompt_queues: Vec<WorkflowPromptQueueDefinition>,
    pub workflow_queued_prompts: VecDeque<WorkflowQueuedPrompt>,
    pub workflow_runtime_instances: Vec<WorkflowEndpointRuntimeInstance>,
    pub workflow_schedules: Vec<WorkflowScheduleDefinition>,
    pub workflow_consoles: Vec<WorkflowConsole>,
    pub workflow_publications: Vec<WorkflowPublicationDefinition>,
    pub workflow_publication_snapshots: BTreeMap<String, WorkflowPublicationSnapshot>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineApprovalReceipt {
    pub id: String,
    pub shown_in_agent_id: Option<String>,
    pub message: String,
    pub state: MachineApprovalReceiptState,
    pub expires_at_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MachineApprovalReceiptState {
    Approving,
    Sent,
    Expired,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSubscriptionError {
    pub agent_id: String,
    pub subscription_id: String,
    pub health: crate::local::NotificationSubscriptionHealth,
}

/// The order in which copies of Rooms read their live state: a later read has a higher number.
/// Copies are published by many tasks, so an older read can arrive after a newer one.
pub(crate) fn next_read_order() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Where the live state of a copy stands in that order, for the publisher to compare.
#[derive(Debug, Clone, Copy, Default)]
struct LiveStateOrder {
    /// The read of the prompts, and the run they project, from the prompt owner. `None`: the
    /// copy did not read them there, or changed them since.
    turn: Option<u64>,
    /// The reads of the waits from the database, one each; `None`: not read. Only a snapshot reads
    /// them: the stored Room keeps none, and "read, and there are none" is not "not read".
    tasks: Option<u64>,
    messages: Option<u64>,
    wakes: Option<u64>,
    workers: Option<u64>,
    processes: Option<u64>,
    /// The last change of the question cards, which the stored Room holds.
    cards: u64,
}

/// The one live status of an agent, shared across the Room list, Room totals,
/// assistant view, agent pane, sub-agent tree, and app broker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentLiveStatus {
    /// A prompt is running, or its start is already accepted and on its way.
    Working,
    /// Something stands that will start the agent by itself.
    Waiting,
    /// Neither working nor waiting (`done` if unread output exists, else `idle`).
    Inactive,
}

/// How a copy was made is not part of the Room's value.
impl PartialEq for LiveStateOrder {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for LiveStateOrder {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeSession {
    id: String,
    project_id: ProjectId,
    alias: Option<String>,
    #[serde(default, skip_serializing_if = "crate::session::is_false")]
    pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pinned_at_ms: Option<u64>,
    workspace_id: String,
    worktree_id: String,
    #[serde(default = "default_session_owner_user_id")]
    owner_user_id: String,
    #[serde(default = "default_session_members")]
    members: Vec<SessionMember>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    invites: Vec<SessionInvite>,
    host_machine_id: String,
    host_daemon_id: String,
    created_at_ms: u64,
    last_used_at_ms: Option<u64>,
    #[serde(default)]
    last_activity_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_prompt_sent_at_ms: Option<u64>,
    execution_mode: SessionExecutionMode,
    status: SessionStatus,
    #[serde(default, skip_serializing_if = "crate::session::is_false")]
    hidden: bool,
    /// Row 1134: set on the hidden Room that hosts an assistant's thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    assistant: Option<super::SessionAssistant>,
    /// The agent that created this Room through its Room tools; only it, and the agents above it, may delete the Room.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created_by_agent_id: Option<String>,
    #[serde(default)]
    agent_defaults: SessionAgentDefaults,
    active_provider_run_id: Option<String>,
    focused_agent_id: Option<String>,
    /// Shared on copy: a Room with many agents is read far more often than it changes.
    agents: Arc<Vec<AgentInstance>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    collaboration_agent_counts: Option<SessionCollaborationAgentCounts>,
    #[serde(skip)]
    attachment_ids: BTreeSet<String>,
    #[serde(skip)]
    attachment_revision: u64,
    #[serde(default)]
    connected_cli_count: usize,
    #[serde(flatten)]
    prompt_runtime: PromptRuntimeState,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    active_interactions: Vec<RuntimeInteraction>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    notification_errors: Vec<AgentSubscriptionError>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    machine_approval_receipts: Vec<MachineApprovalReceipt>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    metaagent_tasks: Vec<MetaagentTask>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        with = "crate::durable_state::agent_lifecycle::work_rows"
    )]
    agent_work: Arc<Vec<crate::durable_state::agent_lifecycle::AgentTaskExecution>>,
    /// Parents in this Room whose running children make them Waiting once their own turn ends,
    /// computed from `agent_liveness::parents_with_running_child_waits` when the snapshot is built.
    #[serde(skip)]
    agents_waiting_on_children: Arc<BTreeSet<String>>,
    /// Agents in this Room with a pending non-quiet wake or urgent message in `agent_inbox`
    /// that will start a turn on delivery.
    #[serde(skip)]
    agents_with_pending_wakes: Arc<BTreeSet<String>>,
    /// Agents in this Room with an in-flight `submitting` inbox delivery whose turn start is underway.
    #[serde(skip)]
    agents_with_submitting_inbox: Arc<BTreeSet<String>>,
    /// Agents in this Room currently blocked on a live `chariox.agents.run` worker wait.
    #[serde(skip)]
    agents_waiting_on_workers: Arc<BTreeSet<String>>,
    /// Agents in this Room with a held or paused command in `process_resources`.
    #[serde(skip)]
    agents_waiting_on_processes: Arc<BTreeSet<String>>,
    /// Protocol 460: live sudo windows projected for every client's status row.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sudo_windows: Vec<crate::local::KernelSudoTurn>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        with = "crate::durable_state::agent_lifecycle::work_rows"
    )]
    agent_wakes: Arc<Vec<crate::durable_state::agent_lifecycle::AgentWake>>,
    /// Messages from other agents waiting for their recipients' next turn, projected from the inbox; never stored.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    queued_agent_messages: Arc<Vec<super::QueuedAgentMessage>>,
    #[serde(skip)]
    order: LiveStateOrder,
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    queued_metaagent_tasks: VecDeque<QueuedMetaagentTask>,
    #[serde(default, skip_serializing_if = "AgentTriggers::is_empty")]
    agent_triggers: AgentTriggers,
    /// Trigger firings the provider did not confirm, newest last.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    trigger_deliveries: Vec<TriggerDelivery>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    agent_output_read_state: Arc<BTreeMap<String, AgentOutputReadState>>,
    config_state: SessionConfigState,
    worktree_assignments: Vec<RuntimeWorktreeAssignment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    workflows: Vec<WorkflowDefinition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    workflow_runs: Vec<WorkflowRun>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    workflow_runtime_instances: Vec<WorkflowEndpointRuntimeInstance>,
    /// Workflow runs whose provider prompt has been removed and is completing
    /// its post-provider settlement. This is process-local coordination state:
    /// on restart the durable prompt/run projection is reconciled normally.
    #[serde(skip)]
    settling_workflow_run_counts: BTreeMap<String, usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    workflow_prompt_queues: Vec<WorkflowPromptQueueDefinition>,
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    workflow_queued_prompts: VecDeque<WorkflowQueuedPrompt>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    workflow_schedules: Vec<WorkflowScheduleDefinition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    workflow_consoles: Vec<WorkflowConsole>,
    #[serde(flatten)]
    workflow_publication_state: Box<WorkflowPublicationState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    workspace_links: Vec<WorkspaceLinkDefinition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    external_provider_imports: Vec<ExternalProviderImportMetadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workspace_live_sync_mode: Option<crate::config::WorkspaceLiveSyncMode>,
    /// Setup steps of a new Room, projected from the kernel's durable setup store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    room_setup: Option<RoomSetupState>,
}

impl RuntimeSession {
    pub fn agent_tasks(&self) -> &[crate::durable_state::agent_lifecycle::AgentTaskExecution] {
        &self.agent_work
    }
    pub fn set_agent_tasks(
        &mut self,
        tasks: Vec<crate::durable_state::agent_lifecycle::AgentTaskExecution>,
    ) {
        self.order.tasks = Some(next_read_order());
        self.agent_work = Arc::new(
            tasks
                .into_iter()
                .map(|mut task| {
                    task.reason = crate::terminal::public_task_failure_reason(&task.reason);
                    task
                })
                .collect(),
        );
    }
    pub fn agents_waiting_on_children(&self) -> &BTreeSet<String> {
        &self.agents_waiting_on_children
    }
    pub fn set_agents_waiting_on_children(&mut self, waiting: BTreeSet<String>) {
        self.agents_waiting_on_children = Arc::new(waiting);
    }
    pub fn set_inbox_delivery_agents(
        &mut self,
        pending_wakes: BTreeSet<String>,
        submitting: BTreeSet<String>,
    ) {
        self.order.messages = Some(next_read_order());
        self.agents_with_pending_wakes = Arc::new(pending_wakes);
        self.agents_with_submitting_inbox = Arc::new(submitting);
    }
    pub fn set_agents_waiting_on_workers(&mut self, waiting: BTreeSet<String>) {
        self.order.workers = Some(next_read_order());
        self.agents_waiting_on_workers = Arc::new(waiting);
    }
    pub fn set_agents_waiting_on_processes(&mut self, waiting: BTreeSet<String>) {
        self.order.processes = Some(next_read_order());
        self.agents_waiting_on_processes = Arc::new(waiting);
    }
    pub fn set_sudo_windows(&mut self, windows: Vec<crate::local::KernelSudoTurn>) {
        self.sudo_windows = windows;
    }
    pub fn sudo_windows(&self) -> &[crate::local::KernelSudoTurn] {
        &self.sudo_windows
    }
    pub fn set_room_setup(&mut self, room_setup: Option<RoomSetupState>) {
        self.room_setup = room_setup;
    }
    pub fn room_setup(&self) -> Option<&RoomSetupState> {
        self.room_setup.as_ref()
    }
    pub fn queued_agent_messages(&self) -> &[super::QueuedAgentMessage] {
        &self.queued_agent_messages
    }
    pub fn set_queued_agent_messages(&mut self, messages: Vec<super::QueuedAgentMessage>) {
        self.order.messages = Some(next_read_order());
        self.queued_agent_messages = Arc::new(messages);
    }
    /// Where a snapshot's three reads of the waits stand among all reads, each on its own: it is
    /// published after the last of them, and another may be built whole between two.
    pub fn set_agent_work_read_orders(&mut self, tasks: u64, messages: u64, wakes: u64) {
        self.order.tasks = Some(tasks);
        self.order.messages = Some(messages);
        self.order.wakes = Some(wakes);
    }
    pub(crate) fn set_turn_state_read(&mut self, order: u64) {
        self.order.turn = Some(order);
    }
    pub fn agent_wakes(&self) -> &[crate::durable_state::agent_lifecycle::AgentWake] {
        &self.agent_wakes
    }
    pub fn set_agent_wakes(
        &mut self,
        wakes: Vec<crate::durable_state::agent_lifecycle::AgentWake>,
    ) {
        self.order.wakes = Some(next_read_order());
        self.agent_wakes = Arc::new(wakes);
    }

    /// What the copy published before this one knows better stays. A copy that did not read what
    /// its agents wait on, or read it earlier, takes the published waits: publishing the stored
    /// Room, or a snapshot that arrives late, must not show a waiting agent as idle or done, nor
    /// bring an ended wait back. Turn state read earlier than the published one is not published
    /// either: it would hide a turn that began since, or show one that ended. The same holds for
    /// question cards changed since. Reads nothing.
    pub(crate) fn keep_newer_state_of(&mut self, published: &Self) {
        let theirs = published.order;
        match (self.order.turn, theirs.turn) {
            (Some(mine), Some(newer)) if mine < newer => {
                self.prompt_runtime = published.prompt_runtime.clone();
                self.active_provider_run_id = published.active_provider_run_id.clone();
                self.order.turn = theirs.turn;
            }
            // Its turn state is published as before; older reads still lose to the last one.
            (None, _) => self.order.turn = theirs.turn,
            _ => {}
        }
        let stale = |mine: Option<u64>, newer: Option<u64>, empty: bool| match mine {
            Some(mine) => newer.is_some_and(|newer| mine < newer),
            None => empty,
        };
        if stale(self.order.tasks, theirs.tasks, self.agent_work.is_empty()) {
            self.agent_work = Arc::clone(&published.agent_work);
            self.agents_waiting_on_children = Arc::clone(&published.agents_waiting_on_children);
            self.order.tasks = theirs.tasks;
        }
        if stale(self.order.wakes, theirs.wakes, self.agent_wakes.is_empty()) {
            self.agent_wakes = Arc::clone(&published.agent_wakes);
            self.order.wakes = theirs.wakes;
        }
        if stale(
            self.order.messages,
            theirs.messages,
            self.queued_agent_messages.is_empty()
                && self.agents_with_pending_wakes.is_empty()
                && self.agents_with_submitting_inbox.is_empty(),
        ) {
            self.queued_agent_messages = Arc::clone(&published.queued_agent_messages);
            self.agents_with_pending_wakes = Arc::clone(&published.agents_with_pending_wakes);
            self.agents_with_submitting_inbox = Arc::clone(&published.agents_with_submitting_inbox);
            self.order.messages = theirs.messages;
        }
        if stale(
            self.order.workers,
            theirs.workers,
            self.agents_waiting_on_workers.is_empty(),
        ) {
            self.agents_waiting_on_workers = Arc::clone(&published.agents_waiting_on_workers);
            self.order.workers = theirs.workers;
        }
        if stale(
            self.order.processes,
            theirs.processes,
            self.agents_waiting_on_processes.is_empty(),
        ) {
            self.agents_waiting_on_processes = Arc::clone(&published.agents_waiting_on_processes);
            self.order.processes = theirs.processes;
        }
        if self.order.cards < theirs.cards {
            self.active_interactions = published.active_interactions.clone();
            self.order.cards = theirs.cards;
        }
    }

    /// The question cards of the stored Room changed: copies taken before hold older ones.
    pub(crate) fn note_cards_changed(&mut self) {
        self.order.cards = next_read_order();
    }

    pub fn durable_workflow_hot_state(&self) -> DurableWorkflowHotState {
        DurableWorkflowHotState {
            workflows: self.workflows.clone(),
            workflow_prompt_queues: self.workflow_prompt_queues.clone(),
            workflow_queued_prompts: self.workflow_queued_prompts.clone(),
            workflow_runtime_instances: self.workflow_runtime_instances.clone(),
            workflow_schedules: self.workflow_schedules.clone(),
            workflow_consoles: self.workflow_consoles.clone(),
            workflow_publications: self
                .workflow_publication_state
                .workflow_publications
                .clone(),
            workflow_publication_snapshots: self
                .workflow_publication_state
                .workflow_publication_snapshots
                .clone(),
        }
    }

    pub fn restore_durable_workflow_hot_state(&mut self, state: DurableWorkflowHotState) {
        self.workflows = state.workflows;
        self.workflow_prompt_queues = state.workflow_prompt_queues;
        self.workflow_queued_prompts = state.workflow_queued_prompts;
        self.workflow_runtime_instances = state.workflow_runtime_instances;
        self.workflow_schedules = state.workflow_schedules;
        self.workflow_consoles = state.workflow_consoles;
        self.workflow_publication_state.workflow_publications = state.workflow_publications;
        for publication in &mut self.workflow_publication_state.workflow_publications {
            publication.clear_stale_running_status_on_restore();
        }
        self.workflow_publication_state
            .workflow_publication_snapshots = state.workflow_publication_snapshots;
    }

    pub fn durable_prompt_private_states(&self) -> Vec<DurablePromptPrivateState> {
        let mut states = self.prompt_runtime.durable_private_states(&self.id);
        states.extend(
            self.queued_metaagent_tasks
                .iter()
                .filter_map(|task| task.durable_skill_intent(&self.id)),
        );
        states
    }

    pub fn restore_durable_prompt_private_states(&mut self, states: &[DurablePromptPrivateState]) {
        self.prompt_runtime.restore_durable_private_states(states);
        for task in &mut self.queued_metaagent_tasks {
            if let Some(state) = states
                .iter()
                .find(|state| state.session_id == self.id && state.prompt_id == task.id())
            {
                task.restore_skill_intent(state);
            }
        }
        self.prompt_runtime
            .refresh_after_focus_change(self.focused_agent_id.as_deref());
    }

    pub fn new(
        id: impl Into<String>,
        project_id: ProjectId,
        alias: Option<String>,
        workspace_id: impl Into<String>,
        worktree_id: impl Into<String>,
        host_machine_id: impl Into<String>,
        host_daemon_id: impl Into<String>,
    ) -> Self {
        let id = id.into();
        let worktree_id = worktree_id.into();
        let now = unix_epoch_ms();

        Self {
            id: id.clone(),
            project_id,
            alias,
            workspace_id: workspace_id.into(),
            worktree_id: worktree_id.clone(),
            owner_user_id: default_session_owner_user_id(),
            members: default_session_members(),
            invites: Vec::new(),
            host_machine_id: host_machine_id.into(),
            host_daemon_id: host_daemon_id.into(),
            created_at_ms: now,
            last_used_at_ms: Some(now),
            last_activity_at_ms: now,
            last_prompt_sent_at_ms: None,
            execution_mode: SessionExecutionMode::SingleAgent,
            status: SessionStatus::Created,
            hidden: false,
            assistant: None,
            created_by_agent_id: None,
            agent_defaults: SessionAgentDefaults::default(),
            active_provider_run_id: None,
            focused_agent_id: None,
            agents: Arc::default(),
            collaboration_agent_counts: None,
            attachment_ids: BTreeSet::new(),
            attachment_revision: 0,
            connected_cli_count: 0,
            prompt_runtime: PromptRuntimeState::default(),
            active_interactions: Vec::new(),
            notification_errors: Vec::new(),
            machine_approval_receipts: Vec::new(),
            metaagent_tasks: Vec::new(),
            agent_work: Arc::default(),
            agents_waiting_on_children: Arc::default(),
            agents_with_pending_wakes: Arc::default(),
            agents_with_submitting_inbox: Arc::default(),
            agents_waiting_on_workers: Arc::default(),
            agents_waiting_on_processes: Arc::default(),
            sudo_windows: Vec::new(),
            agent_wakes: Arc::default(),
            queued_agent_messages: Arc::default(),
            order: LiveStateOrder::default(),
            queued_metaagent_tasks: VecDeque::new(),
            agent_triggers: AgentTriggers::default(),
            trigger_deliveries: Vec::new(),
            agent_output_read_state: Arc::default(),
            pinned: false,
            pinned_at_ms: None,
            config_state: SessionConfigState::default(),
            worktree_assignments: vec![RuntimeWorktreeAssignment::new(
                format!("worktree-assignment-{id}-1"),
                worktree_id,
                format!("session/{id}"),
                WorktreeIsolationMode::SharedSession,
            )],
            workflows: Vec::new(),
            workflow_runs: Vec::new(),
            workflow_runtime_instances: Vec::new(),
            settling_workflow_run_counts: BTreeMap::new(),
            workflow_prompt_queues: Vec::new(),
            workflow_queued_prompts: VecDeque::new(),
            workflow_schedules: Vec::new(),
            workflow_consoles: Vec::new(),
            workflow_publication_state: Box::default(),
            workspace_links: Vec::new(),
            external_provider_imports: Vec::new(),
            workspace_live_sync_mode: None,
            room_setup: None,
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn project_id(&self) -> &str {
        self.project_id.as_str()
    }

    pub fn project(&self) -> &ProjectId {
        &self.project_id
    }

    /// A hidden backing Room adopts the Project its lease imported; a visible Room never changes Project this way.
    pub fn join_leased_project(&mut self, project_id: ProjectId) {
        debug_assert!(self.hidden);
        self.project_id = project_id;
    }

    pub fn migrate_default_project_scope(
        &mut self,
        workspace_id: impl Into<String>,
        project_id: ProjectId,
        alias: Option<String>,
    ) {
        debug_assert!(!self.hidden);
        self.workspace_id = workspace_id.into();
        self.project_id = project_id;
        self.alias = alias;
    }

    pub fn agent_triggers(&self) -> &[AgentTrigger] {
        &self.agent_triggers.0
    }

    pub fn agent_triggers_mut(&mut self) -> &mut Vec<AgentTrigger> {
        &mut self.agent_triggers.0
    }

    /// Row 2000: an agent gets no key of any address, whichever Room it asks about.
    pub fn forget_address_keys(&mut self) {
        for trigger in self.agent_triggers_mut() {
            trigger.forget_address_key();
        }
    }

    pub fn add_agent_trigger(&mut self, trigger: AgentTrigger) -> AgentTrigger {
        self.agent_triggers.0.push(trigger.clone());
        trigger
    }

    pub fn remove_agent_trigger(&mut self, trigger_id: &str) -> Option<AgentTrigger> {
        let index = self
            .agent_triggers
            .0
            .iter()
            .position(|trigger| trigger.id() == trigger_id)?;
        Some(self.agent_triggers.0.remove(index))
    }

    pub fn trigger_deliveries(&self) -> &[TriggerDelivery] {
        &self.trigger_deliveries
    }

    /// Keeps the first record of a firing, so recovery can run more than once.
    pub fn note_unconfirmed_trigger_delivery(&mut self, delivery: TriggerDelivery) {
        const KEPT_DELIVERIES: usize = 32;
        if self
            .trigger_deliveries
            .iter()
            .any(|known| known.prompt_id() == delivery.prompt_id())
        {
            return;
        }
        self.trigger_deliveries.push(delivery);
        if self.trigger_deliveries.len() > KEPT_DELIVERIES {
            self.trigger_deliveries.remove(0);
        }
    }

    /// Moves a delivery between its two states; `None` when it was not in `from`.
    pub fn move_trigger_delivery(
        &mut self,
        prompt_id: &str,
        from: TriggerDeliveryState,
        to: TriggerDeliveryState,
    ) -> Option<TriggerDelivery> {
        let delivery = self
            .trigger_deliveries
            .iter_mut()
            .find(|delivery| delivery.prompt_id() == prompt_id && delivery.state() == from)?;
        delivery.set_state(to);
        Some(delivery.clone())
    }

    pub fn remove_agent_triggers_for_agent(&mut self, agent_id: &str) -> Vec<AgentTrigger> {
        let (removed, kept) = std::mem::take(&mut self.agent_triggers.0)
            .into_iter()
            .partition(|trigger| trigger.agent_id() == agent_id);
        self.agent_triggers.0 = kept;
        removed
    }

    pub fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    pub fn alias(&self) -> Option<&str> {
        self.alias.as_deref()
    }

    pub fn set_alias(&mut self, alias: Option<String>) {
        self.alias = alias;
    }

    pub fn worktree_id(&self) -> &str {
        &self.worktree_id
    }

    pub fn pinned(&self) -> bool {
        self.pinned
    }

    pub fn pinned_at_ms(&self) -> Option<u64> {
        self.pinned_at_ms
    }

    pub fn set_pinned(&mut self, pinned: bool) {
        if self.pinned != pinned {
            self.pinned_at_ms = pinned.then(super::unix_epoch_ms);
            self.pinned = pinned;
        }
    }

    pub fn owner_user_id(&self) -> &str {
        &self.owner_user_id
    }

    pub fn set_owner_user_id(&mut self, owner_user_id: impl Into<String>) {
        let owner_user_id = owner_user_id.into();
        self.owner_user_id = owner_user_id.clone();
        self.members = vec![SessionMember::new(
            owner_user_id,
            0,
            None,
            CollaborationLevel::Private,
        )];
    }

    /// MP-08/MP-10/MP-11: enrollment identifies the existing OS owner.
    pub fn change_owner(&mut self, old: &str, owner: &str) {
        if self.owner_user_id != old {
            return;
        }
        self.owner_user_id = owner.into();
        self.members.retain(|member| member.user_id() != owner);
        for member in &mut self.members {
            if member.user_id() == old {
                *member = SessionMember::new(
                    owner,
                    member.joined_at_ms(),
                    member.invited_by_user_id().map(str::to_owned),
                    member.collaboration_level(),
                );
            }
        }
        for agent in Arc::make_mut(&mut self.agents) {
            if agent.owner_user_id() == old {
                agent.set_owner_user_id(owner);
            }
        }
        for trigger in &mut self.agent_triggers.0 {
            trigger.change_owner(old, owner);
        }
        for window in &mut self.sudo_windows {
            if window.owner_user_id == old {
                window.owner_user_id = owner.into();
            }
        }
        for workflow in &mut self.workflows {
            workflow.change_owner(old, owner);
        }
        for publication in &mut self.workflow_publication_state.workflow_publications {
            publication.change_owner(old, owner);
        }
    }

    pub fn members(&self) -> &[SessionMember] {
        &self.members
    }

    pub fn invites(&self) -> &[SessionInvite] {
        &self.invites
    }

    pub fn has_member(&self, user_id: &str) -> bool {
        self.members
            .iter()
            .any(|member| member.user_id() == user_id)
    }

    pub fn collaboration_level_for_user(&self, user_id: &str) -> Option<CollaborationLevel> {
        self.members
            .iter()
            .find(|member| member.user_id() == user_id)
            .map(|member| member.collaboration_level())
    }

    /// Whether `viewer` may see an agent of `agent_owner_user_id` in a sub-agent tree: their own
    /// agent, or any agent once they can view agent traces. `ListDescendants` keeps the nodes this
    /// allows, and `agent_tree_changed` goes to the viewers it allows for the tree's root.
    pub fn can_view_tree_agent_owned_by(&self, viewer: &str, agent_owner_user_id: &str) -> bool {
        agent_owner_user_id == viewer
            || self
                .collaboration_level_for_user(viewer)
                .is_some_and(|level| level.can_view_agent_trace())
    }

    /// Whether `viewer` may see processes and jobs owned by `agent_id` in this Room: any
    /// unarchived freeform Room agent or sub-agent in this Room that `viewer` may see in the tree.
    pub fn can_view_agent_work(&self, viewer: &str, agent_id: &str) -> bool {
        self.agents().iter().any(|agent| {
            agent.id() == agent_id
                && agent.visible_in_freeform()
                && self.can_view_tree_agent_owned_by(viewer, agent.owner_user_id())
        })
    }

    pub fn can_prompt_agent_owned_by(
        &self,
        caller_user_id: &str,
        agent_owner_user_id: &str,
    ) -> bool {
        caller_user_id == agent_owner_user_id
            || self
                .collaboration_level_for_user(caller_user_id)
                .is_some_and(|level| level.can_prompt_agent_directly())
    }

    pub fn add_member(
        &mut self,
        user_id: impl Into<String>,
        invited_by_user_id: Option<String>,
        collaboration_level: CollaborationLevel,
    ) -> SessionMember {
        let user_id = user_id.into();
        if let Some(member) = self
            .members
            .iter()
            .find(|member| member.user_id() == user_id)
            .cloned()
        {
            return member;
        }
        let member = SessionMember::new(
            user_id,
            unix_epoch_ms(),
            invited_by_user_id,
            collaboration_level,
        );
        self.members.push(member.clone());
        member
    }

    pub fn add_invite(&mut self, invite: SessionInvite) -> SessionInvite {
        self.invites.push(invite.clone());
        invite
    }

    pub fn invite_mut(&mut self, invite_id: &str) -> Option<&mut SessionInvite> {
        self.invites
            .iter_mut()
            .find(|invite| invite.invite_id() == invite_id)
    }

    pub fn invite(&self, invite_id: &str) -> Option<&SessionInvite> {
        self.invites
            .iter()
            .find(|invite| invite.invite_id() == invite_id)
    }

    pub fn host_machine_id(&self) -> &str {
        &self.host_machine_id
    }

    pub fn host_daemon_id(&self) -> &str {
        &self.host_daemon_id
    }

    pub fn created_at_ms(&self) -> u64 {
        self.created_at_ms
    }

    pub fn last_activity_at_ms(&self) -> u64 {
        self.last_activity_at_ms
    }

    /// Only semantic session work calls this; focus and presence keep using `touch`.
    pub fn note_activity_at(&mut self, timestamp_ms: u64) {
        self.last_activity_at_ms = self.last_activity_at_ms.max(timestamp_ms);
    }

    pub fn last_used_at_ms(&self) -> Option<u64> {
        self.last_used_at_ms
    }

    pub fn last_prompt_sent_at_ms(&self) -> Option<u64> {
        self.last_prompt_sent_at_ms
    }

    pub fn status(&self) -> SessionStatus {
        self.status
    }

    /// An ended session (its agents were removed when it ended) gets a default
    /// agent back when a client reopens it. Any other session with no agents
    /// is empty because a person deleted them (a new session is created with
    /// its default agent): attaching (a page load, a reconnect) never creates,
    /// and so never focuses, an agent there.
    pub fn attach_creates_default_agent(&self) -> bool {
        self.status == SessionStatus::Ended
    }

    pub fn is_hidden(&self) -> bool {
        self.hidden
    }

    pub fn assistant(&self) -> Option<&super::SessionAssistant> {
        self.assistant.as_ref()
    }

    /// Helpers share the hidden Room but only its root acts as the assistant.
    pub fn is_assistant_agent(&self, agent: &AgentInstance) -> bool {
        self.assistant.is_some() && agent.session_id() == self.id() && !agent.is_sub_agent()
    }

    pub fn assistant_mut(&mut self) -> Option<&mut super::SessionAssistant> {
        self.assistant.as_mut()
    }

    pub fn set_assistant(&mut self, assistant: Option<super::SessionAssistant>) {
        self.assistant = assistant;
    }

    pub fn set_hidden(&mut self, hidden: bool) {
        self.hidden = hidden;
    }

    pub fn created_by_agent_id(&self) -> Option<&str> {
        self.created_by_agent_id.as_deref()
    }

    pub fn set_created_by_agent_id(&mut self, agent_id: Option<String>) {
        self.created_by_agent_id = agent_id;
    }

    pub fn agent_defaults(&self) -> &SessionAgentDefaults {
        &self.agent_defaults
    }

    pub fn set_agent_defaults(&mut self, agent_defaults: SessionAgentDefaults) {
        self.agent_defaults = agent_defaults;
    }

    pub fn execution_mode(&self) -> SessionExecutionMode {
        self.execution_mode
    }

    pub fn active_provider_run_id(&self) -> Option<&str> {
        self.active_provider_run_id.as_deref()
    }

    pub fn focused_agent_id(&self) -> Option<&str> {
        self.focused_agent_id.as_deref()
    }

    pub fn agents(&self) -> &[AgentInstance] {
        &self.agents
    }

    pub fn set_agents(&mut self, agents: Vec<AgentInstance>) {
        self.agents = Arc::new(agents);
        self.collaboration_agent_counts = None;
    }

    /// Projects runtime activity onto agents in place while preserving
    /// `collaboration_agent_counts` on redacted read copies.
    pub fn apply_projected_agent_activity(
        &mut self,
        activity: &BTreeMap<String, crate::runtime::projection::AgentRuntimeActivity>,
    ) {
        crate::runtime::projection::apply_runtime_activity_to_agents(
            Arc::make_mut(&mut self.agents).as_mut_slice(),
            activity,
        );
    }

    pub fn collaboration_agent_counts(&self) -> Option<&SessionCollaborationAgentCounts> {
        self.collaboration_agent_counts.as_ref()
    }

    pub fn redacted_for_user(self, user_id: &str) -> Self {
        projection::redacted_for_user(self, user_id)
    }

    pub fn note_agent_output_sequence(&mut self, agent_id: &str, sequence: u64) -> bool {
        if sequence == 0 {
            return false;
        }
        let state = Arc::make_mut(&mut self.agent_output_read_state)
            .entry(agent_id.to_string())
            .or_default();
        if sequence <= state.latest_output_sequence {
            return false;
        }
        state.latest_output_sequence = sequence;
        true
    }

    pub fn note_unsequenced_agent_output(&mut self, agent_id: &str) -> bool {
        let state = Arc::make_mut(&mut self.agent_output_read_state)
            .entry(agent_id.to_string())
            .or_default();
        state.latest_unsequenced_output = state.latest_unsequenced_output.saturating_add(1);
        true
    }

    pub fn note_agent_output(&mut self, agent_id: &str, sequence: Option<u64>) -> bool {
        match sequence {
            Some(sequence) => self.note_agent_output_sequence(agent_id, sequence),
            None => self.note_unsequenced_agent_output(agent_id),
        }
    }

    pub fn acknowledge_agent_output_seen(&mut self, user_id: &str, agent_id: &str) -> bool {
        let Some(state) = Arc::make_mut(&mut self.agent_output_read_state).get_mut(agent_id) else {
            return false;
        };
        let previous = state
            .seen_sequences_by_user
            .insert(user_id.to_string(), state.latest_output_sequence)
            .unwrap_or(0);
        let previous_unsequenced = if state.latest_unsequenced_output > 0 {
            state
                .seen_unsequenced_by_user
                .insert(user_id.to_string(), state.latest_unsequenced_output)
                .unwrap_or(0)
        } else {
            0
        };
        previous != state.latest_output_sequence
            || previous_unsequenced != state.latest_unsequenced_output
    }

    /// The one authoritative live status rule for an agent, shared by the Room list,
    /// Room totals, assistant view, agent pane, sub-agent tree, and app broker:
    /// - `Working`: a prompt runs, or its start is already accepted and on its way
    ///   (durable `Working` task with a pending prompt, or a current-run turn-start
    ///   inbox delivery in `submitting` state) when the agent is not failed, owner-stopped,
    ///   or held by a usage limit. Held queued prompts without an active prompt do NOT
    ///   count as `Working` so failed/usage-limited agents keep their error and recovery banners.
    /// - `Waiting`: something stands that will start the agent by itself (armed/resuming
    ///   usage-limit auto-resume, running direct children once its own turn ends, yielded
    ///   task wait, scheduled/starting/running wake, pending non-quiet wake in the inbox
    ///   when not held by a blocked/paused/stopped/usage-limited/failed state, open
    ///   question/approval card, held or paused command, or live awaited worker).
    /// - `Inactive`: neither working nor waiting (`done` when unread output exists, else `idle`).
    pub fn agent_live_status(&self, agent_id: &str) -> AgentLiveStatus {
        if self.active_prompt_for_agent(agent_id).is_some() {
            return AgentLiveStatus::Working;
        }
        let agent = self.agents.iter().find(|agent| agent.id() == agent_id);
        let usage_limit_auto_resuming =
            agent.is_some_and(|agent| agent.usage_limit_auto_resuming());
        let failed_or_usage_held = !usage_limit_auto_resuming
            && agent.is_some_and(|agent| {
                agent.state() == crate::agent::AgentState::Error
                    || agent.usage_limit_wait().is_some()
            });
        let latest_task = self
            .agent_work
            .iter()
            .rev()
            .find(|task| task.agent_id == agent_id);
        let stopped_by_owner = latest_task.is_some_and(|task| task.stopped_by_owner());
        let latest_blocked_or_paused = latest_task.is_some_and(|task| {
            task.state == crate::durable_state::agent_lifecycle::ExecutionState::Blocked
                || (!matches!(
                    task.state,
                    crate::durable_state::agent_lifecycle::ExecutionState::Done
                        | crate::durable_state::agent_lifecycle::ExecutionState::Cancelled
                ) && task.goal.as_ref().is_some_and(|goal| goal.paused))
        });
        let pending_wake_held =
            failed_or_usage_held || stopped_by_owner || latest_blocked_or_paused;
        let turn_starting = !failed_or_usage_held
            && !stopped_by_owner
            && !usage_limit_auto_resuming
            && (self.agents_with_submitting_inbox.contains(agent_id)
                || (!latest_blocked_or_paused
                    && self
                        .queued_prompts_for_agent(agent_id)
                        .is_some_and(|queued| !queued.is_empty()))
                || self.agent_work.iter().any(|task| {
                    task.agent_id == agent_id
                        && task.state
                            == crate::durable_state::agent_lifecycle::ExecutionState::Working
                        && task.pending_prompt_id.is_some()
                }));
        if turn_starting {
            return AgentLiveStatus::Working;
        }
        if usage_limit_auto_resuming
            || self.agents_waiting_on_children.contains(agent_id)
            || (!pending_wake_held && self.agents_with_pending_wakes.contains(agent_id))
            || self.agents_waiting_on_workers.contains(agent_id)
            || self.agents_waiting_on_processes.contains(agent_id)
            || self.agent_work.iter().any(|task| {
                task.agent_id == agent_id
                    && task.state == crate::durable_state::agent_lifecycle::ExecutionState::Waiting
                    && task.wait.is_some()
            })
            || self.agent_wakes.iter().any(|wake| {
                wake.agent_id == agent_id
                    && matches!(wake.state.as_str(), "scheduled" | "starting" | "running")
            })
            || self.active_interactions().iter().any(|interaction| {
                interaction.is_card()
                    && (interaction.agent_id() == Some(agent_id)
                        || interaction.related_agent_id() == Some(agent_id))
            })
        {
            return AgentLiveStatus::Waiting;
        }
        AgentLiveStatus::Inactive
    }

    pub fn agent_is_working(&self, agent_id: &str) -> bool {
        self.agent_live_status(agent_id) == AgentLiveStatus::Working
    }

    /// The agent is registered for an event the kernel controls and will be woken by it: a task in a
    /// wait, a timer or watched source it keeps, a pending wake in the inbox, a card it asked that
    /// waits on an answer, a held/paused command, a live awaited worker, or a running child once
    /// its own turn has ended (Row 790 / Row 2995 / Row 2448).
    pub fn agent_is_waiting(&self, agent_id: &str) -> bool {
        self.agent_live_status(agent_id) == AgentLiveStatus::Waiting
    }

    pub fn clear_agent_unread_output(&mut self, agent_id: &str) {
        Arc::make_mut(&mut self.agent_output_read_state).remove(agent_id);
    }

    pub fn agent_has_unread_output(&self, user_id: &str, agent_id: &str) -> bool {
        if self.agent_live_status(agent_id) != AgentLiveStatus::Inactive {
            return false;
        }
        let Some(state) = self.agent_output_read_state.get(agent_id) else {
            return false;
        };
        state.latest_output_sequence
            > state
                .seen_sequences_by_user
                .get(user_id)
                .copied()
                .unwrap_or(0)
            || state.latest_unsequenced_output
                > state
                    .seen_unsequenced_by_user
                    .get(user_id)
                    .copied()
                    .unwrap_or(0)
    }

    pub fn attachment_ids(&self) -> &BTreeSet<String> {
        &self.attachment_ids
    }

    pub fn prompt_states(&self) -> &BTreeMap<String, AgentPromptState> {
        self.prompt_runtime.prompt_states()
    }

    pub fn active_prompt(&self) -> Option<&PromptQueueItem> {
        self.prompt_runtime.active_prompt()
    }

    pub fn has_active_prompt(&self) -> bool {
        self.prompt_runtime.active_prompt().is_some()
    }

    pub fn queued_prompts(&self) -> &VecDeque<PromptQueueItem> {
        self.prompt_runtime.queued_prompts()
    }

    pub fn active_prompt_for_agent(&self, agent_id: &str) -> Option<&PromptQueueItem> {
        self.prompt_runtime.active_prompt_for_agent(agent_id)
    }

    pub fn active_prompt_agent_id(&self) -> Option<String> {
        if let Some(focused_agent_id) = self.focused_agent_id() {
            if self.active_prompt_for_agent(focused_agent_id).is_some() {
                return Some(focused_agent_id.to_string());
            }
        }
        let mut active_agents = self
            .prompt_states()
            .iter()
            .filter(|(_, state)| state.active_prompt().is_some())
            .map(|(agent_id, _)| agent_id.clone());
        let agent_id = active_agents.next()?;
        if active_agents.next().is_none() {
            Some(agent_id)
        } else {
            None
        }
    }

    pub fn queued_prompts_for_agent(&self, agent_id: &str) -> Option<&VecDeque<PromptQueueItem>> {
        self.prompt_runtime.queued_prompts_for_agent(agent_id)
    }

    pub fn has_prompt_work_for_agent(&self, agent_id: &str) -> bool {
        self.active_prompt_for_agent(agent_id).is_some()
            || self
                .queued_prompts_for_agent(agent_id)
                .is_some_and(|queued| !queued.is_empty())
    }

    pub fn mirror_agent_prompt_state(
        &mut self,
        agent_id: &str,
        active_prompt: Option<PromptQueueItem>,
        queued_prompts: VecDeque<PromptQueueItem>,
    ) {
        self.order.turn = None;
        self.prompt_runtime.mirror_agent_prompt_state(
            agent_id,
            active_prompt,
            queued_prompts,
            self.focused_agent_id.as_deref(),
        );
    }

    pub fn has_any_active_prompt(&self) -> bool {
        self.prompt_runtime.has_any_active_prompt()
    }

    pub fn has_any_prompt_work(&self) -> bool {
        self.prompt_runtime.has_any_prompt_work()
    }

    pub fn agents_with_prompt_work(&self) -> impl Iterator<Item = &str> {
        self.prompt_runtime.agents_with_prompt_work()
    }

    pub fn scheduler_state(&self) -> SchedulerState {
        self.prompt_runtime.scheduler_state()
    }

    pub fn active_interactions(&self) -> &[RuntimeInteraction] {
        &self.active_interactions
    }

    pub fn machine_approval_receipts(&self) -> &[MachineApprovalReceipt] {
        &self.machine_approval_receipts
    }

    pub fn upsert_machine_approval_receipt(&mut self, receipt: MachineApprovalReceipt) {
        const RECENT_RECEIPTS: usize = 32;
        let receipts = &mut self.machine_approval_receipts;
        receipts.retain(|prior| prior.id != receipt.id);
        receipts.push(receipt);
        receipts.drain(..receipts.len().saturating_sub(RECENT_RECEIPTS));
    }

    pub fn mark_machine_approval_sent(&mut self, id: &str) -> bool {
        let Some(receipt) = self.machine_approval_receipts.iter_mut().find(|receipt| {
            receipt.id == id && receipt.state == MachineApprovalReceiptState::Approving
        }) else {
            return false;
        };
        receipt.state = MachineApprovalReceiptState::Sent;
        true
    }

    /// The approved try ended before it reached the service: its "Approving" line goes away.
    pub fn withdraw_machine_approval(&mut self, id: Option<&str>) -> bool {
        let before = self.machine_approval_receipts.len();
        self.machine_approval_receipts.retain(|receipt| {
            receipt.state != MachineApprovalReceiptState::Approving
                || id.is_some_and(|id| receipt.id != id)
        });
        self.machine_approval_receipts.len() != before
    }

    /// A retry after timeout raises a fresh card: clear the prior expired receipt for this request.
    pub fn withdraw_expired_machine_approval(&mut self, id: &str) -> bool {
        let before = self.machine_approval_receipts.len();
        self.machine_approval_receipts.retain(|receipt| {
            !(receipt.id == id && receipt.state == MachineApprovalReceiptState::Expired)
        });
        self.machine_approval_receipts.len() != before
    }

    pub fn metaagent_tasks(&self) -> &[MetaagentTask] {
        &self.metaagent_tasks
    }

    pub fn queued_metaagent_tasks(&self) -> &VecDeque<QueuedMetaagentTask> {
        &self.queued_metaagent_tasks
    }

    pub fn enqueue_metaagent_task(&mut self, task: QueuedMetaagentTask) -> QueuedMetaagentTask {
        self.queued_metaagent_tasks.push_back(task.clone());
        task
    }

    pub fn pop_next_queued_metaagent_task(&mut self) -> Option<QueuedMetaagentTask> {
        self.queued_metaagent_tasks.pop_front()
    }

    pub fn requeue_metaagent_task_front(&mut self, task: QueuedMetaagentTask) {
        self.queued_metaagent_tasks.push_front(task);
    }

    pub fn has_active_metaagent_task(&self) -> bool {
        self.metaagent_tasks.iter().any(|task| {
            matches!(
                task.status(),
                MetaagentTaskStatus::Active | MetaagentTaskStatus::Paused
            )
        })
    }

    pub fn has_active_session_task(&self) -> bool {
        self.has_active_workflow_run() || self.has_active_metaagent_task()
    }

    pub fn has_pending_session_task(&self) -> bool {
        !self.queued_metaagent_tasks.is_empty()
            || self.next_workflow_queued_prompt_created_at_ms().is_some()
    }

    pub fn metaagent_task(&self, metaagent_id: &str) -> Option<&MetaagentTask> {
        self.metaagent_tasks
            .iter()
            .find(|task| task.metaagent_id() == metaagent_id)
    }

    pub fn ensure_metaagent_task(
        &mut self,
        metaagent_id: &str,
        task_markdown: impl Into<String>,
    ) -> &MetaagentTask {
        let task_markdown = task_markdown.into();
        if let Some(index) = self
            .metaagent_tasks
            .iter()
            .position(|task| task.metaagent_id() == metaagent_id)
        {
            let task = &mut self.metaagent_tasks[index];
            if !task_markdown.trim().is_empty() {
                if task.status().is_terminal() {
                    let task_id = format!(
                        "metaagent-task-{}-{}-{}",
                        metaagent_id,
                        unix_epoch_ms(),
                        task.revision().saturating_add(1)
                    );
                    task.restart(task_id, task_markdown);
                } else {
                    task.update_task_markdown(task_markdown);
                }
            } else if task.status().is_terminal() {
                task.set_status(MetaagentTaskStatus::Active);
            }
            return &self.metaagent_tasks[index];
        }
        let task_id = format!("metaagent-task-{}-{}", metaagent_id, unix_epoch_ms());
        self.metaagent_tasks
            .push(MetaagentTask::new(task_id, metaagent_id, task_markdown));
        self.metaagent_tasks
            .last()
            .expect("pushed metaagent task should be present")
    }

    pub fn start_metaagent_task_if_needed(
        &mut self,
        metaagent_id: &str,
        task_markdown: impl Into<String>,
    ) -> Option<&MetaagentTask> {
        let task_markdown = task_markdown.into();
        if let Some(index) = self
            .metaagent_tasks
            .iter()
            .position(|task| task.metaagent_id() == metaagent_id)
        {
            let task = &mut self.metaagent_tasks[index];
            if task.status().is_terminal() {
                let task_id = format!(
                    "metaagent-task-{}-{}-{}",
                    metaagent_id,
                    unix_epoch_ms(),
                    task.revision().saturating_add(1)
                );
                task.restart(task_id, task_markdown);
                return Some(&self.metaagent_tasks[index]);
            }
            return None;
        }
        Some(self.ensure_metaagent_task(metaagent_id, task_markdown))
    }

    pub fn start_or_update_metaagent_task(
        &mut self,
        metaagent_id: &str,
        task_markdown: impl Into<String>,
    ) -> &MetaagentTask {
        let task_markdown = task_markdown.into();
        if let Some(index) = self
            .metaagent_tasks
            .iter()
            .position(|task| task.metaagent_id() == metaagent_id)
        {
            let task = &mut self.metaagent_tasks[index];
            if !task_markdown.trim().is_empty() {
                if task.status().is_terminal() {
                    let task_id = format!(
                        "metaagent-task-{}-{}-{}",
                        metaagent_id,
                        unix_epoch_ms(),
                        task.revision().saturating_add(1)
                    );
                    task.restart(task_id, task_markdown);
                    return &self.metaagent_tasks[index];
                }
                task.update_task_markdown(task_markdown);
            }
            if task.status() != MetaagentTaskStatus::Active {
                task.set_status(MetaagentTaskStatus::Active);
            }
            return &self.metaagent_tasks[index];
        }
        self.ensure_metaagent_task(metaagent_id, task_markdown)
    }

    pub fn update_metaagent_task_markdown(
        &mut self,
        metaagent_id: &str,
        task_markdown: impl Into<String>,
    ) -> Option<&MetaagentTask> {
        let task_markdown = task_markdown.into();
        if self.metaagent_task(metaagent_id).is_none() {
            return Some(self.ensure_metaagent_task(metaagent_id, task_markdown));
        }
        let task = self
            .metaagent_tasks
            .iter_mut()
            .find(|task| task.metaagent_id() == metaagent_id)?;
        task.update_task_markdown(task_markdown);
        Some(task)
    }

    pub fn update_metaagent_plan_markdown(
        &mut self,
        metaagent_id: &str,
        plan_markdown: impl Into<String>,
    ) -> Option<&MetaagentTask> {
        if self.metaagent_task(metaagent_id).is_none() {
            self.ensure_metaagent_task(metaagent_id, "");
        }
        let task = self
            .metaagent_tasks
            .iter_mut()
            .find(|task| task.metaagent_id() == metaagent_id)?;
        task.update_plan_markdown(plan_markdown);
        Some(task)
    }

    pub fn set_metaagent_task_status(
        &mut self,
        metaagent_id: &str,
        status: MetaagentTaskStatus,
    ) -> Option<&MetaagentTask> {
        let task = self
            .metaagent_tasks
            .iter_mut()
            .find(|task| task.metaagent_id() == metaagent_id)?;
        task.set_status(status);
        Some(task)
    }

    pub fn complete_metaagent_task(
        &mut self,
        metaagent_id: &str,
        summary: Option<String>,
    ) -> Option<&MetaagentTask> {
        let task = self
            .metaagent_tasks
            .iter_mut()
            .find(|task| task.metaagent_id() == metaagent_id)?;
        task.mark_completed(summary);
        Some(task)
    }

    pub fn block_metaagent_task(
        &mut self,
        metaagent_id: &str,
        reason: impl Into<String>,
    ) -> Option<&MetaagentTask> {
        let task = self
            .metaagent_tasks
            .iter_mut()
            .find(|task| task.metaagent_id() == metaagent_id)?;
        task.mark_blocked(reason);
        Some(task)
    }

    pub fn abort_metaagent_task(
        &mut self,
        metaagent_id: &str,
        reason: Option<String>,
    ) -> Option<&MetaagentTask> {
        let task = self
            .metaagent_tasks
            .iter_mut()
            .find(|task| task.metaagent_id() == metaagent_id)?;
        task.abort(reason);
        Some(task)
    }

    pub fn active_interaction_for_agent(&self, agent_id: &str) -> Option<&RuntimeInteraction> {
        self.active_interactions
            .iter()
            .find(|interaction| interaction.agent_id() == Some(agent_id))
    }

    /// The pending interactions a client lists for `agent_id`: its own, except those it
    /// does not show (a sub-agent's decision), plus the ones shown here.
    pub fn interactions_listed_for(&self, agent_id: &str) -> Vec<&RuntimeInteraction> {
        self.active_interactions
            .iter()
            .filter(|interaction| match interaction.shown_in_agent_id() {
                Some(shown) => shown == agent_id,
                None => interaction.agent_id() == Some(agent_id),
            })
            .collect()
    }

    /// Names the Room's active cards by their askers.
    pub fn project_room_interactions(&mut self) {
        self.active_interactions = self.named_active_interactions();
    }

    /// The agent's name as the session's agents name it now.
    pub fn agent_display_name(&self, agent_id: &str) -> Option<String> {
        self.agents
            .iter()
            .find(|agent| agent.id() == agent_id)
            .map(|agent| agent.alias().unwrap_or(agent.agent_ref()).to_owned())
    }

    /// The active interactions, each named by its asker as the session's agents name it now.
    pub fn named_active_interactions(&self) -> Vec<RuntimeInteraction> {
        self.active_interactions
            .iter()
            .map(|interaction| {
                let name = interaction
                    .agent_id()
                    .and_then(|asker| self.agent_display_name(asker));
                let mut interaction = interaction.clone();
                interaction.set_asker_name(name);
                interaction
            })
            .collect()
    }

    /// Moves where the user sees an active interaction; the interaction itself stays one object.
    pub fn show_interaction_in(&mut self, id: &str, agent: Option<String>) {
        if let Some(position) = self
            .active_interactions
            .iter()
            .position(|interaction| interaction.id() == id)
        {
            let interaction = self.active_interactions.remove(position);
            self.active_interactions
                .insert(position, interaction.shown_in(agent));
            self.note_cards_changed();
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn notification_errors(&self) -> &[AgentSubscriptionError] {
        &self.notification_errors
    }
    pub fn set_notification_errors(&mut self, errors: Vec<AgentSubscriptionError>) -> bool {
        if self.notification_errors == errors {
            return false;
        }
        self.notification_errors = errors;
        true
    }

    /// Insert a live operation presentation admitted by the kernel registry.
    pub fn add_active_interaction(&mut self, card: crate::boundary_types::LiveRoomInteraction) {
        self.insert_interaction(card.into_presentation());
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn add_interaction_fixture(&mut self, interaction: RuntimeInteraction) {
        self.insert_interaction(interaction);
    }

    fn insert_interaction(&mut self, interaction: RuntimeInteraction) {
        self.active_interactions.retain(|existing| {
            existing.id() != interaction.id()
                && (existing.subject() != interaction.subject()
                    || existing.asking_task_id().is_some()
                    || interaction.asking_task_id().is_some())
        });
        self.active_interactions.push(interaction);
        self.active_interactions
            .sort_by_key(|left| (left.asking_task_id().is_some(), left.requested_at_ms()));
        self.note_cards_changed();
    }

    /// Refresh an existing presentation without changing its admission identity.
    pub fn update_active_interaction(
        &mut self,
        id: &str,
        update: impl FnOnce(RuntimeInteraction) -> RuntimeInteraction,
    ) -> bool {
        let Some(open) = self
            .active_interactions
            .iter_mut()
            .find(|open| open.id() == id)
        else {
            return false;
        };
        let refreshed = update(open.clone());
        if refreshed.id() != open.id()
            || refreshed.subject() != open.subject()
            || refreshed.kind() != open.kind()
        {
            return false;
        }
        *open = refreshed;
        self.note_cards_changed();
        true
    }

    pub fn update_active_interaction_view(
        &mut self,
        id: &str,
        view: super::RuntimeInteractionView,
    ) {
        if let Some(interaction) = self
            .active_interactions
            .iter_mut()
            .find(|interaction| interaction.id() == id)
        {
            *interaction = interaction.clone().with_view(view);
            self.note_cards_changed();
        }
    }

    pub fn remove_active_interaction(
        &mut self,
        interaction_id: &str,
    ) -> Option<RuntimeInteraction> {
        let index = self
            .active_interactions
            .iter()
            .position(|interaction| interaction.id() == interaction_id)?;
        let removed = self.active_interactions.remove(index);
        self.note_cards_changed();
        Some(removed)
    }

    pub fn config_state(&self) -> &SessionConfigState {
        &self.config_state
    }

    pub fn worktree_assignments(&self) -> &[RuntimeWorktreeAssignment] {
        &self.worktree_assignments
    }

    pub fn workflows(&self) -> &[WorkflowDefinition] {
        &self.workflows
    }

    /// A Room state that was read without its workflow details, completed with the ones read apart.
    pub fn with_room_workflow_details(
        mut self,
        workflows: Vec<WorkflowDefinition>,
        workflow_runs: Vec<WorkflowRun>,
    ) -> Self {
        self.workflows = workflows;
        self.workflow_runs = workflow_runs;
        self
    }

    pub fn without_room_workflow_details(mut self) -> Self {
        self.workflows.clear();
        self.workflow_runs.clear();
        self
    }

    pub fn workflow_runs(&self) -> &[WorkflowRun] {
        &self.workflow_runs
    }

    pub fn equivalent_except_workflow_runs(&self, other: &Self) -> bool {
        let mut left = self.clone();
        let mut right = other.clone();
        left.workflow_runs.clear();
        right.workflow_runs.clear();
        left == right
    }

    pub fn workflow_prompt_queues(&self) -> &[WorkflowPromptQueueDefinition] {
        &self.workflow_prompt_queues
    }

    pub fn workflow_queued_prompts(&self) -> &VecDeque<WorkflowQueuedPrompt> {
        &self.workflow_queued_prompts
    }

    pub fn workflow_schedules(&self) -> &[WorkflowScheduleDefinition] {
        &self.workflow_schedules
    }

    pub fn workflow_schedules_mut(&mut self) -> &mut [WorkflowScheduleDefinition] {
        &mut self.workflow_schedules
    }

    pub fn workflow_watchdogs(&self) -> &[WorkflowWatchdogDefinition] {
        self.workflow_schedules()
    }

    pub fn workflow_watchdogs_mut(&mut self) -> &mut [WorkflowWatchdogDefinition] {
        self.workflow_schedules_mut()
    }

    pub fn workflow_consoles(&self) -> &[WorkflowConsole] {
        &self.workflow_consoles
    }

    pub fn workflow_publications(&self) -> &[WorkflowPublicationDefinition] {
        &self.workflow_publication_state.workflow_publications
    }

    pub fn purge_unsupported_workflow_publications(&mut self) -> usize {
        let state = self.workflow_publication_state.as_mut();
        let before = state.workflow_publications.len();
        state.workflow_publications.retain(|publication| {
            let Some(snapshot) = state.workflow_publication_snapshots.get(publication.id()) else {
                return false;
            };
            if publication.validate_source_snapshot(snapshot).is_err() {
                return false;
            }
            match publication.kind() {
                super::WORKFLOW_PUBLICATION_KIND_INGRESS => publication
                    .transport()
                    .and_then(|transport| {
                        transport
                            .as_str()
                            .or_else(|| transport.get("kind").and_then(serde_json::Value::as_str))
                    })
                    .is_none_or(|kind| kind == "human_http"),
                super::WORKFLOW_PUBLICATION_KIND_SCHEDULE_ONLY => publication
                    .transport()
                    .and_then(|transport| {
                        transport
                            .as_str()
                            .or_else(|| transport.get("kind").and_then(serde_json::Value::as_str))
                    })
                    .is_none_or(|kind| kind == super::WORKFLOW_PUBLICATION_KIND_SCHEDULE_ONLY),
                super::WORKFLOW_PUBLICATION_KIND_EVENT_BASED => publication.transport().is_none(),
                _ => false,
            }
        });
        let retained_publication_ids = state
            .workflow_publications
            .iter()
            .map(|publication| publication.id().to_string())
            .collect::<BTreeSet<_>>();
        state
            .workflow_publication_snapshots
            .retain(|publication_id, _| retained_publication_ids.contains(publication_id));
        before.saturating_sub(state.workflow_publications.len())
    }

    pub fn workflow_event_delivery_receipts(
        &self,
    ) -> &BTreeMap<String, WorkflowEventDeliveryReceipt> {
        &self
            .workflow_publication_state
            .workflow_event_delivery_receipts
    }

    pub fn workflow_publication_snapshot(
        &self,
        publication_id: &str,
    ) -> Option<&WorkflowPublicationSnapshot> {
        self.workflow_publication_state
            .workflow_publication_snapshots
            .get(publication_id)
    }

    pub fn workspace_links(&self) -> &[WorkspaceLinkDefinition] {
        &self.workspace_links
    }

    pub fn external_provider_imports(&self) -> &[ExternalProviderImportMetadata] {
        &self.external_provider_imports
    }

    pub fn upsert_external_provider_import(&mut self, import: ExternalProviderImportMetadata) {
        self.external_provider_imports
            .retain(|existing| !existing.same_observed_provider_session(&import));
        self.external_provider_imports.push(import);
        self.external_provider_imports
            .sort_by(|left, right| left.import_order_key().cmp(&right.import_order_key()));
    }

    pub fn workspace_live_sync_mode(&self) -> Option<crate::config::WorkspaceLiveSyncMode> {
        self.workspace_live_sync_mode
    }

    /// Attachments and the last use are presence: who is connected and when. No Room view
    /// shows them, so attach, detach and use alone never need a whole session sent to every viewer.
    pub fn equivalent_except_presence(&self, other: &Self) -> bool {
        let mut left = self.clone();
        left.attachment_ids = other.attachment_ids.clone();
        left.attachment_revision = other.attachment_revision;
        left.connected_cli_count = other.connected_cli_count;
        left.last_used_at_ms = other.last_used_at_ms;
        left == *other
    }

    pub fn equivalent_except_session_metadata(&self, other: &Self) -> bool {
        let mut left = self.clone();
        let right = other.clone();
        left.attachment_ids = right.attachment_ids.clone();
        left.attachment_revision = right.attachment_revision;
        left.connected_cli_count = right.connected_cli_count;
        left.alias = right.alias.clone();
        left.last_used_at_ms = right.last_used_at_ms;
        left.last_activity_at_ms = right.last_activity_at_ms;
        left.last_prompt_sent_at_ms = right.last_prompt_sent_at_ms;
        left.hidden = right.hidden;
        left.assistant = right.assistant.clone();
        left.focused_agent_id = right.focused_agent_id.clone();
        left.workspace_live_sync_mode = right.workspace_live_sync_mode;
        left == right
    }

    pub fn same_prompt_runtime(&self, other: &Self) -> bool {
        self.prompt_runtime == other.prompt_runtime
    }

    pub fn equivalent_except_prompt_runtime_and_session_metadata(&self, other: &Self) -> bool {
        let mut left = self.clone();
        left.prompt_runtime = other.prompt_runtime.clone();
        left.equivalent_except_session_metadata(other)
    }

    pub fn equivalent_except_runtime_interactions(&self, other: &Self) -> bool {
        let mut left = self.clone();
        left.active_interactions = other.active_interactions.clone();
        left.machine_approval_receipts = other.machine_approval_receipts.clone();
        &left == other
    }

    pub fn set_workspace_live_sync_mode(
        &mut self,
        mode: Option<crate::config::WorkspaceLiveSyncMode>,
    ) {
        self.workspace_live_sync_mode = mode;
    }

    pub fn create_workspace_link(
        &mut self,
        link: WorkspaceLinkDefinition,
    ) -> WorkspaceLinkDefinition {
        self.workspace_links.push(link.clone());
        link
    }

    pub fn workspace_link(&self, link_id: &str) -> Option<&WorkspaceLinkDefinition> {
        self.workspace_links
            .iter()
            .find(|link| link.link_id() == link_id)
    }

    pub fn workspace_link_mut(&mut self, link_id: &str) -> Option<&mut WorkspaceLinkDefinition> {
        self.workspace_links
            .iter_mut()
            .find(|link| link.link_id() == link_id)
    }

    pub fn workspace_link_for_repo_root(
        &self,
        repo_root: &Path,
    ) -> Option<&WorkspaceLinkDefinition> {
        self.workspace_links
            .iter()
            .find(|link| link.attachment_for_repo_root(repo_root).is_some())
    }

    pub fn has_attachment(&self, attachment_id: &str) -> bool {
        self.attachment_ids.contains(attachment_id)
    }

    pub fn add_attachment(&mut self, attachment_id: impl Into<String>) {
        if self.attachment_ids.insert(attachment_id.into()) {
            self.attachment_revision += 1;
        }
        self.connected_cli_count = self.attachment_ids.len();
    }

    pub fn remove_attachment(&mut self, attachment_id: &str) -> bool {
        let removed = self.attachment_ids.remove(attachment_id);
        if removed {
            self.attachment_revision += 1;
        }
        self.connected_cli_count = self.attachment_ids.len();
        removed
    }

    pub fn clear_attachments(&mut self) -> usize {
        let removed_count = self.attachment_ids.len();
        if removed_count > 0 {
            self.attachment_ids.clear();
            self.attachment_revision += 1;
        }
        self.connected_cli_count = 0;
        removed_count
    }

    /// Attachment membership changes independently of slower Room projections.
    pub fn preserve_newer_attachment_membership(&mut self, newer: &Self) -> bool {
        if newer.attachment_revision <= self.attachment_revision {
            return false;
        }
        self.attachment_revision = newer.attachment_revision;
        self.attachment_ids.clone_from(&newer.attachment_ids);
        self.last_used_at_ms = self.last_used_at_ms.max(newer.last_used_at_ms);
        true
    }

    pub fn set_active_provider_run(&mut self, provider_run_id: Option<String>) {
        self.active_provider_run_id = provider_run_id;
    }

    pub fn set_focused_agent(&mut self, agent_id: Option<String>) {
        self.focused_agent_id = agent_id;
        self.prompt_runtime
            .refresh_after_focus_change(self.focused_agent_id.as_deref());
    }

    pub fn touch(&mut self) {
        self.last_used_at_ms = Some(unix_epoch_ms());
    }

    pub fn note_prompt_sent_at(&mut self, agent_id: &str, timestamp_ms: u64) {
        self.last_prompt_sent_at_ms = Some(timestamp_ms);
        self.note_activity_at(timestamp_ms);
        if let Some(agent) = Arc::make_mut(&mut self.agents)
            .iter_mut()
            .find(|agent| agent.id() == agent_id)
        {
            agent.note_prompt_sent_at(timestamp_ms);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn submit_prompt(&mut self, prompt: PromptQueueItem) -> PromptSubmissionOutcome {
        self.prompt_runtime
            .submit_prompt(prompt, self.focused_agent_id.as_deref())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn complete_active_prompt_only(&mut self, agent_id: &str) -> Option<PromptQueueItem> {
        self.prompt_runtime
            .complete_active_prompt_only(agent_id, self.focused_agent_id.as_deref())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn cancel_active_prompt_only(&mut self, agent_id: &str) -> Option<PromptQueueItem> {
        self.prompt_runtime
            .cancel_active_prompt_only(agent_id, self.focused_agent_id.as_deref())
    }

    pub fn remove_queued_prompts_by_workflow_run(&mut self, workflow_run_id: &str) -> usize {
        self.prompt_runtime.remove_queued_prompts_by_workflow_run(
            workflow_run_id,
            self.focused_agent_id.as_deref(),
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn peek_next_queued_prompt(&self, agent_id: &str) -> Option<PromptQueueItem> {
        self.prompt_runtime.peek_next_queued_prompt(agent_id)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn pop_next_queued_prompt(&mut self, agent_id: &str) -> Option<PromptQueueItem> {
        self.prompt_runtime
            .pop_next_queued_prompt(agent_id, self.focused_agent_id.as_deref())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn activate_prompt(&mut self, prompt: PromptQueueItem) -> PromptQueueItem {
        self.prompt_runtime
            .activate_prompt(prompt, self.focused_agent_id.as_deref())
    }

    pub fn apply_config_changes(
        &mut self,
        values: BTreeMap<String, String>,
        updated_by_attachment_id: impl Into<String>,
    ) {
        self.config_state
            .apply_changes(values, updated_by_attachment_id);
    }

    pub fn transition_to(&mut self, next: SessionStatus) -> bool {
        let allowed = match (self.status, next) {
            (current, next) if current == next => true,
            (SessionStatus::Created, SessionStatus::Active) => true,
            (SessionStatus::Active, SessionStatus::Parked) => true,
            (SessionStatus::Parked, SessionStatus::Active) => true,
            (SessionStatus::Created, SessionStatus::Ended) => true,
            (SessionStatus::Active, SessionStatus::Ended) => true,
            (SessionStatus::Parked, SessionStatus::Ended) => true,
            (SessionStatus::Ended, SessionStatus::Parked) => true,
            _ => false,
        };

        if !allowed {
            return false;
        }

        // Settled on both sides of the end: a record an older kernel stored may
        // still hold what the end left open.
        if next == SessionStatus::Ended || self.status == SessionStatus::Ended {
            self.settle_workflow_work_of_ended_room();
        }
        self.status = next;

        if next == SessionStatus::Ended {
            self.active_provider_run_id = None;
            self.focused_agent_id = None;
            self.clear_attachments();
            self.prompt_runtime.clear();
            for agent in Arc::make_mut(&mut self.agents) {
                if agent.state() == crate::agent::AgentState::Working {
                    agent.set_state(crate::agent::AgentState::Idle);
                }
            }
        }

        true
    }
}

#[cfg(test)]
mod tests;

impl RuntimeSession {
    pub fn for_execution_project(
        &self,
        project_id: ProjectId,
        workspace: &str,
        worktree: &str,
    ) -> Self {
        let mut execution = self.clone();
        execution.project_id = project_id;
        execution.workspace_id = workspace.to_string();
        execution.worktree_id = worktree.to_string();
        execution
    }
}

#[cfg(test)]
mod session_activity_tests {
    use super::*;

    #[test]
    fn session_activity_is_persisted_and_metadata_cannot_change_it() {
        let mut session = RuntimeSession::new(
            "session",
            ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "kernel",
        );
        let initial = session.last_activity_at_ms();
        session.touch();
        session.set_pinned(true);
        let pinned_at = session.pinned_at_ms();
        assert!(pinned_at.is_some());
        session.set_pinned(true);
        assert_eq!(session.pinned_at_ms(), pinned_at);
        session.set_focused_agent(Some("agent".into()));
        assert_eq!(session.last_activity_at_ms(), initial);
        session.note_prompt_sent_at("agent", initial + 10);
        assert_eq!(session.last_activity_at_ms(), initial + 10);
        session.note_activity_at(initial + 20);
        session.note_activity_at(initial + 5);
        let restored: RuntimeSession =
            serde_json::from_value(serde_json::to_value(&session).unwrap()).unwrap();
        assert_eq!(restored.last_activity_at_ms(), initial + 20);
        assert_eq!(restored.pinned_at_ms(), pinned_at);
    }

    #[test]
    fn runtime_session_ignores_removed_workflow_watchdogs_alias() {
        let mut session = RuntimeSession::new(
            "session-alias-check",
            ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "kernel",
        );
        session.add_workflow_schedule(WorkflowScheduleDefinition::new(
            "sched-1",
            "wf-1",
            "ep-1",
            60,
            "tick",
            crate::session::WorkflowScheduleOverlapPolicy::Skip,
            None,
        ));
        let mut wire = serde_json::to_value(&session).unwrap();
        let schedules = wire
            .as_object_mut()
            .unwrap()
            .remove("workflow_schedules")
            .expect("canonical workflow_schedules must serialize");
        wire.as_object_mut()
            .unwrap()
            .insert("workflow_watchdogs".to_string(), schedules);
        let restored: RuntimeSession = serde_json::from_value(wire).unwrap();
        assert!(
            restored.workflow_schedules().is_empty(),
            "removed workflow_watchdogs alias must not populate workflow_schedules"
        );
    }
}
