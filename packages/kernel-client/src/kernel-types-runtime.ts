// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { AppActionLabel } from "./kernel-types-apps.js"
import type { ExtensionGrant } from "./kernel-types-extensions.js"
import type { ExternalProviderImportMetadata, RuntimeSession } from "./kernel-types-session.js"
import type { PromptAttachmentPart, RuntimeProviderRun } from "./kernel-types-provider.js"

export type SessionMember = {
  user_id: string
  joined_at_ms: number
  invited_by_user_id?: string | null
  collaboration_level?: CollaborationLevel
}

export type SessionInvite = {
  invite_id: string
  session_id: string
  created_by_user_id: string
  created_at_ms: number
  expires_at_ms?: number | null
  max_uses?: number | null
  used_count: number
  revoked_at_ms?: number | null
  collaboration_level?: CollaborationLevel
}

export type CollaborationLevel = "private" | "transparent" | "full"

export type AgentPromptState = {
  active_prompt: PromptQueueItem | null
  queued_prompts: PromptQueueItem[]
}

export type AgentRuntimeActivity = {
  status: "idle" | "working" | "error" | "ended_deadline"
  prompt_status: "none" | "queued" | "dispatching" | "running" | "cancelling" | "settling"
  busy: boolean
  active_prompt_count?: number
  queued_prompt_count?: number
  unread_idle_output: boolean
  /** The agent is registered for an event the kernel controls (a timer, a wake, a subscription, the person's answer on a card). */
  waiting?: boolean
  queued_prompt_controls?: Record<string, AgentQueuedPromptControl>
  active_turn?: AgentActiveTurn | null
  last_completed_turn?: CompletedGitTurnActionProjection | null
  liveness?: AgentLiveness
}

/** What an agent waits on and how long it has been quiet; absent while there is nothing to say. */
export type AgentLiveness = {
  last_activity_at_ms?: number
  waiting_on?: AgentWaitingOn
  /** Every event the waiting task would wake on, oldest first; `waiting_on` names only the oldest. */
  waiting_events?: AgentWaitEvent[]
  stalled?: boolean
  /** What the person's Stop of this agent ends besides its turn; absent when nothing. Every client confirms a Stop with it. */
  stop_ends?: AgentStopTarget[]
}

export type AgentStopTarget = {
  kind: "sub_agent" | "command" | "terminal" | "job" | "timer" | "declared" | "source"
  label: string
}

export type AgentWaitKind = "provider" | "background_command" | "timer" | "declared" | "source" | "sub_agent" | "command_paused" | "command_held" | "card" | "tool"

export type AgentWaitingOn = {
  kind: AgentWaitKind
  detail?: string
  resource?: "memory" | "disk"
  since_ms: number
  /** A timer's due time. */
  due_at_ms?: number
}

export type AgentWaitEvent = {
  id: string
  kind: AgentWaitKind
  /** In plain words: "sub-agent sub-agent-1", "timer check the build", "your answer on 'Value for the Vault'". */
  label: string
  since_ms: number
  due_at_ms?: number
  work_id: string
  wait_started_at_ms: number
  cancel_wake_id?: string
}

export type AgentQueuedPromptControl = {
  prompt_id: string
  status: string
  can_steer: boolean
  can_cancel: boolean
  steer_disabled_reason?: string | null
  cancel_disabled_reason?: string | null
}

export type AgentActiveTurn = {
  prompt_id: string
  provider_run_id?: string | null
  source_attachment_id?: string | null
  prompt_origin?: "chariox" | "external" | string | null
  external_provider?: string | null
  external_provider_session_id?: string | null
  external_provider_turn_id?: string | null
  status: "none" | "queued" | "running" | "cancelling" | "settling"
  phase: "accepted" | "awaiting_first_output" | "thinking" | "streaming" | "settling"
  started_at_ms?: number | null
}

export type CompletedGitTurnActionProjection = {
  turn_id: string
  prompt_id: string
  provider_run_id: string
  agent_id: string
  source_attachment_id?: string | null
  prompt_origin?: "chariox" | "external" | string | null
  external_provider?: string | null
  external_provider_session_id?: string | null
  external_provider_turn_id?: string | null
  completed_at_ms: number
  settlement_status: "completed" | "cancelled" | "failed"
  provider_termination?: ProviderRunTermination | null
  outcome?: TurnOutcome
  duration_ms?: number | null
  changed_paths: string[]
  undo_available: boolean
  undo_unavailable_reason?: string | null
}

export type ProviderRunTermination = {
  category:
    | "process_exit"
    | "signal"
    | "explicit_provider_error"
    | "runtime_failure"
    | "transport_failure"
    | "unknown"
  reason: string
  timestamp_ms: number
  failure?: TurnOutcome
}

/**
 * How a turn ended. Decide to retry or stop from `kind` and `retryable` only; `reason` is for people.
 * `completed` and `cancelled` are not errors. A kind a newer kernel added reads as `unknown`.
 */
export type TurnOutcomeKind =
  | "completed"
  | "answered_in_turn"
  | "cancelled"
  | "interrupted_by_restart"
  | "overloaded"
  | "usage_limit"
  | "sign_in_required"
  | "provider_crashed"
  | "network"
  | "model_refused"
  | "stream_ended"
  | "other"
  | "unknown"

export type AnsweredTurnReceipt = {
  session_id: string
  agent_id: string
  prompt_id: string
  task_id: string
}

export type TurnOutcome = {
  retryable: boolean
  reason: string
} & ({ kind: Exclude<TurnOutcomeKind, "answered_in_turn">; answered_in_turn?: AnsweredTurnReceipt } | { kind: "answered_in_turn"; answered_in_turn: AnsweredTurnReceipt })

export type WorkspaceLiveSyncApplyStatus = "applied" | "rebased" | "skipped_conflict" | "failed_io"

export type WorkspaceLiveSyncPathApplyResult = {
  path: string
  status: WorkspaceLiveSyncApplyStatus
  message: string
}

export type TurnUndoResult = {
  session_id: string
  agent_id: string
  turn_id: string
  prompt_id: string
  provider_run_id: string
  reverted_paths: string[]
  path_results: WorkspaceLiveSyncPathApplyResult[]
}

export type AgentForkPayload = {
  source_agent_id: string
  agent: AgentInstance
  provider_run: RuntimeProviderRun
  session: RuntimeSession
}

export type RuntimeInteractionSubject =
  | { agent_id: string; kernel_operation_id?: never }
  | { kernel_operation_id: string; agent_id?: never }

export type NativeInteractionOrigin =
  | { scope: "prompt"; provider_run_id: string; prompt_id: string }
  | { scope: "native_turn"; provider_run_id: string; native_turn_id: string }
  | { scope: "provider_startup"; provider_run_id: string }

export type RuntimeInteractionPresentation =
  | { surface: "card"; card_type: string }
  | { surface: "pane_status" | "hidden"; card_type?: never }

export type RuntimeInteraction = RuntimeInteractionSubject & RuntimeInteractionPresentation & {
  view?: {
    room_browser?: { session_id: string; environment_id: string }
    browser_region: {
      tab_id: string; ref: string; generation: number; document_id: string; origin: string
      rect: { x: number; y: number; width: number; height: number }
      viewport_width: number; viewport_height: number
      verification?: { challenge_id: string; url: string; accepted_json_pointer: string }
      verification_result?: { challenge_id: string; request_id: string; input_delivered: boolean; http_status?: number | null; result: "delivered" | "accepted" | "rejected" | "failed" }
      done_text?: string
    }
  }
  asking_task_id?: string | null
  related_agent_id?: string | null
  /** Cards appear with the room agent; pane status appears with the owning agent. */
  shown_in_agent_id?: string | null
  /** Protocol 1006: the asking agent's alias (else its ref), so a client names who asks in its first paint. */
  asker_name?: string | null
  /** Person cards: the wake source whose occurrence closes this card by itself. */
  closes_with_wake?: string | null
  call?: {
    number: string | null
    contact_name: string | null
    machine_id: string
    machine_name: string | null
    /** Protocol 1066: why the ringing card does not offer the call agent, and the settings page that helps. */
    agent_unavailable?: { reason: string; remedy?: "wifi" | "call_agent" | "accounts" }
  }
  requester?: KernelAccessRequester | null
  provider_login?: import("./provider-login-projection.js").RuntimeProviderLogin | null
  id: string
  kind: "choice" | "permission"
  level: "info" | "warning" | "critical"
  title?: string | null
  message: string
  choices: RuntimeInteractionChoice[]
  custom_choice?: RuntimeInteractionCustomChoice | null
  timeout_sec?: number | null
  default_on_timeout?: string | null
  native_origin?: NativeInteractionOrigin | null
  requested_at_ms: number
  /** Protocol 477: a protected owner hand-off (safe metadata only). */
  handoff?: import("./owner-handoff.js").RuntimeHandoff | null
  /** MP-08 / MP-09 / MP-10 / MP-11: a `vault-card-*` decision for one card payment. */
  payment?: VaultPaymentApproval | null
  /** Protocol 1016: the Vault entry a secret card's input fills (safe metadata; the kernel stores the typed value). */
  secret_request?: { credential: { id: string } & Record<string, unknown>; overwrite?: boolean } | null
  /** APP-CONFIRM-01: an `app-confirm-*` decision for one person-confirmed App action. */
  app_confirmation?: AppConfirmationFrame | null
  /** Protocol 1024: installation ID for App-scoped interactions (`app_file_pick`, folder requests). */
  installation_id?: string | null
  /** Protocol 1024: structured subject for a kernel-owned App folder access request card. */
  folder_request?: AppFolderRequestPresentation | null
  /** Protocol 1101 (row 2409): agent request for one or more files from the person. */
  file_request?: RuntimeInteractionFileRequest | null
}

/** Protocol 1101 (row 2409): agent request for one or more files on a Question card. */
export type RuntimeInteractionFileRequest = {
  multiple?: boolean
  accept?: string[]
}

/** Protocol 1101 (row 2409): sanitized file payload sent via RespondToInteraction.files. */
export type InteractionFileReply = {
  name: string
  contents_base64: string
  mime_type?: string | null
}

/** Protocol 1024: structured folder-request metadata carried on a kernel-owned folder-request card. */
export type AppFolderRequestPresentation = {
  operation_id: string
  installation_id: string
  path?: string | null
  mode: "read_only" | "read_write"
}

/** The App and publisher the kernel verified for a person-confirmed action. The App's own preview is the card's
 * `view` region; none of these words come from the App. */
export type AppConfirmationFrame = {
  installation_id: string
  app_id: string
  app_name: string
  publisher_id: string
  publisher_name: string
  action_name: string
  /** What the App calls this kind of action; the switch in Settings has the same name. */
  group_name: string
  /** What the App says such an action does to the world. */
  labels?: AppActionLabel[]
  /** The exact input the kernel runs on Confirm, formatted by the kernel (pretty JSON as the agent supplied it, cut with a byte count). */
  input: string
  /** The App's own rows for this exact input, when no App Tab shows the preview. Plain text. */
  preview?: { label: string; value: string }[]
}

/** One card payment the owner approves. `origin` is the page the kernel observed;
 * `agent_claim` is what the asking agent says the payment is, shown as its claim. */
export type VaultPaymentApproval = {
  origin: string
  entry: string
  card_last4?: string
  card_brand?: string
  agent_claim?: VaultPaymentClaim
  requested_by_agent_id?: string
  session_id?: string
}

export type VaultPaymentClaim = {
  merchant: string
  /** Decimal, e.g. "12.50". */
  amount: string
  /** Three capital letters, e.g. "EUR". */
  currency: string
}

/** A Vault entry's declared destination. A payment card is saved for `any_site`. */
export type VaultUseTarget =
  | { kind: "site"; origin: string }
  | { kind: "http_header"; origin: string; name?: string; value?: string }
  | { kind: "command_environment"; name: string; origin: string }
  | { kind: "command_stdin"; origin: string }
  | { kind: "file"; path: string }
  | { kind: "totp"; origin: string }
  | { kind: "web_authn"; origin: string; rp_id: string }
  | { kind: "any_site" }
  | { kind: "machine_login"; kernel_id: string }

export type VaultUseBinding = {
  target: VaultUseTarget
  extra_targets?: VaultUseTarget[]
  value_kind?: "secret" | "payment_card" | "site_login"
}

/** What the owner's Vault list shows about a saved card. */
export type PaymentCardSummary = {
  last4: string
  expiry_month: number
  expiry_year: number
  name?: string
  brand?: string
}

export type RuntimeInteractionChoice = {
  id: string
  label: string
  description?: string
  reply: string
  style?: "primary" | "secondary" | "danger" | null
  /** Protocol 392: answering with this choice needs the Chariox passkey. */
  requires_passkey?: boolean
}

/** Protocol 1040: what an accepted RespondToInteraction choice did. */
export type InteractionOutcome = "answered" | "dismissed"

export type InteractionRespondedResponse = {
  InteractionResponded: {
    interaction_id: string
    choice_id: string
    outcome: InteractionOutcome
  }
}

/** Protocol 403: a kernel-owned pending interaction that needs the Chariox
 * passkey, projected as a popup to every terminal connected as its owner.
 * Every field is what the kernel established. It is answered with
 * `RespondToInteraction`: the approve choice with the passkey, or the refuse
 * choice without it. */
/** Protocol 470: OS-established grant holder, never parsed from display text.
 * The start identity is an opaque decimal string (Linux start ticks or macOS
 * process unique ID). Harness is informational, not vendor/signature attestation. */
export type KernelAccessRequester = {
  executable: string
  pid: number
  process_start_id: string
  process_exec_version: number
  provider_harness?: string | null
}

/** Protocol 568: how long an access grant lasts. `until_holder_exits` has no deadline;
 * it ends with the approved harness process, a revoke or a kernel restart. */
export type KernelAccessTerm = { minutes: number } | "until_holder_exits"

/** MP-08 / MP-11 protocol 538: kernel-authored presentation, never authority. */
export type SudoRequestPresentation = {
  requester_name: string
  agent_name: string
  session_name: string
  task_summary: string
  task: string
  grant_id?: string | null
  terminal_id: string
}
export type PasskeyPromptClosure = {
  session_id: string
  interaction_id: string
  kind: PasskeyPrompt["kind"]
  expires_at_ms: number
  reason: "expired" | "answered" | "revoked"
}

export type AppInstallPrompt = {
  /** The operation to read (`GetAppInstallOperation`) for the outcome after the owner approves. */
  request_id: string
  operation: "install" | "update" | "reinstall"
  /** The signed metadata the owner approves: `appId`, `version`, `publisherName`, `capabilities`. */
  review: Record<string, unknown>
}

export type PasskeyPrompt = {
  sudo_request?: SudoRequestPresentation | null
  requester?: KernelAccessRequester | null
  kind: "critical_approval" | "access_grant" | "access_extension" | "sudo" | "vault_secret" | "app_install"
  /** An App install, update or reinstall the owner decides on. It carries no passkey and never expires: `expires_at_ms` is the largest exact integer. */
  app_install?: AppInstallPrompt | null
  /** Protocol 568: the term an access popup starts on; absent for sudo and critical approvals. */
  term?: KernelAccessTerm | null
  /** Sudo windows only since protocol 568. */
  lifetime_minutes?: number | null
  max_lifetime_minutes?: number | null
  /** Protocol 451: access decisions use the kernel-wide routing id `kernel-access`. */
  session_id: string
  session_alias?: string | null
  interaction_id: string
  title: string
  message: string
  approve_choice_id: string
  refuse_choice_id: string
  requested_at_ms: number
  expires_at_ms: number
}

/** Protocol 1128 (row 2989): username field metadata on a site sign-in secret card. */
export type RuntimeInteractionUsernameField = {
  label: string
  placeholder?: string | null
  value?: string | null
  site_origin?: string | null
  action?: "save" | "sign_in" | null
}

export type RuntimeInteractionCustomChoice = {
  id: string
  label: string
  description?: string
  placeholder?: string | null
  min_length?: number | null
  max_length?: number | null
  input_kind?: "text" | "secret" | null
  username?: RuntimeInteractionUsernameField | null
}

export type RequestNativeProviderTurnInteractionRequest = {
  origin: NativeInteractionOrigin
  session_id: string
  agent_id: string
  interaction_id: string
  level: "info" | "warning" | "critical"
  title?: string | null
  message: string
  choices: RuntimeInteractionChoice[]
  custom_choice?: RuntimeInteractionCustomChoice | null
  timeout_sec?: number | null
  default_on_timeout?: string | null
}

export type ArmDeploymentCredentialEnrollmentRequest = {
  session_id: string
  attachment_id: string
  agent_id: string
  enrollment_id: string
  profile_id: string
  target_version: number
}

export type RequestCredentialEnrollmentInteractionRequest = {
  session_id: string
  agent_id: string
  enrollment_id: string
  profile_id: string
  target_version: number
  provider_authorization_url: string
  timeout_sec?: number | null
}

export type CredentialEnrollmentInteractionStatus = "submitted" | "canceled" | "timed_out"

export type DeploymentCredentialEnrollmentArmedResponse = {
  DeploymentCredentialEnrollmentArmed: {
    enrollment_id: string
    profile_id: string
    target_version: number
    session_id: string
    agent_id: string
    expires_at_ms: number
  }
}

export type CredentialEnrollmentInteractionResolvedResponse = {
  CredentialEnrollmentInteractionResolved: {
    status: CredentialEnrollmentInteractionStatus
    callback?: string | null
  }
}

export type NativeProviderInteractionResolution = {
  status: string
  choice_id?: string | null
  reply?: string | null
}

export type SessionConfigState = {
  version: number
  values: Record<string, string>
  updated_by_attachment_id?: string | null
}

export type CharioxUserConfig = {
  skills?: { metadata_budget_percent: number }
  version: number
  agents?: { offload_without_asking?: boolean; offload_daily_cap_micros?: number }
  slices?: {
    linux?: {
      disk_layer_mb?: number
      disk_home_mb?: number
    }
  }
  providers?: {
    default?: string
    model?: string
    effort?: string
    workspace_live_sync?: "off" | "managed" | "tracked" | "unrestricted"
  }
  history?: {
    handoff?: {
      codex_brief_model?: string
      claude_brief_model?: string
    }
    operational?: {
      backend?: "sqlite"
      path?: string
      retention_days?: number
      keep_pinned_sessions?: boolean
      archive_inactive_after_days?: number
      archive_deleted_agents?: boolean
    }
    archive?: {
      mode?: "disabled" | "external"
      url?: string
      token_env?: string
      archive_deleted_agents?: boolean
      archive_before_delete?: boolean
      delete_operational_after_verified_archive?: boolean
      require_durable_acceptance?: boolean
    }
  }
  state?: {
    backend?: "sqlite"
    path?: string
    snapshot_interval_events?: number
  }
  ui?: Record<string, unknown>
  relay?: Record<string, unknown>
  kernel?: {
    resource_protection: { memory: boolean; disk: boolean; cpu: boolean }
    websocket_host?: string
    websocket_port?: number
    runtime_mcp_host?: string
    runtime_mcp_port?: number
  }
  kernel_access?: {
    grant_default_minutes: number
    grant_max_minutes: number
    grant_extend_notice_minutes: number
    request_timeout_minutes: number
  }
  workflow?: {
    max_queues_per_workflow?: number
    code?: {
      max_concurrent?: number
      max_nodes?: number
      max_agents?: number
      max_edges?: number
      max_queues?: number
      max_watchdogs?: number
      max_schema_bytes?: number
      max_generated_prompt_bytes?: number
      script_timeout_ms?: number
      script_memory_bytes?: number
    }
  }
  credential_vault?: {
    backend?: "chariox_encrypted" | "process_memory"
    service?: string
    path?: string
    unlock_policy?: "kernel_init" | "ttl" | "always"
    default_ttl_minutes?: number
    max_ttl_minutes?: number
  }
  browser?: {
    h264?: boolean
  }
  web_bot_auth?: {
    projects?: string[]
    signature_agent?: string
  }
}

export type CharioxUserConfigPayload = {
  path: string
  config: CharioxUserConfig
  effects?: UserConfigMutationEffect[]
}

export type CharioxUserConfigSchemaPayload = {
  entries: UserConfigSchemaEntry[]
}

export type UserConfigSchemaEntry = {
  path: string
  value_type: string
  allowed_values?: string[]
  settable: boolean
  unsettable: boolean
  effect: string
  status: string
  description: string
}

export type UserConfigMutationEffect = {
  kind: string
  path: string
  message: string
  provider_reload?: {
    reloaded: number
    deferred: number
    unaffected: number
  } | null
}

/** `target_ref` is the destination asked for; null or absent is home. A failed Move stays until it is cancelled or asked for again. */
export type AgentMoveStatus = { target_ref?: string | null } & (
  | { state: "waiting_for_turn" | "moving" }
  | { state: "failed"; reason: string }
)

export type AgentInstance = {
  /** The agent that controls this one and everything below it; only the user changes it. */
  parent_agent_id?: { agent_id: string; room_id?: string; started_by?: string } | null
  /** The parent's command id of the spawn that created this agent. */
  spawn_key?: string | null
  /** The authority ceiling admitted for a peer spawn with a first prompt. */
  peer_spawn_limit?: {
    mode: "build" | "plan"
    permission_level: "required" | "yolo"
  } | null
  id: string
  agent_ref: string
  session_id: string
  role?: "standard" | "meta" | string
  meta_mode?: {
    task_id?: string | null
    activated_at_ms: number
    baseline_execution_mode_override?: "build" | "plan" | null
    baseline_permission_level_override?: "required" | "yolo" | null
  } | null
  alias: string | null
  provider: string
  model: string | null
  effort?: string | null
  service_tier?: string | null
  account_profile?: string | null
  pending_profile?: {
    provider: string
    model: string | null
    effort: string | null
    service_tier?: string | null
    account_profile: string
  }
  execution_mode_override?: "build" | "plan" | null
  permission_level_override?: "required" | "yolo" | null
  max_context_tokens?: number | null
  workspace_id?: string | null
  worktree_id: string | null
  remote_execution?: {
    worker_kernel_id: string
    worker_machine_id: string
    execution_lease_id: string
    leased_agent_id: string
    active_worker_provider_run_id?: string | null
    relay_peer_protocol_version?: number | null
    /** The folder the worker runs this agent in (protocol 1000). */
    worker_worktree_id?: string | null
  } | null
  /** A Move the kernel holds for this agent until it settles or is cancelled (protocol 639). */
  agent_move?: AgentMoveStatus | null
  extension_grants?: ExtensionGrant[]
  remote_extension_manifest_sync?: RemoteExtensionManifestSyncStatus | null
  /** Tried in order, each for one turn whose provider failed (protocol 397). */
  substitutes?: AgentSubstituteProfile[]
  substitution_timeout_ms?: number | null
  /** Set while a provider usage limit has stopped this agent's turn. */
  usage_limit_stop?: UsageLimitStop | null
  archived?: boolean
  visible_in_freeform?: boolean
  external_provider_import?: ExternalProviderImportMetadata | null
  state: "Idle" | "Working" | "Focused" | "Error"
  is_processing: boolean
  grid_row: number
  grid_col: number
  grid_row_span: number
  grid_col_span: number
  created_at_ms: number
  last_activity_at_ms: number
}

/** The decision for an agent a usage limit stopped (`UpdateAgentConfig.usage_limit`). */
export type UsageLimitStopAction =
  | { action: "resume_when_back" }
  | { action: "not_now" }
  | { action: "cancel" }
  | { action: "continue_on"; account_profile: string }

export type UsageLimitStop = {
  /** The stopped turn. */
  prompt_id: string
  provider: string
  account_profile: string
  account_label: string
  stopped_at_ms: number
  /** When the provider says usage is back; absent when it named no time. */
  resumes_at_ms?: number | null
  /** Resumes the provider refused again. */
  refused?: number
  state:
    | { state: "asking" }
    | { state: "armed"; at_ms: number }
    | { state: "resuming"; since_ms: number; sent?: boolean }
    | { state: "declined" }
}

export type RemoteExtensionManifestSyncStatus = {
  state: "synced" | "syncing" | "pending" | "failed" | "stale"
  manifest_hash?: string | null
  last_attempted_at_ms?: number | null
  last_synced_at_ms?: number | null
  last_error?: string | null
  pending_revoke?: boolean | null
}

export type AgentSubstituteProfile = {
  provider: string
  model: string
  variant?: string | null
  account_profile?: string | null
  kernel_id?: string | null
  worktree_id?: string | null
}

export type PromptQueueItem = {
  id: string
  pending_prompt_id?: string | null
  source_attachment_id: string
  target_agent_id?: string | null
  prompt: string
  attachments?: PromptAttachmentPart[]
  created_at_ms?: number
  updated_at_ms?: number
  status: string
  launch_wait?: string
  prompt_origin?: "chariox" | "external" | string
  external_provider?: string | null
  external_provider_session_id?: string | null
  external_provider_turn_id?: string | null
}

export type RuntimeAttachment = {
  id: string
  session_id: string
}

export type KernelAccessGrant = {
  grant_id: string
  owner_user_id: string
  holder_pid: number
  holder_executable: string
  /** Which provider's harness the kernel recognised the holder as; display only. */
  holder_harness?: string
  /** Protocol 568: replaces `lifetime_minutes`. */
  term: KernelAccessTerm
  /** Absent for `until_holder_exits`. */
  expires_at_ms?: number | null
  /** Protocol 641: the background processes the grant covers by name; absent when none. */
  covered?: KernelCoveredProcess[]
  /** Protocol 1041 (row 819): the scheduled jobs the grant covers by name; absent when none. */
  covered_jobs?: KernelCoveredJobSummary[]
  /** Protocol 1039: the durable identity backing this grant when durable re-attach is approved. */
  durable_identity_id?: string
}
export type DurableKernelAccessIdentity = {
  identity_id: string
  owner_user_id: string
  holder_executable: string
  holder_harness?: string
  approved_at_ms: number
}
export type KernelCoveredProcess = { pid: number; start: number; executable: string }
export type KernelCoveredJob = { job_id: string; name: string; file: string }
export type KernelCoveredJobSummary = { job_id: string; name: string }
export type KernelAccessCoveredResponse = { KernelAccessCovered: { grant_id: string; process: KernelCoveredProcess } }
export type KernelAccessJobCoveredResponse = { KernelAccessJobCovered: { grant_id: string; job: KernelCoveredJob } }
export type KernelAccessGrantedResponse = { KernelAccessGranted: { grant: KernelAccessGrant } }
/** Protocol 1040: one kernel an active access grant or owner-agent reach already covers. */
export type KernelAccessCoveredKernel = {
  kernel_id: string
  name: string
  reason: string
  via?: "hosted" | "self_hosted"
  status?: "online" | "offline" | "unpaired"
}
/** Protocol 938: one holder identity's access, as the kernel resolves it; never another process's. */
export type KernelAccessStatus = {
  state: "granted" | "pending" | "ended" | "not_requested"
  holder_pid: number
  holder_executable: string
  holder_harness?: string
  grant?: KernelAccessGrant
  /** Protocol 1012: how many targets and sources the granted holder's event subscription follows; absent without a grant. */
  follows?: number
  reason?: { code: string; message: string }
  /** Protocol 1040: the kernels this grant or owner-agent reach already covers; absent when access is not granted. */
  kernels?: KernelAccessCoveredKernel[]
}
export type KernelAccessStatusResponse = { KernelAccessStatus: { status: KernelAccessStatus } }
export type KernelAccessGrantsListedResponse = { KernelAccessGrantsListed: { grants: KernelAccessGrant[]; sudo_turns: KernelSudoTurn[]; durable_identities?: DurableKernelAccessIdentity[] } }
export type KernelAccessDecisionRespondedResponse = { KernelAccessDecisionResponded: { interaction_id: string } }
export type KernelAccessRevokedResponse = { KernelAccessRevoked: { revoked: number } }
/** Protocol 1012: one open card of the owner; `person_only` says why only the person answers it. */
export type OwnerInteraction = {
  /** The card's Room; absent for a card outside any Room (answered with AnswerUserDomainInteraction). */
  session_id?: string
  interaction_id: string
  title?: string
  message: string
  choices: { id: string; label: string; description?: string }[]
  reply_choice_id?: string
  reply_choice_description?: string
  person_only?: string
}
export type OwnerInteractionsListedResponse = { OwnerInteractionsListed: { interactions: OwnerInteraction[] } }

export type KernelSudoTurn = {
  entry_id: string; session_id: string; agent_id: string; owner_user_id: string; terminal_id: string
  requester?: KernelAccessGrant; prompt_id: string | null; provider_run_id: string | null
  // Protocol 460: an hour-scale window bound to one owner-authorized task.
  task_id?: string | null; duration_minutes?: number; expires_at_ms?: number | null; revision?: number; warning_sent?: boolean
}
export type ExtendKernelSudoRequest = { session_id: string; attachment_id: string; entry_id: string; revision: number }
export type KernelSudoExtendedResponse = { KernelSudoExtended: { turn: KernelSudoTurn } }

export type RequestKernelSudoRequest = { agent_id: string; prompt: string }
export type KernelSudoRequestedResponse = { KernelSudoRequested: { agent_id: string } }
export type VaultSecretStatus = "pending" | "stored" | "cancelled" | "timed_out"
export type VaultSecretRequestedResponse = { VaultSecretRequested: { interaction_id: string; link: string; expires_at: number; credential_id: string } }
export type VaultSecretStatusResponse = { VaultSecretStatusReported: { interaction_id: string; credential_id: string; status: VaultSecretStatus } }

export type AgentTreeState = 'starting' | 'running' | 'waiting' | 'idle' | 'ended' | 'error' | 'time_limit_ended' | 'unreachable'

export interface AgentTreeNode {
  agent_id: string
  parent_agent_id: string | null
  room_id?: string
  room_alias?: string
  started_by?: string
  kernel_id: string | null
  alias: string | null
  provider: string
  model: string | null
  /** The mode, permission level, variant and speed tier the node really runs with; absent when not reported. */
  execution_mode?: 'build' | 'plan'
  permission_level?: 'required' | 'yolo'
  effort?: string
  service_tier?: string | null
  /** What the prompt footer shows of the node besides these; each is absent when the node has none. */
  account_profile?: string
  workspace_id?: string
  worktree_id?: string
  /** The kernel that runs the node when it is not the Room's. */
  worker_kernel_id?: string
  depth: number
  state: AgentTreeState
  outcome: TurnOutcomeKind | null
  /** The user holds a pending decision of this node (no holder, path or card). */
  needs_user: boolean
  deadline_ms: number | null
  created_at_ms: number
  /** Local 1023 (row 816): the prompt the node runs now; absent while it has none. A Stop of the turn the person saw names it. */
  active_prompt_id?: string
  /** What the node waits on and its stall; absent when it has nothing to say (idle, or plainly running). */
  liveness?: AgentLiveness
}

/** `ListDescendants`: no holder, path or card; read again when an `agent_tree` event arrives. */
export interface AgentTree {
  root: string
  rev: number
  totals: { live: number; running: number; needs_user: number }
  nodes: AgentTreeNode[]
}

export type AgentTreeResponse = { AgentTree: { tree: AgentTree } }
