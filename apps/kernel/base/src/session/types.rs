// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::time::{SystemTime, UNIX_EPOCH};

pub use super::metaagent_task::{MetaagentTask, MetaagentTaskStatus};
pub use super::prompt_queue::{
    AgentPromptState, PromptAttachment, PromptCancellation, PromptCompletion, PromptOrigin,
    PromptQueueItem, PromptStatus, PromptSubmissionOutcome,
};
pub use super::prompt_queue::{
    DurablePromptDeliveryPhase, DurablePromptPrivateState, PendingGoal, QueuedNotification,
};
pub use super::queued_metaagent_task::{QueuedMetaagentTask, SkillIntent};
pub use super::runtime_interactions::{
    HandoffChangeLine, HandoffChangeOp, HandoffKind, HandoffReason, HandoffTarget, RuntimeHandoff,
    RuntimeInteraction, RuntimeInteractionBrowserRect, RuntimeInteractionBrowserRegion,
    RuntimeInteractionBrowserVerification, RuntimeInteractionBrowserVerificationOutcome,
    RuntimeInteractionBrowserVerificationResult, RuntimeInteractionChoice,
    RuntimeInteractionChoiceStyle, RuntimeInteractionCustomChoice, RuntimeInteractionInputKind,
    RuntimeInteractionKind, RuntimeInteractionLevel, RuntimeInteractionSecretRequest,
    RuntimeInteractionSignInAction, RuntimeInteractionSubject, RuntimeInteractionUsernameField,
    RuntimeInteractionView, RuntimeProviderLogin,
};
pub use super::runtime_session::{
    AgentSubscriptionError, RuntimeSession, SessionCollaborationAgentCounts,
};
pub use super::runtime_worktrees::{RuntimeWorktreeAssignment, WorktreeIsolationMode};
pub use super::session_config::SessionConfigState;
pub use super::session_identity::{
    CollaborationLevel, CreateSessionRequest, SessionAgentDefaults, SessionInvite, SessionMember,
    DEFAULT_LOCAL_USER_ID,
};
pub use super::session_lifecycle::{SchedulerState, SessionExecutionMode, SessionStatus};
pub use super::workflow_canvas::{
    WorkflowCanvasLayout, WorkflowCanvasLayoutPatch, WorkflowCanvasPoint,
};
pub use super::workflow_definition::{
    WorkflowCodeSourceBinding, WorkflowCodeSourceOrigin, WorkflowDefinition, WorkflowOrigin,
    WorkflowOriginReason, WorkflowOriginSurface, WorkflowRegistrySource, WorkflowSchemaDefinition,
};
pub use super::workflow_diagnostics::{
    WorkflowConsole, WorkflowConsoleEntry, WorkflowFailureCause, WorkflowFailureEvent,
    WorkflowFailureKind, WorkflowFailurePolicy, WorkflowFailurePolicyMode,
};
pub use super::workflow_graph::{
    WorkflowEdgeDefinition, WorkflowEdgeEndpointSide, WorkflowEndpointDefinition,
    WorkflowHandoffValidationPolicy, WorkflowNodeDefinition,
};
pub use super::workflow_outputs::{
    WorkflowArtifactRef, WorkflowCompletionSnapshot, WorkflowHandoffPayload,
    WorkflowIntermediateOutput, WorkflowOutputPayload, WorkflowRunOutputSubmission,
    WorkflowTurnOutputSubmissions, WorkflowTurnSubmissionKind,
};
pub use super::workflow_publication::WorkflowPublicationDefinition;
pub use super::workflow_responsible::{
    ResponsibleForWorkflow, ResponsibleNotice, ResponsibleNoticeKind, WorkflowResponsible,
    WorkflowRunOutcome, WorkflowWaitingOn, OUTCOME_DETAIL_CHARS,
};
pub use super::workflow_run_records::{
    WorkflowMessage, WorkflowNodeRun, WorkflowNodeRunProvider, WorkflowNodeThinkingTrace,
};
pub use super::workflow_runs::WorkflowRun;
pub use super::workflow_scheduling::{
    WorkflowPromptQueueDefinition, WorkflowPublicationInvocationEnvelope, WorkflowQueuedPrompt,
    WorkflowQueuedPromptSource, WorkflowQueuedPromptStatus, WorkflowScheduleDefinition,
    WorkflowScheduleOverlapPolicy, WorkflowScheduleTrigger, WorkflowWatchdogDefinition,
    WorkflowWatchdogPolicy, DEFAULT_WORKFLOW_SCHEDULE_MAX_RUNS,
    DEFAULT_WORKFLOW_WATCHDOG_MAX_WAKEUPS,
};
pub use super::workflow_turns::{
    WorkflowNodeRunStatus, WorkflowNodeWait, WorkflowNodeWaitingReason, WorkflowRunStatus,
    WorkflowRuntimeToolCallEvent, WorkflowTurnEnvelope, WorkflowTurnRuntimeState,
};
pub use super::workspace_links::{WorkspaceLinkAttachment, WorkspaceLinkDefinition};

pub const DEFAULT_WORKFLOW_CODE_MAX_CONCURRENT: u32 = 32;
pub const DEFAULT_WORKFLOW_CODE_MAX_NODES: u32 = 1024;
pub const DEFAULT_WORKFLOW_CODE_MAX_AGENTS: u32 = 1024;
pub const DEFAULT_WORKFLOW_CODE_MAX_EDGES: u32 = 4096;
pub const DEFAULT_WORKFLOW_CODE_MAX_ENDPOINTS: u32 = 1024;
pub const DEFAULT_WORKFLOW_CODE_MAX_QUEUES: u32 = 1024;
pub const DEFAULT_WORKFLOW_CODE_MAX_WATCHDOGS: u32 = 1024;
pub const DEFAULT_WORKFLOW_CODE_MAX_SCHEMA_BYTES: u32 = 1_048_576;
pub const DEFAULT_WORKFLOW_CODE_MAX_GENERATED_PROMPT_BYTES: u32 = 4_194_304;
pub const DEFAULT_WORKFLOW_CODE_SCRIPT_TIMEOUT_MS: u64 = 30_000;
pub const DEFAULT_WORKFLOW_CODE_SCRIPT_MEMORY_BYTES: u64 = 268_443_456;
pub const DEFAULT_WORKFLOW_RUN_MAX_TURNS_SAFETY_LIMIT: usize = 128;

/// Per-thread clock override so tests control session and history timestamps instead of racing wall time.
#[cfg(any(test, feature = "test-support"))]
pub mod test_clock {
    use std::cell::Cell;

    thread_local! {
        static NOW_MS: Cell<Option<u64>> = const { Cell::new(None) };
    }

    pub struct ClockGuard {
        previous: Option<u64>,
    }

    impl ClockGuard {
        pub fn set(&self, now_ms: u64) {
            NOW_MS.set(Some(now_ms));
        }
    }

    impl Drop for ClockGuard {
        fn drop(&mut self) {
            NOW_MS.set(self.previous);
        }
    }

    pub fn pin(now_ms: u64) -> ClockGuard {
        let previous = NOW_MS.replace(Some(now_ms));
        ClockGuard { previous }
    }

    pub(super) fn current_ms() -> Option<u64> {
        NOW_MS.get()
    }
}

pub fn unix_epoch_ms() -> u64 {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(now_ms) = test_clock::current_ms() {
        return now_ms;
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
