// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Compact O(1)-in-agents wire codecs for `RuntimeSession` fields inside mutation
//! and resolve responses.
//!
//! Full Room state snapshots (`SessionState` / `AttachSessionView`) serialize the
//! complete `RuntimeSession` including `agents`. Room/agent/workflow mutation replies
//! keep `RuntimeSession` in memory so internal projections stay exact, while omitting
//! per-agent rosters and turn/work/wake collections on the wire so ordinary mutations
//! on a multi-thousand-agent Room always fit well under `MAX_REPLY_BYTES` (1 MiB).

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::session::SessionAssistant;

use super::*;

#[derive(Serialize)]
struct SessionWireReceiptRef<'a> {
    id: &'a str,
    project_id: &'a ProjectId,
    alias: &'a Option<String>,
    #[serde(skip_serializing_if = "crate::session::is_false")]
    pinned: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pinned_at_ms: &'a Option<u64>,
    workspace_id: &'a str,
    worktree_id: &'a str,
    owner_user_id: &'a str,
    members: &'a [SessionMember],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    invites: &'a Vec<SessionInvite>,
    host_machine_id: &'a str,
    host_daemon_id: &'a str,
    created_at_ms: u64,
    last_used_at_ms: &'a Option<u64>,
    last_activity_at_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_prompt_sent_at_ms: &'a Option<u64>,
    execution_mode: &'a SessionExecutionMode,
    status: &'a SessionStatus,
    #[serde(skip_serializing_if = "crate::session::is_false")]
    hidden: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    assistant: &'a Option<SessionAssistant>,
    #[serde(skip_serializing_if = "Option::is_none")]
    created_by_agent_id: &'a Option<String>,
    agent_defaults: &'a SessionAgentDefaults,
    active_provider_run_id: &'a Option<String>,
    focused_agent_id: &'a Option<String>,
    connected_cli_count: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    metaagent_tasks: &'a Vec<MetaagentTask>,
    #[serde(skip_serializing_if = "VecDeque::is_empty")]
    queued_metaagent_tasks: &'a VecDeque<QueuedMetaagentTask>,
    #[serde(skip_serializing_if = "AgentTriggers::is_empty")]
    agent_triggers: &'a AgentTriggers,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    trigger_deliveries: &'a Vec<TriggerDelivery>,
    config_state: &'a SessionConfigState,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    workspace_links: &'a Vec<WorkspaceLinkDefinition>,
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace_live_sync_mode: &'a Option<crate::config::WorkspaceLiveSyncMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    room_setup: &'a Option<RoomSetupState>,
}

impl<'a> From<&'a RuntimeSession> for SessionWireReceiptRef<'a> {
    fn from(session: &'a RuntimeSession) -> Self {
        Self {
            id: &session.id,
            project_id: &session.project_id,
            alias: &session.alias,
            pinned: session.pinned,
            pinned_at_ms: &session.pinned_at_ms,
            workspace_id: &session.workspace_id,
            worktree_id: &session.worktree_id,
            owner_user_id: &session.owner_user_id,
            members: &session.members,
            invites: &session.invites,
            host_machine_id: &session.host_machine_id,
            host_daemon_id: &session.host_daemon_id,
            created_at_ms: session.created_at_ms,
            last_used_at_ms: &session.last_used_at_ms,
            last_activity_at_ms: session.last_activity_at_ms,
            last_prompt_sent_at_ms: &session.last_prompt_sent_at_ms,
            execution_mode: &session.execution_mode,
            status: &session.status,
            hidden: session.hidden,
            assistant: &session.assistant,
            created_by_agent_id: &session.created_by_agent_id,
            agent_defaults: &session.agent_defaults,
            active_provider_run_id: &session.active_provider_run_id,
            focused_agent_id: &session.focused_agent_id,
            connected_cli_count: session.connected_cli_count,
            metaagent_tasks: &session.metaagent_tasks,
            queued_metaagent_tasks: &session.queued_metaagent_tasks,
            agent_triggers: &session.agent_triggers,
            trigger_deliveries: &session.trigger_deliveries,
            config_state: &session.config_state,
            workspace_links: &session.workspace_links,
            workspace_live_sync_mode: &session.workspace_live_sync_mode,
            room_setup: &session.room_setup,
        }
    }
}

#[derive(Deserialize)]
struct SessionWireReceiptOwned {
    id: String,
    project_id: ProjectId,
    alias: Option<String>,
    #[serde(default)]
    pinned: bool,
    #[serde(default)]
    pinned_at_ms: Option<u64>,
    workspace_id: String,
    worktree_id: String,
    #[serde(default = "default_session_owner_user_id")]
    owner_user_id: String,
    #[serde(default = "default_session_members")]
    members: Vec<SessionMember>,
    #[serde(default)]
    invites: Vec<SessionInvite>,
    host_machine_id: String,
    host_daemon_id: String,
    created_at_ms: u64,
    last_used_at_ms: Option<u64>,
    #[serde(default)]
    last_activity_at_ms: u64,
    #[serde(default)]
    last_prompt_sent_at_ms: Option<u64>,
    execution_mode: SessionExecutionMode,
    status: SessionStatus,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    assistant: Option<SessionAssistant>,
    #[serde(default)]
    created_by_agent_id: Option<String>,
    #[serde(default)]
    agent_defaults: SessionAgentDefaults,
    active_provider_run_id: Option<String>,
    focused_agent_id: Option<String>,
    #[serde(default)]
    connected_cli_count: usize,
    #[serde(default)]
    metaagent_tasks: Vec<MetaagentTask>,
    #[serde(default)]
    queued_metaagent_tasks: VecDeque<QueuedMetaagentTask>,
    #[serde(default)]
    agent_triggers: AgentTriggers,
    #[serde(default)]
    trigger_deliveries: Vec<TriggerDelivery>,
    #[serde(default)]
    config_state: SessionConfigState,
    #[serde(default)]
    workspace_links: Vec<WorkspaceLinkDefinition>,
    #[serde(default)]
    workspace_live_sync_mode: Option<crate::config::WorkspaceLiveSyncMode>,
    #[serde(default)]
    room_setup: Option<RoomSetupState>,
}

impl SessionWireReceiptOwned {
    fn into_runtime_session(self) -> RuntimeSession {
        RuntimeSession {
            id: self.id,
            project_id: self.project_id,
            alias: self.alias,
            pinned: self.pinned,
            pinned_at_ms: self.pinned_at_ms,
            workspace_id: self.workspace_id,
            worktree_id: self.worktree_id,
            owner_user_id: self.owner_user_id,
            members: self.members,
            invites: self.invites,
            host_machine_id: self.host_machine_id,
            host_daemon_id: self.host_daemon_id,
            created_at_ms: self.created_at_ms,
            last_used_at_ms: self.last_used_at_ms,
            last_activity_at_ms: self.last_activity_at_ms,
            last_prompt_sent_at_ms: self.last_prompt_sent_at_ms,
            execution_mode: self.execution_mode,
            status: self.status,
            hidden: self.hidden,
            assistant: self.assistant,
            created_by_agent_id: self.created_by_agent_id,
            agent_defaults: self.agent_defaults,
            active_provider_run_id: self.active_provider_run_id,
            focused_agent_id: self.focused_agent_id,
            agents: Arc::default(),
            collaboration_agent_counts: None,
            attachment_ids: BTreeSet::new(),
            attachment_revision: 0,
            connected_cli_count: self.connected_cli_count,
            prompt_runtime: PromptRuntimeState::default(),
            active_interactions: Vec::new(),
            notification_errors: Vec::new(),
            machine_approval_receipts: Vec::new(),
            metaagent_tasks: self.metaagent_tasks,
            agent_work: Arc::default(),
            agents_waiting_on_children: Arc::default(),
            sudo_windows: Vec::new(),
            agent_wakes: Arc::default(),
            queued_agent_messages: Arc::default(),
            order: LiveStateOrder::default(),
            queued_metaagent_tasks: self.queued_metaagent_tasks,
            agent_triggers: self.agent_triggers,
            trigger_deliveries: self.trigger_deliveries,
            agent_output_read_state: Arc::default(),
            config_state: self.config_state,
            worktree_assignments: Vec::new(),
            workflows: Vec::new(),
            workflow_runs: Vec::new(),
            workflow_runtime_instances: Vec::new(),
            settling_workflow_run_counts: BTreeMap::new(),
            workflow_prompt_queues: Vec::new(),
            workflow_queued_prompts: VecDeque::new(),
            workflow_schedules: Vec::new(),
            workflow_consoles: Vec::new(),
            workflow_publication_state: Box::default(),
            workspace_links: self.workspace_links,
            external_provider_imports: Vec::new(),
            workspace_live_sync_mode: self.workspace_live_sync_mode,
            room_setup: self.room_setup,
        }
    }
}

#[derive(Serialize)]
struct WorkflowSessionWireReceiptRef<'a> {
    #[serde(flatten)]
    base: SessionWireReceiptRef<'a>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    workflows: &'a Vec<WorkflowDefinition>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    workflow_runs: &'a Vec<WorkflowRun>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    workflow_runtime_instances: &'a Vec<WorkflowEndpointRuntimeInstance>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    workflow_prompt_queues: &'a Vec<WorkflowPromptQueueDefinition>,
    #[serde(skip_serializing_if = "VecDeque::is_empty")]
    workflow_queued_prompts: &'a VecDeque<WorkflowQueuedPrompt>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    workflow_schedules: &'a Vec<WorkflowScheduleDefinition>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    workflow_consoles: &'a Vec<WorkflowConsole>,
    #[serde(flatten)]
    workflow_publication_state: &'a WorkflowPublicationState,
}

#[derive(Deserialize)]
struct WorkflowSessionWireReceiptOwned {
    #[serde(flatten)]
    base: SessionWireReceiptOwned,
    #[serde(default)]
    workflows: Vec<WorkflowDefinition>,
    #[serde(default)]
    workflow_runs: Vec<WorkflowRun>,
    #[serde(default)]
    workflow_runtime_instances: Vec<WorkflowEndpointRuntimeInstance>,
    #[serde(default)]
    workflow_prompt_queues: Vec<WorkflowPromptQueueDefinition>,
    #[serde(default)]
    workflow_queued_prompts: VecDeque<WorkflowQueuedPrompt>,
    #[serde(default)]
    workflow_schedules: Vec<WorkflowScheduleDefinition>,
    #[serde(default)]
    workflow_consoles: Vec<WorkflowConsole>,
    #[serde(flatten)]
    workflow_publication_state: Box<WorkflowPublicationState>,
}

pub mod session_receipt {
    use super::*;

    pub fn serialize<S: Serializer>(
        session: &RuntimeSession,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        SessionWireReceiptRef::from(session).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<RuntimeSession, D::Error> {
        Ok(SessionWireReceiptOwned::deserialize(deserializer)?.into_runtime_session())
    }
}

pub mod session_receipt_vec {
    use super::*;

    pub fn serialize<S: Serializer>(
        sessions: &[RuntimeSession],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let refs: Vec<SessionWireReceiptRef<'_>> =
            sessions.iter().map(SessionWireReceiptRef::from).collect();
        refs.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<RuntimeSession>, D::Error> {
        let owned = Vec::<SessionWireReceiptOwned>::deserialize(deserializer)?;
        Ok(owned
            .into_iter()
            .map(SessionWireReceiptOwned::into_runtime_session)
            .collect())
    }
}

pub mod workflow_session_receipt {
    use super::*;

    pub fn serialize<S: Serializer>(
        session: &RuntimeSession,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        WorkflowSessionWireReceiptRef {
            base: SessionWireReceiptRef::from(session),
            workflows: &session.workflows,
            workflow_runs: &session.workflow_runs,
            workflow_runtime_instances: &session.workflow_runtime_instances,
            workflow_prompt_queues: &session.workflow_prompt_queues,
            workflow_queued_prompts: &session.workflow_queued_prompts,
            workflow_schedules: &session.workflow_schedules,
            workflow_consoles: &session.workflow_consoles,
            workflow_publication_state: &session.workflow_publication_state,
        }
        .serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<RuntimeSession, D::Error> {
        let owned = WorkflowSessionWireReceiptOwned::deserialize(deserializer)?;
        let mut session = owned.base.into_runtime_session();
        session.workflows = owned.workflows;
        session.workflow_runs = owned.workflow_runs;
        session.workflow_runtime_instances = owned.workflow_runtime_instances;
        session.workflow_prompt_queues = owned.workflow_prompt_queues;
        session.workflow_queued_prompts = owned.workflow_queued_prompts;
        session.workflow_schedules = owned.workflow_schedules;
        session.workflow_consoles = owned.workflow_consoles;
        session.workflow_publication_state = owned.workflow_publication_state;
        Ok(session)
    }
}
