use serde::{Deserialize, Serialize};

use super::types::unix_epoch_ms;
use super::workflow_outputs::{WorkflowCompletionSnapshot, WorkflowTurnSubmissionKind};
use super::workflow_turns::{
    WorkflowNodeRunStatus, WorkflowNodeWait, WorkflowNodeWaitingReason, WorkflowTurnEnvelope,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowMessage {
    id: String,
    source_node_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_node_iteration_index: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    edge_id: Option<String>,
    target_node_id: String,
    message_type: String,
    summary: String,
    handoff_payload: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    consumed_by_node_run_id: Option<String>,
    created_at_ms: u64,
}

impl WorkflowMessage {
    pub fn new(
        id: impl Into<String>,
        source_node_run_id: Option<String>,
        target_node_id: impl Into<String>,
        message_type: impl Into<String>,
        summary: impl Into<String>,
        handoff_payload: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            source_node_run_id,
            source_node_iteration_index: None,
            edge_id: None,
            target_node_id: target_node_id.into(),
            message_type: message_type.into(),
            summary: summary.into(),
            handoff_payload: handoff_payload.into(),
            consumed_by_node_run_id: None,
            created_at_ms: unix_epoch_ms(),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn source_node_run_id(&self) -> Option<&str> {
        self.source_node_run_id.as_deref()
    }

    pub fn source_node_iteration_index(&self) -> Option<u64> {
        self.source_node_iteration_index
    }

    pub fn edge_id(&self) -> Option<&str> {
        self.edge_id.as_deref()
    }

    pub fn target_node_id(&self) -> &str {
        &self.target_node_id
    }

    pub fn message_type(&self) -> &str {
        &self.message_type
    }

    pub fn summary(&self) -> &str {
        &self.summary
    }

    pub fn handoff_payload(&self) -> &str {
        &self.handoff_payload
    }

    pub fn consumed_by_node_run_id(&self) -> Option<&str> {
        self.consumed_by_node_run_id.as_deref()
    }

    pub fn created_at_ms(&self) -> u64 {
        self.created_at_ms
    }

    pub fn set_consumed_by_node_run_id(&mut self, workflow_node_run_id: impl Into<String>) {
        self.consumed_by_node_run_id = Some(workflow_node_run_id.into());
    }

    pub fn set_source_node_iteration_index(&mut self, iteration_index: u64) {
        self.source_node_iteration_index = Some(iteration_index);
    }

    pub fn set_edge_id(&mut self, edge_id: impl Into<String>) {
        self.edge_id = Some(edge_id.into());
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowNodeThinkingTrace {
    id: String,
    message: String,
    timestamp_ms: u64,
}

impl WorkflowNodeThinkingTrace {
    pub fn new(id: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            message: message.into(),
            timestamp_ms: unix_epoch_ms(),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn timestamp_ms(&self) -> u64 {
        self.timestamp_ms
    }
}

/// The provider run that ended a node run's turn: what actually ran it. A turn
/// substitute runs on another profile than the agent's own, so the agent's
/// stored profile is not this record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowNodeRunProvider {
    pub provider_run_id: String,
    pub provider: String,
    pub model: String,
    pub account_profile: String,
}

impl From<&crate::provider::RuntimeProviderRun> for WorkflowNodeRunProvider {
    fn from(run: &crate::provider::RuntimeProviderRun) -> Self {
        Self {
            provider_run_id: run.id().to_string(),
            provider: run.provider().to_string(),
            model: run.model().to_string(),
            account_profile: run.account_profile().to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowNodeRun {
    id: String,
    node_id: String,
    agent_id: String,
    #[serde(default = "default_workflow_node_run_iteration_index")]
    iteration_index: u64,
    status: WorkflowNodeRunStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    waiting_reason: Option<WorkflowNodeWaitingReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workspace_claim_holding_run_id: Option<String>,
    /// The account the wait is on, by name, and when its usage is back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    waiting_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    waiting_until_ms: Option<u64>,
    summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    completion: Option<WorkflowCompletionSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    turn_envelope: Option<WorkflowTurnEnvelope>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    thinking_traces: Vec<WorkflowNodeThinkingTrace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ran_on: Option<WorkflowNodeRunProvider>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    proof_check_state: Option<super::workflow_proof_checks::WorkflowNodeProofCheckState>,
    created_at_ms: u64,
    started_at_ms: Option<u64>,
    completed_at_ms: Option<u64>,
}

impl WorkflowNodeRun {
    pub fn new(
        id: impl Into<String>,
        node_id: impl Into<String>,
        agent_id: impl Into<String>,
        iteration_index: u64,
        status: WorkflowNodeRunStatus,
    ) -> Self {
        Self {
            id: id.into(),
            node_id: node_id.into(),
            agent_id: agent_id.into(),
            iteration_index,
            status,
            waiting_reason: None,
            workspace_claim_holding_run_id: None,
            waiting_account: None,
            waiting_until_ms: None,
            summary: None,
            completion: None,
            turn_envelope: None,
            thinking_traces: Vec::new(),
            ran_on: None,
            proof_check_state: None,
            created_at_ms: unix_epoch_ms(),
            started_at_ms: None,
            completed_at_ms: None,
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn node_id(&self) -> &str {
        &self.node_id
    }

    pub fn agent_id(&self) -> &str {
        &self.agent_id
    }

    pub fn status(&self) -> WorkflowNodeRunStatus {
        self.status
    }

    pub fn iteration_index(&self) -> u64 {
        self.iteration_index
    }

    pub fn summary(&self) -> Option<&str> {
        self.summary.as_deref()
    }

    pub fn completion(&self) -> Option<&WorkflowCompletionSnapshot> {
        self.completion.as_ref()
    }

    pub fn created_at_ms(&self) -> u64 {
        self.created_at_ms
    }

    pub fn turn_envelope(&self) -> Option<&WorkflowTurnEnvelope> {
        self.turn_envelope.as_ref()
    }

    pub fn thinking_traces(&self) -> &[WorkflowNodeThinkingTrace] {
        &self.thinking_traces
    }

    pub fn ran_on(&self) -> Option<&WorkflowNodeRunProvider> {
        self.ran_on.as_ref()
    }

    pub fn set_ran_on(&mut self, ran_on: WorkflowNodeRunProvider) {
        self.ran_on = Some(ran_on);
    }

    pub fn proof_check_state(
        &self,
    ) -> Option<&super::workflow_proof_checks::WorkflowNodeProofCheckState> {
        self.proof_check_state.as_ref()
    }

    pub fn set_proof_check_state(
        &mut self,
        state: Option<super::workflow_proof_checks::WorkflowNodeProofCheckState>,
    ) {
        self.proof_check_state = state;
    }

    pub fn has_valid_pending_final_output(&self) -> bool {
        self.turn_envelope()
            .and_then(|envelope| {
                envelope.pending_output_submission(WorkflowTurnSubmissionKind::Final)
            })
            .is_some_and(|submission| submission.valid() && submission.warning().is_none())
    }

    pub fn turn_envelope_mut(&mut self) -> Option<&mut WorkflowTurnEnvelope> {
        self.turn_envelope.as_mut()
    }

    pub fn started_at_ms(&self) -> Option<u64> {
        self.started_at_ms
    }

    pub fn completed_at_ms(&self) -> Option<u64> {
        self.completed_at_ms
    }

    pub fn waiting_reason(&self) -> Option<WorkflowNodeWaitingReason> {
        self.waiting_reason
    }

    pub fn waiting_account(&self) -> Option<&str> {
        self.waiting_account.as_deref()
    }

    pub fn waiting_until_ms(&self) -> Option<u64> {
        self.waiting_until_ms
    }

    /// The whole wait of a held node: its reason, account and reset time.
    pub fn held_wait(&self) -> Option<WorkflowNodeWait> {
        Some(WorkflowNodeWait {
            reason: self.waiting_reason?,
            account: self.waiting_account.clone(),
            resets_at_ms: self.waiting_until_ms,
        })
    }

    /// Only a held Ready node waits; any dispatch or outcome ends the wait.
    pub fn set_wait(&mut self, wait: WorkflowNodeWait) {
        if self.status == WorkflowNodeRunStatus::Ready {
            self.waiting_reason = Some(wait.reason);
            self.waiting_account = wait.account;
            self.waiting_until_ms = wait.resets_at_ms;
        }
    }

    pub fn workspace_claim_holding_run_id(&self) -> Option<&str> {
        self.workspace_claim_holding_run_id.as_deref()
    }

    pub fn block_on_workspace_claim(&mut self, holding_run_id: Option<&str>) {
        self.set_status(WorkflowNodeRunStatus::BlockedOnWorkspaceClaim);
        self.workspace_claim_holding_run_id = holding_run_id.map(str::to_owned);
    }

    pub fn set_waiting_reason(&mut self, reason: WorkflowNodeWaitingReason) {
        self.set_wait(reason.into());
    }

    pub fn set_status(&mut self, status: WorkflowNodeRunStatus) {
        self.status = status;
        if status != WorkflowNodeRunStatus::Ready {
            self.waiting_reason = None;
            self.waiting_account = None;
            self.waiting_until_ms = None;
        }
        if status != WorkflowNodeRunStatus::BlockedOnWorkspaceClaim {
            self.workspace_claim_holding_run_id = None;
        }
        if matches!(status, WorkflowNodeRunStatus::Running) && self.started_at_ms.is_none() {
            self.started_at_ms = Some(unix_epoch_ms());
        }
        if matches!(
            status,
            WorkflowNodeRunStatus::Completed
                | WorkflowNodeRunStatus::Failed
                | WorkflowNodeRunStatus::Stopped
        ) {
            self.completed_at_ms = Some(unix_epoch_ms());
        }
    }

    pub fn set_summary(&mut self, summary: Option<String>) {
        self.summary = summary;
    }

    pub fn set_completion(&mut self, completion: Option<WorkflowCompletionSnapshot>) {
        self.completion = completion;
    }

    pub fn set_turn_envelope(&mut self, turn_envelope: Option<WorkflowTurnEnvelope>) {
        self.turn_envelope = turn_envelope;
    }

    pub fn add_thinking_trace(
        &mut self,
        message: impl Into<String>,
    ) -> Option<WorkflowNodeThinkingTrace> {
        let message = message.into();
        if message.trim().is_empty() {
            return None;
        }
        let trace = WorkflowNodeThinkingTrace::new(
            format!("{}-thinking-{}", self.id, self.thinking_traces.len() + 1),
            message,
        );
        self.thinking_traces.push(trace.clone());
        Some(trace)
    }

    pub fn resume(&mut self) {
        self.status = WorkflowNodeRunStatus::Ready;
        self.completed_at_ms = None;
    }

    pub fn redacted_for_node_owner(mut self, owner_user_id: Option<&str>, user_id: &str) -> Self {
        if owner_user_id != Some(user_id) {
            self.turn_envelope = self
                .turn_envelope
                .map(WorkflowTurnEnvelope::redacted_private_inputs);
        }
        self
    }
}

fn default_workflow_node_run_iteration_index() -> u64 {
    1
}
