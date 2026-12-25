import type { SessionProcess } from "./kernel-events.js"
import type { ExtensionGrant } from "./kernel-types-extensions.js"
import type {
  AgentInstance,
  AgentPromptState,
  AgentRuntimeActivity,
  KernelSudoTurn,
  PromptQueueItem,
  RuntimeInteraction,
  SessionInvite,
  SessionMember,
  SessionConfigState,
  RuntimeAttachment,
} from "./kernel-types-runtime.js"
import type {
  WorkflowConsole,
  WorkflowDefinition,
  WorkflowEventDeliveryReceipt,
  WorkflowEndpointRuntimeInstance,
  WorkflowPromptQueueDefinition,
  WorkflowPublicationDefinition,
  WorkflowQueuedPrompt,
  WorkflowRun,
  WorkflowScheduleDefinition,
  WorkflowWatchdogDefinition,
  RoomWorkflowInventory,
} from "./kernel-types-workflow.js"
import type { SessionHistoryOutline } from "./kernel-types-history.js"

/** MP-08 / MP-10: protocol 508 bundles existing, caller-scoped replies. */
export type SessionViewAttachedResponse = {
  SessionViewAttached: {
    attachment: RuntimeAttachment
    state: { SessionState: {
      session: RuntimeSession
      /** Whether the caller owns the Room: only then does the kernel serve it the Browser, Terminal, Files and Extensions. */
      viewer_owns_room: boolean
      agent_activity: Record<string, AgentRuntimeActivity>
      agent_activity_revision: number
      room_workflows: RoomWorkflowInventory
      processes: SessionProcess[]
      jobs?: import("./kernel-events.js").JobView[]
    } }
    history: { SessionHistoryOutline: SessionHistoryOutline }
  }
}

export type RuntimeSession = {
  pinned?: boolean
  pinned_at_ms?: number | null
  id: string
  project_id: string
  alias?: string | null
  workspace_id: string
  worktree_id: string
  owner_user_id?: string
  host_machine_id?: string | null
  host_daemon_id?: string | null
  members?: SessionMember[]
  invites?: SessionInvite[]
  created_at_ms: number
  last_activity_at_ms?: number
  last_used_at_ms?: number | null
  last_prompt_sent_at_ms?: number | null
  status: string
  agent_defaults?: SessionAgentDefaults
  active_provider_run_id: string | null
  connected_cli_count: number
  active_prompt: PromptQueueItem | null
  queued_prompts: PromptQueueItem[]
  prompt_states?: Record<string, AgentPromptState>
  agent_activity?: Record<string, AgentRuntimeActivity>
  agent_activity_revision?: number
  active_interactions?: RuntimeInteraction[]
  notification_errors?: { agent_id: string; subscription_id: string; health: "loop_stopped" | "options_changed" | "subscriber_gone" | "source_gone" }[]
  machine_approval_receipts?: import("./machine-approval-receipts.js").MachineApprovalReceipt[]
  agent_work?: AgentTaskExecution[]
  // Protocol 460: live sudo windows for every client's status row.
  sudo_windows?: KernelSudoTurn[]
  agent_wakes?: AgentWake[]
  metaagent_tasks?: MetaagentTask[]
  queued_metaagent_tasks?: QueuedMetaagentTask[]
  agent_triggers?: AgentTrigger[]
  trigger_deliveries?: TriggerDelivery[]
  focused_agent_id: string | null
  agents: AgentInstance[]
  collaboration_agent_counts?: SessionCollaborationAgentCounts | null
  config_state: SessionConfigState
  workflows?: WorkflowDefinition[]
  workflow_publications?: WorkflowPublicationDefinition[]
  workflow_event_delivery_receipts?: Record<string, WorkflowEventDeliveryReceipt>
  workflow_runs?: WorkflowRun[]
  workflow_runtime_instances?: WorkflowEndpointRuntimeInstance[]
  workflow_prompt_queues?: WorkflowPromptQueueDefinition[]
  workflow_queued_prompts?: WorkflowQueuedPrompt[]
  workflow_schedules?: WorkflowScheduleDefinition[]
  workflow_watchdogs?: WorkflowWatchdogDefinition[]
  workflow_consoles?: WorkflowConsole[]
  workspace_links?: WorkspaceLinkDefinition[]
  workspace_live_sync_mode?: "managed" | "tracked" | "unrestricted" | null
  external_provider_imports?: ExternalProviderImportMetadata[]
  // Setup steps of a new Room while any is unfinished or failed; absent once all are done.
  room_setup?: RoomSetupState
}

export type RoomSetupRequest = {
  git_init?: boolean
  new_worktree?: boolean
  publish?: boolean
}

export type RoomSetupStepId = "git_init" | "worktree" | "publish"
export type RoomSetupStepState = "pending" | "running" | "done" | "failed"
export type RoomSetupState = {
  steps: { id: RoomSetupStepId; state: RoomSetupStepState; message?: string }[]
}

export type RuntimeProjectKind = "default" | "named"
export type RuntimeProjectStatus = "active" | "archived"

export type SessionProjectSelection =
  | { kind: "default" }
  | { kind: "existing"; project_id: string }
  | { kind: "new"; name?: string }

export type RuntimeProject = {
  pinned?: boolean
  pinned_at_ms?: number | null
  id: string
  owner_user_id: string
  workspace_id: string
  workspace_ids?: string[]
  copy_origin?: { kernelId: string; projectId: string }
  name: string
  kind: RuntimeProjectKind
  status: RuntimeProjectStatus
  created_at_ms: number
  updated_at_ms: number
  archived_at_ms?: number | null
}

export type MetaagentTaskStatus = "active" | "paused" | "blocked" | "completed" | "aborted"

export type AgentTriggerBusyPolicy = "queue" | "steer"

/** What a notification trigger listens to: one exit of a workflow, or one outgoing event of an installed App. */
export type AgentTriggerNotificationSource =
  | { workflow: { source_id: string } }
  | { app: { installation_id: string; event_name: string } }

/** Protocol 1006: the Workflows panel's HTTP trigger options. */
export type AgentHttpTriggerOptions = {
  route: string
  methods: Array<"GET" | "POST">
  parser: { kind: "path_template"; template: string } | { kind: "json" | "query_params" | "webhook" }
  mode: "async" | "sync"
  sync_timeout_ms?: number
  poll_ms?: number
  input_schema?: unknown
}

export type AgentTriggerSource = AgentHttpTriggerOptions & {
  kind: "http"; ingress_id: string; port: number
  /** Protocol 1091: what the agents of this address's visitors may use; a machine names only what it offers. */
  visitor_access?: Readonly<Record<string, boolean>>
} | {
  kind: "schedule"
  /** Protocol 1006: the Workflows panel's schedule: an interval, or a six-field cron in a timezone. */
  trigger: { kind: "interval"; every_seconds: number } | { kind: "cron"; expression: string; timezone: string }
  repeat: "once" | "every"
  overlap_policy: "skip" | "queue"
  /** Firings after which a repeating trigger is done; absent never stops. */
  max_runs?: number | null
  next_run_at_ms: number
} | {
  kind: "notification"
  source: AgentTriggerNotificationSource
  subscription_id: string
  /** The source as the picker named it when the trigger was created. */
  display_name: string
  /** Protocol 1003: false while the source's kernel is not reachable or the source is gone. */
  source_available: boolean
}

/** Protocol 900: what fires prompts into an agent's own conversation. */
export type AgentTrigger = {
  id: string
  agent_id: string
  created_by_user_id?: string | null
  source: AgentTriggerSource
  busy_policy: AgentTriggerBusyPolicy
  prompt: string
  enabled: boolean
  created_at_ms: number
  fired: number
  coalesced: number
  last_fired_at_ms?: number | null
  last_outcome?: "started" | "queued" | "steered" | "coalesced" | null
  last_error?: string | null
  /** Protocol 1095: strangers may open this HTTP trigger's public address. Left out while it is off. */
  open_to_everybody?: boolean
  /** Protocol 1096: the address strangers open, as Cloud gave it out. It stays the same when it is shut and opened again. */
  public_url?: string | null
}

/** Protocol 901: a trigger firing the provider did not confirm; the person can resend it once. */
export type TriggerDelivery = {
  prompt_id: string
  trigger_id: string
  agent_id: string
  origin: string
  prompt: string
  busy_policy: AgentTriggerBusyPolicy
  state: "not_confirmed" | "resent"
  recorded_at_ms: number
}

export type MetaagentTask = {
  task_id: string
  metaagent_id: string
  status: MetaagentTaskStatus
  task_markdown: string
  plan_markdown: string
  revision: number
  created_at_ms: number
  updated_at_ms: number
  completed_at_ms?: number | null
  blocked_reason?: string | null
  aborted_reason?: string | null
  completion_summary?: string | null
}

export type QueuedMetaagentTask = {
  id: string
  metaagent_id: string
  source_attachment_id: string
  task_markdown: string
  attachments?: PromptQueueItem["attachments"]
  created_at_ms: number
}

export type ExternalProviderObservedCursor = {
  last_observed_turn_id?: string | null
  last_observed_at_ms?: number | null
  last_observed_merge_key?: string | null
  chariox_owned_observed_prompt_turn_ids?: string[]
}

export type ExternalProviderImportMetadata = {
  external_provider_session_id: string
  external_provider: string
  external_provider_session_provider_id: string
  observed_cursor: ExternalProviderObservedCursor
  last_observed_turn_id?: string | null
  last_observed_at_ms?: number | null
  imported_at_ms: number
}

export type SessionCollaborationAgentCounts = {
  owned_agent_count: number
  other_user_agent_count: number
  total_agent_count: number
  collaborator_count: number
}

export type SessionAgentDefaults = {
  provider: string
  model?: string | null
  effort?: string | null
  service_tier?: string | null
  account_profile?: string | null
  execution_mode?: "build" | "plan" | null
  permission_level?: "required" | "yolo" | null
}

export type RoomListSessionSummary = {
  pinned?: boolean
  pinned_at_ms?: number | null
  id: string
  project_id: string
  kernel_id?: string | null
  kernel_alias?: string | null
  machine_id?: string | null
  machine_alias?: string | null
  alias?: string | null
  repository_state?: "ready" | "not-repository" | "unborn" | null
  workspace_id: string
  worktree_id: string
  workspace_label?: string | null
  directory?: string | null
  worktree_label?: string | null
  workspace_live_sync_mode?: "managed" | "tracked" | "unrestricted" | null
  created_at_ms: number
  last_activity_at_ms?: number
  last_used_at_ms?: number | null
  last_prompt_sent_at_ms?: number | null
  status: string
  connected_cli_count: number
  joined_collaborator_count?: number
  pending_collaboration_invite_count?: number
  activity?: RoomListSessionActivitySummary
  agents?: RoomListAgentSummary[]
  workflows?: RoomListWorkflowSummary[]
}

export type RoomListProjectSummary = RuntimeProject & {
  session_count: number
  last_session_activity_at_ms?: number | null
  joined_collaborator_count: number
  pending_collaboration_invite_count: number
}

export type RoomListSessionActivitySummary = {
  pending_interaction_count?: number
  agent_count: number
  working_agent_count: number
  active_prompt_count: number
  queued_prompt_count: number
  error_agent_count: number
  remote_agent_count?: number
  missing_worker_provider_run_count?: number
  home_proxy_agent_count?: number
  remote_extension_sync_issue_count?: number
  remote_extension_pending_revoke_count?: number
  unread_idle_agent_count?: number
}

export type RoomListItemActivitySummary = {
  working: boolean
  active_prompt_count: number
  queued_prompt_count: number
  error: boolean
  unread_idle_output?: boolean
}

export type RoomListAgentSummary = {
  id: string
  agent_ref: string
  alias?: string | null
  created_at_ms: number
  last_prompt_sent_at_ms?: number | null
  provider: string
  account_profile: string
  account_label?: string | null
  model?: string | null
  variant?: string | null
  permission?: string | null
  workspace_id: string
  worktree_id: string
  workspace_label?: string | null
  directory?: string | null
  worktree_label?: string | null
  runtime_placement: RoomListAgentRuntimePlacement
  extension_grants?: ExtensionGrant[]
  activity?: RoomListItemActivitySummary
}

export type RoomListAgentRuntimePlacement = {
  kernel_id: string
  machine_id: string
  slice_id?: string | null
  slice_name?: string | null
  slice_display_endpoint?: import("./kernel-types-cloud.js").SliceDisplayEndpoint | null
}

export type RoomListWorkflowSummary = {
  id: string
  alias?: string | null
  created_at_ms: number
  activity?: RoomListItemActivitySummary
  nodes?: RoomListWorkflowNodeSummary[]
  edges?: RoomListWorkflowEdgeSummary[]
  endpoints?: RoomListWorkflowEndpointSummary[]
}

export type RoomListWorkflowNodeSummary = {
  id: string
  agent_id: string
  label: string
  wait_for_all_inputs?: boolean
}

export type RoomListWorkflowEdgeSummary = {
  id: string
  from_node_id: string
  to_node_id: string
}

export type RoomListWorkflowEndpointSummary = {
  id: string
  alias?: string | null
  entry_node_id: string
}

export type WorkspaceLinkAttachment = {
  link_id: string
  user_id: string
  machine_id: string
  kernel_id: string
  repo_root: string
  branch?: string | null
  repo_fingerprint?: string | null
  attached_at_ms: number
}

export type WorkspaceLinkDefinition = {
  link_id: string
  session_id: string
  name: string
  created_by_user_id: string
  created_at_ms: number
  attachments?: WorkspaceLinkAttachment[]
}

export type WorkspaceLiveSyncFooterState = "off" | "managed" | "tracked" | "syncing" | "conflict" | "degraded"

export type WorkspaceLiveSyncTargetState = "ready" | "degraded" | "conflict"

export type WorkspaceLiveSyncTargetStatus = {
  link_id: string
  link_name: string
  user_id: string
  machine_id: string
  kernel_id: string
  repo_root: string
  branch?: string | null
  repo_fingerprint?: string | null
  status: WorkspaceLiveSyncTargetState
  attached_at_ms: number
}

export type WorkspaceLiveSyncGroupStatus = {
  group_id: string
  group_name: string
  target_count: number
  ready_targets: number
  degraded_targets: number
  conflicted_targets: number
}

export type WorkspaceLiveSyncConflictSummary = {
  conflict_id: string
  link_id: string
  source_agent_id: string
  target_user_id: string
  target_repo_root: string
  path: string
  next_action: string
}

export type WorkspaceLiveSyncIgnoreStatus = {
  ignore_file?: string | null
  rules: string[]
  force_excludes: string[]
}

export type WorkspaceLiveSyncStatus = {
  session_id: string
  mode: "managed" | "tracked" | "unrestricted"
  footer_state: WorkspaceLiveSyncFooterState
  sync_groups: WorkspaceLiveSyncGroupStatus[]
  targets: WorkspaceLiveSyncTargetStatus[]
  conflicts: WorkspaceLiveSyncConflictSummary[]
  ignore: WorkspaceLiveSyncIgnoreStatus
}

// MP-08 / MP-09 / MP-10 / MP-11 A02, protocol 452; agent_wakes since 459 (A03).
// MP-08 / MP-09 / MP-10 / MP-11 A12: home-owned goal projection.
export type AgentGoal = {
  schema_version: 1; id: string; owner_user_id: string; room_id: string; agent_id: string
  objective: string; original_prompt_id: string; objective_revision: number; created_at_ms: number
  legacy_run_id?: string | null
  active_elapsed_ms: number; waiting_elapsed_ms: number; state_since_ms: number
  check_in_minutes: number; next_check_in_ms: number | null; paused: boolean
  continuation_sequence: number; check_count: number
  evaluation: { origin: "completion_check"; prompt_id: string; work_prompt_id: string; work_provider_run_id: string | null; objective_revision: number; ledger_revision: number; started_at_ms: number; deadline_ms: number; paused_at_ms?: number; lease?: { worker_kernel_id: string; worker_machine_id: string; execution_lease_id: string; leased_agent_id: string }; retried?: boolean; result: Record<string, unknown> | null } | null
  final_answer: string | null; evidence: string[]
}
export type AgentTaskExecution = {
  owner_action?: "question"
  goal?: AgentGoal | null
  /** Local 1023 (row 816): the work is named `work_id` on the wire; the kernel's store keeps `task_id`. */
  work_id: string; room_id: string; owner_user_id: string; agent_id: string; prompt_id: string
  provider_run_id: string | null; revision: number; blocked_revision: number
  /** Local 1023 (row 816): finished work is `completed`. */
  state: "working" | "waiting" | "blocked" | "completed" | "cancelled"
  reason: string
  obligations: { id: string; kind: string; resource_id: string | null; completion_work_id: string | null; status: string; dispatch_state: string }[]
  wait: { registration_ids: string[]; deadline_ms: number | null; started_at_ms: number; inbox_cursor: number; long_wait_notified: boolean; last_checked_at_ms: number } | null
  last_progress_at_ms: number
  correction_used: boolean; pending_prompt_id: string | null
}
// MP-08 / MP-09 / MP-10 / MP-11 A03: one kernel-owned wake source with its receipts.
// `kind` names the driver ("timer", "process", ...); `summary` is the driver's
// redacted one-line description and `detail` its redacted driver-owned data.
export type AgentWake = {
  id: string; work_id: string; room_id: string; agent_id: string; registration_id: string
  kind: string; label: string
  state: "scheduled" | "starting" | "running" | "cancelling" | "fired" | "exited" | "lost" | "cancelled"
  created_at_ms: number; verified_at_ms: number | null; next_due_ms: number | null; interval_ms: number | null
  command: string[]; match_text: string | null; matched_at_ms: number | null; pid: number | null; exit_code: number | null
  summary: string; detail: unknown
  fire_count: number; missed_fires: number; last_fired_at_ms: number | null; last_sequence: number | null
  last_delivery: string | null; last_delivered_at_ms: number | null; last_acknowledged_at_ms: number | null
  alerted_sequence: number | null
}

// MP-08 / MP-09 / MP-10 / MP-11: executor-local durable lane stop receipt.
export type AgentDeadline = {
  session_id: string
  agent_id: string
  deadline_ms: number
  state: "armed" | "reached"
  reached_at_ms: number | null
  stopped_at_ms: number | null
}
