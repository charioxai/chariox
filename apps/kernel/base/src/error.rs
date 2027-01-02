// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use thiserror::Error;
mod actionable_refusals;
pub mod provider_profile_refusal;
pub mod runtime_tool;
mod user_domain_refusal;
pub use actionable_refusals::{
    message as actionable_refusal_message, person_message as actionable_refusal_person_message,
    remote_steer_code, LOST_TURN_ENDING_CODE, PROVIDER_DEV_STUB_DISABLED_CODE,
};
pub use provider_profile_refusal::{ProviderProfileRefusal, UsageExhaustion};
pub use user_domain_refusal::HostFailure;
pub use user_domain_refusal::UserDomainRefusalReason;

use crate::provider::ProviderRunState;
use crate::session::SessionStatus;

pub const AGENT_DEADLINE_REACHED: &str = "agent_deadline_reached";

fn format_deadline_utc(deadline_ms: u64) -> Option<String> {
    i64::try_from(deadline_ms)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|deadline| deadline.format("%Y-%m-%d %H:%M:%S UTC").to_string())
}

fn is_internal_agent_id(name: &str) -> bool {
    name.strip_prefix("agent-")
        .is_some_and(|rest| rest.len() >= 16 && rest.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

fn deadline_ms_from_refusal(error: &DaemonError) -> Option<u64> {
    let message = match error {
        DaemonError::MachineRequest { code, message }
        | DaemonError::RelayTransport { code, message, .. }
            if code == AGENT_DEADLINE_REACHED =>
        {
            message.as_str()
        }
        _ => return None,
    };
    let rest = message.split_once("time limit ended at ")?.1;
    let stamp = rest.get(..23)?;
    let parsed = chrono::NaiveDateTime::parse_from_str(stamp, "%Y-%m-%d %H:%M:%S UTC").ok()?;
    u64::try_from(parsed.and_utc().timestamp_millis()).ok()
}

pub fn agent_deadline_refusal(deadline_ms: u64) -> DaemonError {
    let message = format_deadline_utc(deadline_ms).map_or_else(
        || external_request_failure_message(AGENT_DEADLINE_REACHED).into(),
        |time| {
            format!("This agent’s time limit ended at {time}. The owner, or its parent, can extend or clear it with `agent deadline <agent> <duration|none>` and then prompt it again; the same agent continues with its context. Or start a new agent for new work.")
        },
    );
    DaemonError::MachineRequest {
        code: AGENT_DEADLINE_REACHED.into(),
        message,
    }
}

/// One short person-facing sentence for an ended agent time limit.
/// Keeps the UTC format that client notice formatting turns into local clock time.
pub fn agent_deadline_person_message(agent_name: Option<&str>, deadline_ms: Option<u64>) -> String {
    let subject = agent_name
        .map(str::trim)
        .filter(|name| !name.is_empty() && !is_internal_agent_id(name))
        .unwrap_or("This agent");
    match deadline_ms.and_then(format_deadline_utc) {
        Some(time) => format!("{subject}’s time limit ended at {time}."),
        None => format!("{subject}’s time limit ended."),
    }
}

pub fn agent_deadline_person_notice(
    agent_name: Option<&str>,
    deadline_ms: Option<u64>,
    error: &DaemonError,
) -> String {
    agent_deadline_person_message(
        agent_name,
        deadline_ms.or_else(|| deadline_ms_from_refusal(error)),
    )
}

/// Person-facing wording when a kernel refusal reaches a conversation notice.
/// Leaves the agent/CLI `DaemonError` wording untouched while keeping typed commands,
/// flags, and RPC names out of notices shown to people.
pub fn person_error_message(error: &DaemonError) -> String {
    if is_agent_deadline_refusal(error) {
        return agent_deadline_person_notice(None, None, error);
    }
    match error {
        DaemonError::MachineRequest { code, .. } | DaemonError::RelayTransport { code, .. } => {
            if let Some(person) = actionable_refusal_person_message(code) {
                return person.to_string();
            }
        }
        _ => {}
    }
    error.to_string()
}

pub fn is_agent_deadline_refusal(error: &DaemonError) -> bool {
    matches!(
        error,
        DaemonError::MachineRequest { code, .. } | DaemonError::RelayTransport { code, .. }
            if code == AGENT_DEADLINE_REACHED
    )
}

// MP-08 / MP-11: code-based explanations contain no provider/parser values.
// Keep executor, MCP and final socket/cache projections consistent.
pub fn external_request_failure_message(code: &str) -> &'static str {
    if let Some(message) = actionable_refusal_message(code) {
        return message;
    }
    match code {
        "session_not_found" => "session not found; check its name or list available sessions",
        "interaction_closed" => {
            "the decision is no longer open: someone else answered it or it expired"
        }
        "leased_backing_session_refused" => {
            "this session backs a leased agent; use its home session on the kernel that holds the lease"
        }
        "provider_account_duplicate" => {
            "this provider account is already signed in under another profile; use a different account"
        }
        _ => "the kernel refused this request without a reason; update the kernel and try again",
    }
}

pub fn format_duplicate_provider_account_message(provider: &str, existing_label: &str) -> String {
    if provider == "antigravity" {
        return format!(
            "This Google account is already signed in as {existing_label}. Use a different Google account."
        );
    }
    let display = crate::provider::provider_descriptor(provider)
        .map(|descriptor| descriptor.display_name)
        .unwrap_or(provider);
    format!(
        "This {display} account is already signed in as {existing_label}. Use a different account."
    )
}

#[derive(Debug, Error)]
pub enum DaemonError {
    #[error("An account named {label} already exists. Choose another name.")]
    ProviderAccountNameTaken { label: String },
    #[error("{message}")]
    ProviderAccountInUse { message: String },
    #[error(
        "{}",
        format_duplicate_provider_account_message(provider, existing_label)
    )]
    DuplicateProviderAccount {
        provider: String,
        existing_label: String,
    },
    #[error("The code looks incomplete. Copy the whole code, including # and the part after it.")]
    ProviderLoginCodeIncomplete,
    #[error("The code could not be read. Copy the whole code and try again.")]
    ProviderLoginCodeInvalid,
    #[error("This Vault entry is no longer available. Choose another entry or add one in Vault.")]
    ProviderLoginVaultEntryUnavailable,
    #[error(
        "{}",
        provider_profile_refusal::format_local_message(
            requester.as_deref(),
            provider,
            account_name,
            *reason,
            usage.as_deref()
        )
    )]
    ProviderProfileRefused {
        reason: ProviderProfileRefusal,
        provider: String,
        account_name: String,
        requester: Option<String>,
        /// Which allowance ran out and when it resets, when admission read it from the meters.
        /// Boxed so that every `DaemonError` result stays small.
        usage: Option<Box<UsageExhaustion>>,
    },
    #[error("User-domain request refused")]
    UserDomainRefused { reason: UserDomainRefusalReason },
    #[error("invalid daemon configuration for `{field}`: {message}")]
    InvalidConfig {
        field: &'static str,
        message: &'static str,
    },
    #[error("failed while waiting for daemon shutdown signal: {0}")]
    ShutdownSignal(std::io::Error),
    /// A machine file, pairing or gateway request that cannot be done; `message` already
    /// says what to do next and `code` is the typed outcome the caller sees.
    #[error("{message}")]
    MachineRequest { code: String, message: String },
    /// The owner revoked a gateway's key on this kernel; it gets no request and no stream.
    #[error("this kernel's owner revoked that gateway (unpaired or revoked)")]
    GatewayKeyRevoked,
    /// The provider refused a prompt dispatch and `message` is its own reason.
    /// Kernel-side dispatch errors never use this variant.
    #[error("{message}")]
    ProviderRefusal { message: String },
    #[error("Cloud rate limited kernel discovery (HTTP 429), retry in {seconds} seconds")]
    CloudDiscoveryLimited { seconds: u64 },
    #[error("local transport `{operation}` failed: {message}")]
    LocalTransport {
        operation: &'static str,
        message: String,
    },
    /// Workflow-code compilation hit its OS CPU cap (`RLIMIT_CPU`).
    /// `Display` is the plain reason shown to people; agent tool results add the cap and limit.
    #[error("the workflow script used up its CPU time")]
    WorkflowCodeCpuLimitExceeded { cpu_limit_seconds: u64 },
    /// The isolated workflow compiler ended without an answer. `message` is the whole plain
    /// sentence for people and agents; the compiler's own output goes to the kernel log only.
    #[error("{message}")]
    WorkflowCodeCompilerStopped { message: String },
    #[error(
        "{}",
        crate::durable_state::storage_full::client_message(volume.as_deref())
    )]
    StorageFull { volume: Option<String> },
    #[error("the worker rejected the prompt before admission ({reason:?})")]
    RemotePromptRejected {
        reason: crate::transport::relay_peer::LeasedPromptRejection,
    },
    /// MP-08 / MP-11: preserve mapped executor semantics for external grants and sudo.
    /// `message` is the kernel's own text with secret-shaped values cut out.
    #[error("{message}")]
    ExternalRequestFailed {
        code: String,
        message: String,
        retryable: bool,
    },
    #[error(
        "relay transport `{operation}` failed with code `{code}` (retryable={retryable}): {message}"
    )]
    RelayTransport {
        operation: &'static str,
        code: String,
        message: String,
        retryable: bool,
    },
    /// Internal provenance for a definitive cleanup absence reply. The relay
    /// authenticates/routes the response from its pending request's target;
    /// this is not a new wire error or an end-to-end signed error payload.
    #[error("worker `{worker_kernel_id}` reported `{resource_id}` absent ({code})")]
    RelayPeerCleanupAbsent {
        worker_kernel_id: String,
        resource_id: String,
        code: &'static str,
    },
    #[error("kernel runtime role `{role}` does not allow `{operation}`")]
    KernelRuntimeRoleDenied {
        role: &'static str,
        operation: &'static str,
    },
    #[error("authenticated relay caller does not own `{resource_id}`")]
    LeaseCallerUnauthorized { resource_id: String },
    #[error("browser controller action was cancelled (controller fenced: {controller_fenced})")]
    BrowserControllerActionCancelled { controller_fenced: bool },
    #[error(
        "browser controller restarted at generation {runtime_generation} before the operation"
    )]
    BrowserControllerRecoveryRequired { runtime_generation: u64 },
    /// App open diagnostics use the existing non-retryable request-error
    /// envelope. This internal error is not a serialized protocol type.
    #[error("App view unavailable: {message}")]
    AppViewUnavailable { message: String },
    #[error("internal invariant `{operation}` failed: {message}")]
    InternalInvariant {
        operation: &'static str,
        message: String,
    },
    #[error("worker cleanup failed for `{agent_id}`; agent retained. Resolve the reported failure and retry cleanup: {source}")]
    AgentWorkerCleanup {
        agent_id: String,
        #[source]
        source: Box<DaemonError>,
    },
    #[error("provider account copy failed: {message}")]
    ProviderAccountCopy {
        code: &'static str,
        message: String,
        retryable: bool,
    },
    /// The sentence is the one the owner reads in the unlock popup.
    #[error("{message}")]
    VaultUnlock {
        code: &'static str,
        message: String,
        retryable: bool,
    },
    #[error("managed context `{operation}` failed: {message}")]
    ManagedContext {
        code: &'static str,
        operation: &'static str,
        message: String,
        retryable: bool,
    },
    #[error("session `{session_id}` was not found")]
    SessionNotFound { session_id: String },
    #[error("session alias `{alias}` is invalid: {message}")]
    InvalidSessionAlias {
        alias: String,
        message: &'static str,
    },
    #[error(
        "session alias `{alias}` is already in use by session `{session_id}` in workspace `{workspace_id}`; choose another alias or use that session"
    )]
    SessionAliasConflict {
        workspace_id: String,
        alias: String,
        session_id: String,
    },
    #[error("session reference `{session_ref}` is ambiguous: {matches:?}")]
    AmbiguousSessionRef {
        session_ref: String,
        matches: Vec<String>,
    },
    #[error("workflow `{workflow_id}` was not found in session `{session_id}`")]
    WorkflowNotFound {
        session_id: String,
        workflow_id: String,
    },
    #[error("workflow publication `{publication_ref}` was not found in session `{session_id}`")]
    WorkflowPublicationNotFound {
        session_id: String,
        publication_ref: String,
    },
    #[error("workflow endpoint `{endpoint_id}` was not found in workflow `{workflow_id}` for session `{session_id}`")]
    WorkflowEndpointNotFound {
        session_id: String,
        workflow_id: String,
        endpoint_id: String,
    },
    #[error("workflow node `{node_id}` was not found in workflow `{workflow_id}` for session `{session_id}`")]
    WorkflowNodeNotFound {
        session_id: String,
        workflow_id: String,
        node_id: String,
    },
    #[error("workflow node `{node_id}` references missing agent `{agent_id}` in workflow `{workflow_id}` for session `{session_id}`")]
    WorkflowNodeAgentMissing {
        session_id: String,
        workflow_id: String,
        node_id: String,
        agent_id: String,
    },
    #[error("workflow node `{node_id}` in workflow `{workflow_id}` for session `{session_id}` does not support required control `{operation}` on agent `{agent_id}`")]
    WorkflowNodeControlUnsupported {
        session_id: String,
        workflow_id: String,
        node_id: String,
        agent_id: String,
        operation: &'static str,
    },
    #[error("workflow `{workflow_id}` in session `{session_id}` already has a node for agent `{agent_id}`")]
    WorkflowNodeConflict {
        session_id: String,
        workflow_id: String,
        agent_id: String,
    },
    #[error("workflow edge `{edge_id}` was not found in workflow `{workflow_id}` for session `{session_id}`")]
    WorkflowEdgeNotFound {
        session_id: String,
        workflow_id: String,
        edge_id: String,
    },
    #[error("workflow run `{workflow_run_id}` was not found in session `{session_id}`")]
    WorkflowRunNotFound {
        session_id: String,
        workflow_run_id: String,
    },
    #[error("workflow launch for endpoint `{endpoint_id}` in workflow `{workflow_id}` was rejected in session `{session_id}`: {message}")]
    WorkflowLaunchRejected {
        session_id: String,
        workflow_id: String,
        endpoint_id: String,
        message: String,
    },
    #[error("workflow edge `{from_node_id}` -> `{to_node_id}` already exists in workflow `{workflow_id}` for session `{session_id}`")]
    WorkflowEdgeConflict {
        session_id: String,
        workflow_id: String,
        from_node_id: String,
        to_node_id: String,
    },
    #[error("workflow `{workflow_id}` in session `{session_id}` has revision {current_revision}, expected {expected_revision}; refresh and retry")]
    WorkflowRevisionConflict {
        session_id: String,
        workflow_id: String,
        expected_revision: u64,
        current_revision: u64,
    },
    #[error("prompt setting `{id}` changed: expected revision {expected_revision}, current revision {current_revision}; refresh and retry")]
    PromptSettingConflict {
        id: String,
        expected_revision: u64,
        current_revision: u64,
    },
    #[error("workflow alias `{alias}` is invalid: {message}")]
    InvalidWorkflowAlias {
        alias: String,
        message: &'static str,
    },
    #[error("workflow alias `{alias}` is already in use for session `{session_id}`")]
    WorkflowAliasConflict { session_id: String, alias: String },
    #[error("workflow endpoint alias `{alias}` is invalid: {message}")]
    InvalidWorkflowEndpointAlias {
        alias: String,
        message: &'static str,
    },
    #[error("workflow endpoint alias `{alias}` is already in use for workflow `{workflow_id}` in session `{session_id}`")]
    WorkflowEndpointAliasConflict {
        session_id: String,
        workflow_id: String,
        alias: String,
    },
    #[error("workflow node reference `{reference}` is invalid in workflow `{workflow_id}` for session `{session_id}`: {message}")]
    InvalidWorkflowGraphReference {
        session_id: String,
        workflow_id: String,
        reference: String,
        message: &'static str,
    },
    #[error("workflow publication trace exposure is invalid: {message}")]
    InvalidWorkflowPublicationTraceExposure { message: String },
    #[error("workflow run `{workflow_run_id}` cannot perform `{operation}` while {status:?}")]
    InvalidWorkflowRunState {
        workflow_run_id: String,
        status: crate::session::WorkflowRunStatus,
        operation: &'static str,
    },
    #[error("workflow handoff validation failed for edge `{edge_id}` in workflow `{workflow_id}` for session `{session_id}`: {message}")]
    WorkflowHandoffValidationFailed {
        session_id: String,
        workflow_id: String,
        edge_id: String,
        message: String,
    },
    #[error("workspace claim conflict in workspace `{workspace_id}` worktree `{worktree_id}`: `{requested_operation}` for session `{requested_session_id}` conflicts with `{existing_operation}` for session `{existing_session_id}`")]
    WorkspaceClaimConflict {
        workspace_id: String,
        worktree_id: String,
        existing_session_id: String,
        existing_operation: Box<String>,
        existing_workflow_run_id: Option<Box<String>>,
        requested_session_id: String,
        requested_operation: Box<String>,
    },
    #[error("invalid session transition for `{session_id}`: {from} -> {to}")]
    InvalidSessionTransition {
        session_id: String,
        from: SessionStatus,
        to: SessionStatus,
    },
    #[error("machine `{machine_id}` is not accepting remote execution leases")]
    RemoteLeasesDisabled { machine_id: String },
    #[error("execution lease `{lease_id}` was not found")]
    ExecutionLeaseNotFound { lease_id: String },
    #[error("leased agent `{leased_agent_id}` was not found")]
    LeasedAgentNotFound { leased_agent_id: String },
    #[error(
        "leased agent `{leased_agent_id}` is not running home prompt `{home_prompt_id}` on worker run `{worker_provider_run_id}`: {reason}"
    )]
    LeasedPromptNotCurrent {
        leased_agent_id: String,
        home_prompt_id: String,
        worker_provider_run_id: String,
        reason: &'static str,
    },
    #[error(
        "leased agent `{leased_agent_id}` is still running home prompt `{home_prompt_id}`, on another provider run than `{worker_provider_run_id}`; retry the completion once the home follows that run"
    )]
    LeasedPromptRunChanged {
        leased_agent_id: String,
        home_prompt_id: String,
        worker_provider_run_id: String,
    },
    #[error("{message}")]
    NoRemoteKernelAvailable {
        machine_ref: String,
        provider: String,
        message: String,
    },
    #[error("attachment `{attachment_id}` was not found")]
    AttachmentNotFound { attachment_id: String },
    #[error("attachment `{attachment_id}` does not belong to session `{session_id}`")]
    AttachmentNotInSession {
        session_id: String,
        attachment_id: String,
    },
    #[error("session `{session_id}` cannot perform `{operation}` while {status}")]
    SessionOperationNotAllowed {
        session_id: String,
        status: SessionStatus,
        operation: &'static str,
    },
    #[error("user `{user_id}` is not a member of session `{session_id}`")]
    SessionAccessDenied { session_id: String, user_id: String },
    #[error(
        "session `{session_id}` backs a leased agent; use its home session `{home_session_id}` on the kernel that holds the lease"
    )]
    LeasedBackingSessionRefused {
        session_id: String,
        home_session_id: String,
    },
    #[error(
        "user `{user_id}` cannot perform `{operation}` on `{resource}` owned by `{owner_user_id}`"
    )]
    OwnershipAccessDenied {
        user_id: String,
        owner_user_id: String,
        resource: String,
        operation: &'static str,
    },
    #[error("{source}. {action}")]
    WorkflowStartRefused {
        source: Box<DaemonError>,
        action: &'static str,
    },
    #[error("session-scoped request `{operation}` requires authenticated user identity")]
    MissingSessionCallerIdentity { operation: String },
    #[error("session `{session_id}` has no active prompt")]
    NoActivePrompt { session_id: String },
    #[error("session `{session_id}` rejected the config change while a prompt is running")]
    ConfigChangeRejectedWhilePromptRunning { session_id: String },
    #[error("provider adapter `{adapter_key}` was not found")]
    ProviderAdapterNotFound { adapter_key: String },
    #[error("{}", actionable_refusals::PROVIDER_DEV_STUB_DISABLED_MESSAGE)]
    ProviderDevStubDisabled,
    #[error("provider adapter `{adapter_key}` does not support managed workspace live sync write enforcement: {message}")]
    ProviderWorkspaceLiveSyncUnsupported {
        adapter_key: String,
        message: String,
    },
    #[error("provider adapter `{adapter_key}` could not resolve executable `{executable}`")]
    ProviderExecutableNotFound {
        adapter_key: String,
        executable: String,
    },
    #[error("provider run `{provider_run_id}` was not found")]
    ProviderRunNotFound { provider_run_id: String },
    #[error("provider run `{provider_run_id}` does not belong to session `{session_id}`")]
    ProviderRunNotInSession {
        session_id: String,
        provider_run_id: String,
    },
    #[error("provider run `{provider_run_id}` cannot perform `{operation}` while {state}")]
    InvalidProviderRunState {
        provider_run_id: String,
        state: ProviderRunState,
        operation: &'static str,
    },
    #[error(
        "session `{session_id}` has inconsistent active provider run state: active={active_provider_run_id:?}, requested={requested_provider_run_id}`"
    )]
    InconsistentActiveProviderRun {
        session_id: String,
        active_provider_run_id: Option<String>,
        requested_provider_run_id: String,
    },
    #[error("session `{session_id}` has no active provider run")]
    NoActiveProviderRun { session_id: String },
    #[error("provider run `{provider_run_id}` has no PTY process")]
    PtyProcessNotFound { provider_run_id: String },
    #[error("idle provider process for run `{provider_run_id}` exited before prompt submission")]
    IdleProviderProcessExited { provider_run_id: String },

    #[error("{}", actionable_refusals::LOST_TURN_ENDING_MESSAGE)]
    LostTurnEnding,

    #[error("OpenCode rejected the steering prompt with HTTP 409 Conflict")]
    OpenCodeSteerConflict,

    /// Internal proof that a steer was not submitted or was explicitly rejected.
    /// Unclassified errors may follow a provider write and cannot authorize replay.
    #[error("provider did not accept steering: {source}")]
    ProviderPromptSteerRejected {
        #[source]
        source: Box<DaemonError>,
    },
    /// The turn a steer was meant for ended before the provider could take the steer.
    #[error("active {provider} turn settled before steering delivery (run `{provider_run_id}`)")]
    SteeredTurnEnded {
        provider_run_id: String,
        provider: &'static str,
    },
    /// The provider holds the steer, but the outside event for it was not recorded.
    /// The caller must not send it again; the message carries only the kernel's own id.
    #[error(
        "steer `{steer_id}` was delivered but its event was not recorded; do not send it again"
    )]
    SteerDeliveredEventUnrecorded { steer_id: String },
    /// The other machine did not confirm a queued message that was sent into its running turn.
    /// `held`: the message is saved as waiting and settles by itself once that machine answers.
    #[error("{}", actionable_refusals::remote_steer_message(*.held))]
    RemoteQueuedSteerUnconfirmed { held: bool, cause: Box<DaemonError> },
    /// A steer was written but its acknowledgement failed, so the provider may
    /// already hold it. Replaying it could show the agent the message twice.
    #[error("provider steer for run `{provider_run_id}` was not confirmed and is not replayed")]
    ProviderPromptSteerUnconfirmed { provider_run_id: String },
    #[error("provider protocol `{operation}` failed for run `{provider_run_id}`: {message}")]
    ProviderProtocol {
        provider_run_id: String,
        operation: &'static str,
        message: String,
    },
    #[error("native provider checkpoint failed: {reason}")]
    NativeProviderCheckpoint {
        reason: crate::provider::NativeCheckpointFailure,
    },
    #[error("failed to spawn PTY for provider run `{provider_run_id}`: {message}")]
    PtySpawn {
        provider_run_id: String,
        message: String,
    },
    #[error("too many open files in this kernel; close a terminal and try again")]
    TooManyOpenFiles,
    #[error("failed to clean up PTY for provider run `{provider_run_id}`: {message}")]
    PtyCleanup {
        provider_run_id: String,
        message: String,
    },
    #[error("failed to write PTY input for provider run `{provider_run_id}`: {message}")]
    PtyWrite {
        provider_run_id: String,
        message: String,
    },
    #[error(
        "failed to resize PTY for provider run `{provider_run_id}` to {cols}x{rows}: {message}"
    )]
    PtyResize {
        provider_run_id: String,
        cols: u16,
        rows: u16,
        message: String,
    },
    #[error("attachment `{attachment_id}` is not allowed to use capability `{capability}` in session `{session_id}`")]
    AttachmentCapabilityDenied {
        session_id: String,
        attachment_id: String,
        capability: &'static str,
    },
    #[error("path `{path}` is outside session `{session_id}` worktree `{worktree_root}`")]
    PathOutsideWorktree {
        session_id: String,
        path: String,
        worktree_root: String,
    },
    #[error("failed to inspect filesystem for session `{session_id}` at `{path}`: {message}")]
    FilesystemCapabilityFailed {
        session_id: String,
        path: String,
        message: String,
    },
    #[error("failed to update file for session `{session_id}` at `{path}`: {message}")]
    FileEditFailed {
        session_id: String,
        path: String,
        message: String,
    },
    #[error(
        "git inspection failed for session `{session_id}` in `{working_directory}`: {message}"
    )]
    GitCapabilityFailed {
        session_id: String,
        working_directory: String,
        message: String,
    },
    #[error("file transfer failed for session `{session_id}`: {message}")]
    TransferCapabilityFailed { session_id: String, message: String },
    #[error("invalid transfer display name `{display_name}` for session `{session_id}`")]
    InvalidTransferDisplayName {
        session_id: String,
        display_name: String,
    },
    #[error("screenshot capture failed for session `{session_id}`: {message}")]
    ScreenshotCapabilityFailed { session_id: String, message: String },
    #[error("local harness timed out waiting for terminal output for session `{session_id}` after {timeout_ms}ms")]
    LocalHarnessTimeout { session_id: String, timeout_ms: u64 },
    #[error("session history failed for {session_id:?}: {operation}: {message}")]
    SessionHistoryFailed {
        session_id: Option<String>,
        operation: &'static str,
        message: String,
    },
    #[error("agent `{agent_id}` was not found")]
    AgentNotFound { agent_id: String },
    #[error("agent `{agent_id}` does not belong to session `{session_id}`")]
    AgentNotInSession {
        session_id: String,
        agent_id: String,
    },
    #[error("agent alias `{alias}` is already in use for session `{session_id}`")]
    AgentAliasConflict { session_id: String, alias: String },
}

impl DaemonError {
    /// Names the agent or default that asked for the refused provider account,
    /// keeping any more specific requester already attached.
    pub fn for_provider_profile_requester(mut self, requester: impl Into<String>) -> Self {
        if let Self::ProviderProfileRefused {
            requester: slot @ None,
            ..
        } = &mut self
        {
            *slot = Some(requester.into());
        }
        self
    }

    pub fn workspace_claim_holding_run_id(&self) -> Option<&str> {
        match self {
            Self::WorkspaceClaimConflict {
                existing_workflow_run_id,
                ..
            } => existing_workflow_run_id.as_deref().map(String::as_str),
            _ => None,
        }
    }

    pub fn steer_not_submitted(self, steering: bool) -> Self {
        if steering {
            Self::ProviderPromptSteerRejected {
                source: Box::new(self),
            }
        } else {
            self
        }
    }

    /// The message is in the running turn, or may be: only the confirmation or the record of it is missing.
    pub fn steer_may_have_arrived(&self) -> bool {
        matches!(
            self,
            Self::SteerDeliveredEventUnrecorded { .. }
                | Self::ProviderPromptSteerUnconfirmed { .. }
        )
    }

    /// Whether a steer was refused only because the turn it was meant for had ended. A worker's
    /// refusal carries the reason in its text.
    pub fn steered_turn_ended(&self) -> bool {
        match self {
            Self::SteeredTurnEnded { .. } => true,
            Self::ProviderPromptSteerRejected { source } => source.steered_turn_ended(),
            Self::RelayTransport { code, message, .. } => {
                code == "no_active_prompt"
                    || (code == "prompt_steer_rejected"
                        && message.contains("turn settled before steering delivery"))
            }
            _ => false,
        }
    }

    /// The message is certainly not in the running turn: the provider or the other machine refused it,
    /// or it was never sent.
    pub fn steer_was_refused(&self) -> bool {
        match self {
            Self::ProviderPromptSteerRejected { .. } | Self::OpenCodeSteerConflict => true,
            Self::RelayTransport { code, .. } => {
                matches!(code.as_str(), "no_active_prompt" | "prompt_steer_rejected")
            }
            Self::LocalTransport { operation, .. } => {
                *operation == crate::boundary_constants::UNREACHED_BEFORE_SEND_OPERATION
            }
            _ => false,
        }
    }

    /// True when a worker reports that the prompt it was asked to settle is no
    /// longer active. Prefer the stable relay code; retain text compatibility
    /// for older peers that did not project a typed refusal.
    pub fn is_no_active_prompt(&self) -> bool {
        match self {
            Self::NoActivePrompt { .. } => true,
            Self::RelayTransport { code, .. } if code == "no_active_prompt" => true,
            Self::LocalTransport { message, .. } | Self::RelayTransport { message, .. } => {
                message.contains("no active prompt")
                    || message.contains("NoActivePrompt")
                    || message.contains("no_active_prompt")
            }
            _ => false,
        }
    }

    /// The worker answered that the prompt a completion names is not its current
    /// one, so the home's prompt already settled there.
    pub fn is_leased_prompt_not_current(&self) -> bool {
        matches!(self, Self::LeasedPromptNotCurrent { .. })
            || self
                .is_exact_peer_refusal(crate::transport::relay_peer::LEASED_PROMPT_NOT_CURRENT_CODE)
    }

    /// The worker answered that the home's prompt is still running there, on
    /// another provider run than the completion named. The prompt has not
    /// settled, so the home keeps its turn active.
    pub fn is_leased_prompt_run_changed(&self) -> bool {
        matches!(self, Self::LeasedPromptRunChanged { .. })
            || self
                .is_exact_peer_refusal(crate::transport::relay_peer::LEASED_PROMPT_RUN_CHANGED_CODE)
    }

    /// The relay or the worker kernel answered the request with an error, and nothing came of
    /// it. An answer that was lost is no refusal: see [`Self::is_peer_answer_lost`].
    pub fn is_answered_peer_refusal(&self) -> bool {
        matches!(
            self,
            Self::RelayTransport {
                operation: "read relay peer response" | "read temporary relay peer response",
                code,
                ..
            } if !leaves_the_peer_unknown(code)
        )
    }

    /// The worker's browser controller answered `ok: false`: a final answer to
    /// the action, so no receipt recovery has anything to find.
    pub fn is_browser_controller_failure(&self) -> bool {
        matches!(
            self,
            Self::RelayTransport {
                operation: "read relay peer response",
                code,
                ..
            } if code == crate::boundary_constants::BROWSER_CONTROLLER_FAILED_CODE
        )
    }

    /// The other kernel got the request, or may have, and its answer is not to be had: the link
    /// to it dropped, the wait ran out, or it ran the request and no longer keeps the answer.
    /// What it did is unknown here.
    pub fn is_peer_answer_lost(&self) -> bool {
        match self {
            Self::RelayTransport { code, .. } => leaves_the_peer_unknown(code),
            Self::LocalTransport {
                operation: "read relay peer response",
                message,
            } => message.starts_with(crate::boundary_constants::RELAY_PEER_RESPONSE_TIMED_OUT),
            _ => false,
        }
    }

    fn is_exact_peer_refusal(&self, expected_code: &str) -> bool {
        matches!(
            self,
            Self::RelayTransport {
                operation: "read relay peer response" | "read temporary relay peer response",
                code,
                retryable: false,
                ..
            } if code == expected_code
        )
    }
}

/// The error codes of a request the other kernel may have carried out.
fn leaves_the_peer_unknown(code: &str) -> bool {
    use crate::boundary_constants::{
        PEER_ANSWER_DROPPED_CODE, PEER_DIRECT_AMBIGUOUS_CODE, PEER_DIRECT_DISCONNECTED_CODE,
    };
    matches!(
        code,
        "target_disconnected"
            | chariox_relay::protocol::REPLY_BACKPRESSURE_CODE
            | PEER_ANSWER_DROPPED_CODE
            | PEER_DIRECT_DISCONNECTED_CODE
            | PEER_DIRECT_AMBIGUOUS_CODE
    )
}

#[cfg(test)]
mod peer_delivery_error_tests {
    use super::DaemonError;

    #[test]
    fn row2125_reply_backpressure_leaves_the_peer_unknown_unlike_target_backpressure() {
        let on_the_way_back = DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: chariox_relay::protocol::REPLY_BACKPRESSURE_CODE.into(),
            message: "the relay queue carrying the peer reply is full".into(),
            retryable: true,
        };
        assert!(on_the_way_back.is_peer_answer_lost());
        assert!(!on_the_way_back.is_answered_peer_refusal());

        let on_the_way_there = DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: chariox_relay::protocol::TARGET_BACKPRESSURE_CODE.into(),
            message: "target daemon relay queue is full".into(),
            retryable: true,
        };
        assert!(!on_the_way_there.is_peer_answer_lost());
        assert!(on_the_way_there.is_answered_peer_refusal());
    }

    #[test]
    fn row3016_agent_deadline_refusal_and_person_notice_stay_separate() {
        let deadline_ms = 1_798_536_480_000; // 2026-12-29 09:28:00 UTC
        let refusal = super::agent_deadline_refusal(deadline_ms);
        let agent_text = refusal.to_string();
        assert!(
            agent_text.contains("`agent deadline <agent> <duration|none>`"),
            "agent instruction must remain intact: {agent_text}"
        );

        let named =
            super::agent_deadline_person_notice(Some("worker-1"), Some(deadline_ms), &refusal);
        assert_eq!(
            named,
            "worker-1’s time limit ended at 2026-12-29 09:28:00 UTC."
        );
        assert!(!named.contains('`') && !named.contains("agent deadline"));

        let from_error = super::person_error_message(&refusal);
        assert_eq!(
            from_error,
            "This agent’s time limit ended at 2026-12-29 09:28:00 UTC."
        );

        let peer_refusal = DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: super::AGENT_DEADLINE_REACHED.into(),
            message: agent_text,
            retryable: false,
        };
        assert_eq!(
            super::agent_deadline_person_notice(
                Some("agent-0123456789abcdef0123456789abcdef"),
                None,
                &peer_refusal,
            ),
            "This agent’s time limit ended at 2026-12-29 09:28:00 UTC."
        );
    }

    #[test]
    fn row3016_person_error_messages_contain_no_typed_commands_or_rpc_names() {
        let codes = [
            "provider_profile_unavailable",
            super::PROVIDER_DEV_STUB_DISABLED_CODE,
            "agent_not_in_session",
            "agent_not_found",
            "attachment_not_found",
            "attachment_not_in_session",
            "no_active_prompt",
            "prompt_steer_rejected",
            "heartbeat_interval_not_routable",
            "secret_link_unavailable",
            "vault_locked",
            "target_vault_locked",
            "secret_request_exists",
            "secret_request_invalid",
            "secret_request_denied",
            "secret_request_unknown",
            super::AGENT_DEADLINE_REACHED,
            "agent_deadline_invalid",
            "agent_deadline_cleanup_pending",
            "slice_needs_new_worker",
            "slice_placement_unavailable",
            "kernel_unknown",
            "kernel_ambiguous",
            "kernel_offline",
            "kernel_unpaired",
            "kernel_access_ended",
            "kernel_request_timeout",
            "steer_unconfirmed",
            "kernel_connection_lost",
        ];
        let forbidden = [
            "`",
            "--",
            "agent deadline",
            "agent spawn",
            "chariox ",
            "ListAgents",
            "GetSessionState",
            "AttachToSession",
            "SetAgentDeadline",
            "GetAgentDeadline",
            "ListProviderAccountProfiles",
            "CHARIOX_PROVIDER_DEV_STUB",
        ];
        for code in codes {
            let err = DaemonError::MachineRequest {
                code: code.into(),
                message: super::actionable_refusal_message(code)
                    .unwrap_or("raw refusal with `agent spawn --slice new`")
                    .into(),
            };
            let person = super::person_error_message(&err);
            assert!(!person.trim().is_empty(), "empty person text for {code}");
            for token in forbidden {
                assert!(
                    !person.contains(token),
                    "person message for `{code}` leaked `{token}`: {person}"
                );
            }
        }
    }
}
