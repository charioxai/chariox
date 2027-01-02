// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { ExternalProviderImportMetadata } from "./kernel-types-session.js"
import type { SessionHistoryExternalObservation } from "./kernel-types-history.js"

// MP-11 F7: public DTO; launch environment, MCP credentials and private resume data stay in the kernel.
export type RuntimeProviderRun = {
  id: string
  session_id: string
  agent_instance_id: string | null
  owner_user_id?: string
  adapter_key: string
  provider: string
  account_profile: string
  model: string
  // Prompt-scoped accounting never selects the runtime model.
  turn_accounting_model?: string | null
  turn_accounting_pending?: string | null
  variant: string | null
  service_tier?: string | null
  usage_tokens_total: number | null
  usage?: {
    accounting?: ProviderTokenAccounting | null
    turn_accounting?: ProviderTokenAccounting | null
    total_tokens?: number | null
    last_tokens?: number | null
    context_tokens?: number | null
    context_window?: number | null
  }
  state: string
  endpoint_mode?: string
  client_interface?: "chariox" | "native_tui" | string
  structured_endpoint?: string | null
  provider_session_id?: string | null
  working_directory?: string | null
  started_at_ms?: number
  last_activity_at_ms?: number
  control_capabilities?: {
    operation: string
    mode: string
  }[]
  external_provider_import?: ExternalProviderImportMetadata | null
}


export type TerminalCommandCatalogNodeKind =
  | "group"
  | "command"
  | "prompt_prefix"
  | "dynamic"

export type TerminalCommandCatalogExecutionTarget =
  | "kernel"
  | "terminal_local"
  | "prompt_prefix"

export type TerminalCommandCatalogSurface =
  | "session"
  | "room_list"
  | "workflow_screen"

export type TerminalCommandCatalogNode = {
  id: string
  label: string
  description: string
  value: string
  kind: TerminalCommandCatalogNodeKind
  execution_target: TerminalCommandCatalogExecutionTarget
  surfaces: TerminalCommandCatalogSurface[]
  search_aliases?: string[]
  intents?: string[]
  examples?: string[]
  dynamic_source?: string | null
  children?: TerminalCommandCatalogNode[]
}

export type TerminalCommandCatalog = {
  revision: string
  nodes: TerminalCommandCatalogNode[]
}

export type DebugBundleExportedResponse = {
  DebugBundleExported: {
    bundle_dir: string
    manifest_path: string
    logs_path: string
    log_root: string
    record_count: number
    limit: number
  }
}

export type AgentUtilityKind = "WorkspaceCommitMessage"

export type WorkspaceCommitMessageUtilityInput = {
  workspace_id: string
  worktree_id: string
  compare_ref?: string | null
}

export type AgentUtilityInput = { WorkspaceCommitMessage: WorkspaceCommitMessageUtilityInput }

export type RunAgentUtilityRequest = {
  session_id: string
  agent_id: string
  kind: AgentUtilityKind
  input: AgentUtilityInput
}

export type AgentUtilityOutput = {
  WorkspaceCommitMessage: {
    message: string
  }
}

export type AgentUtilityResult = {
  utility_run_id: string
  session_id: string
  agent_id: string
  kind: AgentUtilityKind
  output: AgentUtilityOutput
  generated_at_ms: number
}

export type ProviderProcessInfo = {
  process_id: string
  provider: string
  process_label: string
  pid?: number | null
  resident_set_bytes?: number | null
  endpoint_mode: string
  status: "active" | "idle"
  started_at_ms: number
  last_activity_at_ms: number
  provider_session_ids: string[]
  owner_session_ids: string[]
  owner_provider_run_ids: string[]
  attached_session_ids: string[]
  active_workflow_run_ids: string[]
  teardown_safe: boolean
  teardown_blockers: string[]
}

export type ProviderAuthStatus = {
  provider: string
  auth_state: string
  account_profile: string | null
  identity_summary?: string | null
  plan?: string | null
  login_hint: string | null
  detected_version: string | null
}

export type ProviderLoginStart = {
  provider: string
  account_profile: string
  login_kind: string
  login_id: string | null
  auth_url: string | null
  verification_url: string | null
  user_code: string | null
}

export type ProviderLoginProcessState = "running" | "succeeded" | "failed" | "cancelled"

export type ProviderLoginStatus = {
  provider: string
  account_profile: string
  login_id: string
  state: ProviderLoginProcessState
  message?: string | null
  interaction?: Record<string, unknown> | null
  terminal_output_base64: string
  started_at_ms: number
  updated_at_ms: number
}

export type SliceProviderLoginStart = {
  provider: string
  login_kind: string
  auth_url?: string | null
  verification_url?: string | null
  user_code?: string | null
  status: string
  message: string
}

export type ProviderLogoutResult = {
  provider: string
  account_profile: string
  /** The login is shared with other machines: only this machine's copy was removed. */
  local_only: boolean
}

export type ProviderLogoutOutcome =
  | { kind: "logged_out"; result: ProviderLogoutResult }
  | { kind: "interaction_required"; workflow: ProviderLoginStart }

export type ProviderAccountUsageAvailability = "available" | "partial" | "unavailable" | "stale" | "error"
export type ProviderAccountUsageMeterKind = "rolling_limit" | "credit_balance" | "spend_limit" | "token_usage" | "local_cost" | "other"
export type ProviderAccountUsageMeterScope = "account" | "workspace" | "model" | "upstream_provider" | "plan"
export type ProviderAccountUsageMeterState = "healthy" | "warning" | "exhausted" | "unknown"

export type ProviderAccountUsageMeter = {
  meter_id: string
  label: string
  service_id?: string | null
  kind: ProviderAccountUsageMeterKind
  scope: ProviderAccountUsageMeterScope
  used_percent?: number | null
  used?: number | null
  remaining?: number | null
  total?: number | null
  unit?: string | null
  window_duration_minutes?: number | null
  resets_at_ms?: number | null
  state: ProviderAccountUsageMeterState
  source: string
  observed_at_ms: number
}

export type ProviderAccountUsageSnapshot = {
  profile_id: string
  provider: string
  availability: ProviderAccountUsageAvailability
  meters?: ProviderAccountUsageMeter[]
  observed_at_ms?: number | null
  source: string
  management_url?: string | null
}

export const PROVIDER_CREDENTIAL_KIND_CONTRACT_VERSION = 1

/**
 * Provider-observed account/billing class for a credential, reported only by
 * the provider-native adapter; `credential_kind` is null on records written
 * before the contract existed or before the adapter reported the class (treat
 * as not reported, see `credential_kind_not_reported_reason`).
 */
export type ProviderCredentialKind = "subscription" | "api_key" | "prepaid" | "mixed"
export type ProviderAccountServiceCredentialType = "api_key" | "oauth" | "unknown"

export type ProviderAccountService = {
  service_id: string
  label: string
  auth_state: "unknown" | "not_configured" | "authenticated" | "expired" | "error"
  credential_type: ProviderAccountServiceCredentialType
  billing_kind?: ProviderCredentialKind | null
}

export type ProviderAccountProfile = {
  owner_user_id: string
  provider: string
  profile_id: string
  label: string
  origin: "default" | "chariox_created" | "linked"
  is_default: boolean
  auth_state: "unknown" | "not_configured" | "authenticated" | "expired" | "error"
  auth_error?: string | null
  credential_kind?: ProviderCredentialKind | null
  credential_kind_not_reported_reason?: string | null
  identity_summary?: string | null
  plan?: string | null
  detected_provider_version?: string | null
  last_validated_at_ms?: number | null
  services?: ProviderAccountService[]
  usage: ProviderAccountUsageSnapshot
  materializations?: ProviderAccountMaterializationStatus[]
  /** Absent means a managed Machine's context transfer can carry the login, a Vault login included. */
  context_transfer?: "available" | "unavailable"
  preferred_login_method?: string | null
  pending_rename_peers?: string[]
  claude_mode?: "standard" | "interactive" | null
}

export type ProviderAccountMaterializationStatus = {
  /** "copy": a tracked copy of the account at another kernel of the owner (row 577). */
  target_kind: "worker" | "slice" | "copy"
  target_ref: string
  state: "materialized" | "stale" | "error"
  observed_at_ms: number
  last_error?: string | null
}

export type PromptAttachmentPart = {
  url: string
  mime: string
  filename: string | null
  contents_base64?: string | null
}

export type StoredTransferArtifact = {
  artifact_id: string
  stored_path: string
  display_name: string
}

export type CaptureScreenshotResult = {
  status: string
  artifact_path: string | null
  message: string
}

export type RuntimeNoticeRecord = {
  notice_kind?: "status" | "error" | "internal"
  message: string
}

export type TerminalOutputRecord = {
  record_id?: number | null
  /** Protocol ≥508: history sequence of the row this output was stored as. */
  sequence?: number | null
  sequence_end?: number | null
  /** UTF-8 byte lengths for every consecutive persisted row in the range. */
  sequence_byte_lengths?: number[]
  timestamp_ms: number
  agent_id?: string | null
  prompt_id?: string | null
  prompt_origin?: "chariox" | "external" | string | null
  source_attachment_id?: string | null
  kind: "provider_output" | "provider_terminal" | "prompt_echo" | "provider_reasoning" | "provider_tool" | "provider_error" | "provider_status" | "context_compacted"
  merge_key?: string
  /** Protocol ≥1016: `bytes` take the place of the row under `merge_key` instead of being added to it. */
  replaces?: boolean
  /** The bytes are more of the replacement the `replaces` record of the same `merge_key` began: they join that row, wherever it is now. */
  continues_replacement?: boolean
  source?: "external_provider_observed" | string | null
  external_provider?: string | null
  external_provider_session_id?: string | null
  external_provider_turn_id?: string | null
  observed_at_ms?: number | null
  external_observation?: SessionHistoryExternalObservation | null
  bytes: number[]
}

export type PromptReceipt = {
  id: string
  target_agent_id: string
  status: string
  created_at_ms: number
  updated_at_ms: number
}

export type PromptSubmittedPayload = {
  session_id: string
  outcome: Record<string, unknown>
}

export type QueuedPromptSteeredPayload = {
  session_id: string
  prompt: PromptReceipt
}

export type QueuedPromptCancelledPayload = QueuedPromptSteeredPayload

export type QueuedPromptUpdatedPayload = QueuedPromptSteeredPayload

export type UsageUnitKind = "subscription" | "credit"

export type UsageAlertUnit = "percent_per_hour" | "usd_per_hour" | "window_percent" | "spend_usd"

export type UsageAlertTarget =
  | { kind: "agent"; session_id: string; agent_id: string }
  | { kind: "account"; provider: string; profile_id: string }

export type UsageAlertRule = {
  target: UsageAlertTarget
  unit: UsageAlertUnit
  threshold: number
}

export type SetUsageAlertRequest = {
  target: UsageAlertTarget
  unit: UsageAlertUnit
  threshold: number | null
}

export type AccountAgentUsageShare = {
  session_id: string
  session_alias?: string
  agent_id: string
  agent_label?: string
  is_assistant?: boolean
  share_percent: number
  window_percent?: number
  spend_nanodollars?: string
  total_tokens: number
  tokens_per_hour: number
}

export type AccountUsageSummary = {
  unit_kind: UsageUnitKind
  meter_id?: string
  meter_label?: string
  used_percent?: number
  percent_per_hour?: number
  currency?: string
  spend_nanodollars?: string
  spend_nanodollars_per_hour?: string
  total_tokens: number
  tokens_per_hour: number
  rate_window_secs: number
  top_agents?: AccountAgentUsageShare[]
}

export type AgentConsumptionSummary = {
  unit_kind: UsageUnitKind
  account_profile?: string
  account_label?: string
  meter_id?: string
  meter_label?: string
  window_percent?: number
  window_percent_per_hour?: number
  currency?: string
  cost_nanodollars?: string
  cost_nanodollars_per_hour?: string
  total_tokens: number
  tokens_per_hour: number
  rate_window_secs: number
}

/** Local protocol: read-only account identity and status, with no credential/profile locations. */
export type ProviderUsageAccount = Pick<ProviderAccountProfile, "provider" | "profile_id" | "label" | "identity_summary" | "auth_state" | "services" | "usage"> & {
  account_id: string
  summary?: AccountUsageSummary
  alert?: UsageAlertRule
}
export type AgentModelUsage = {
  provider: string
  model: string
  /** Includes input cache reads and writes. */
  input_tokens: number
  output_tokens: number
  cached_input_tokens: number
  cache_write_input_tokens: number
  /** Standard short-context list rates and shortest cache-write TTL. Null for an unpriced model. */
  api_equivalent_nanodollars: string | null
}
export type AgentUsageSnapshot = {
  session_id: string
  agent_id: string
  context?: { used_tokens: number; limit_tokens?: number }
  models: AgentModelUsage[]
  route: { target: string; target_kernel_id: string; via?: string; via_kernel_id?: string }
  consumption?: AgentConsumptionSummary
  alert?: UsageAlertRule
}

/** A kernel-owned Inbox action. */
export type PersonInboxNoticeAction =
  | {
      kind: "provider_sign_in"
      kernel_id: string
      provider: string
      account_profile: string
      label: string
    }
  | {
      kind: "open_messages"
      kernel_id: string
      thread_id: string
      label: string
    }
  | {
      kind: "open_phone"
      kernel_id: string
      call_id: string
      label: string
    }
  | {
      kind: "open_app"
      kernel_id: string
      app_id: string
      item_id?: string | null
      item_data?: unknown
      label: string
    }
  | {
      kind: "turn_on_battery_saving"
      kernel_id: string
      label: string
      dismiss_label: string
    }
  | { kind: "sign_out_device"; label: string }

// MP-08 / MP-10 / MP-11, allocated local448 / peer91.
export type ProviderTokenAccounting = {
  input_tokens: number | null
  cached_input_tokens: number | null
  cache_write: number | null
  cache_write_5m: number | null
  cache_write_1h: number | null
  output_tokens: number | null
  reasoning_tokens: number | null
}
export type ProviderTurnUsage = {
  session_id: string; agent_id: string; parent_agent_id: string | null; prompt_id: string
  provider_run_id: string; provider: string; model: string; completed: boolean
  usage: ProviderTokenAccounting | null; provider_counters: ProviderTokenAccounting | null
}
export type ProviderUsageTotals = {
  turns: number; unavailable_turns: number; usage: ProviderTokenAccounting
}
export type SessionUsageReport = {
  session_id: string; turns: ProviderTurnUsage[]; total: ProviderUsageTotals
  agents: Record<string, ProviderUsageTotals>; delegation_trees: Record<string, ProviderUsageTotals>
}
