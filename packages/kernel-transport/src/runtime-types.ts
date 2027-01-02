// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { SliceDevelopmentSelection } from "./slice-requests.js"
import type { ProviderAccountProfile, ProviderCatalog } from "./provider-types.js"

export type { ProviderAccountProfile, ProviderCatalog }

export type ProviderAccountSummary = {
  readonly provider: string
  readonly state?: string | null
  readonly auth_type?: string | null
  readonly account_id?: string | null
  readonly email?: string | null
  readonly organization_id?: string | null
  readonly organization_name?: string | null
  readonly subscription_type?: string | null
  readonly alias?: string | null
}



type WorkspaceLiveSyncMode = "managed" | "tracked" | "unrestricted"

export type RuntimeProject = {
  readonly pinned_at_ms?: number | null
  readonly pinned?: boolean
  readonly id: string
  readonly owner_user_id: string
  readonly workspace_id: string
  readonly workspace_ids?: readonly string[]
  readonly name: string
  readonly kind: "default" | "named"
  readonly status: "active" | "archived"
  readonly created_at_ms: number
  readonly updated_at_ms: number
  readonly archived_at_ms?: number | null
  readonly session_count?: number
  readonly last_session_activity_at_ms?: number | null
  readonly joined_collaborator_count?: number
  readonly pending_collaboration_invite_count?: number
  /** Set on a merged multi-kernel inventory: the kernel that reported this Project. */
  readonly kernel_id?: string | null
  readonly kernel_alias?: string | null
}

export type ProjectSelection =
  | { readonly kind: "default" }
  | { readonly kind: "existing"; readonly project_id: string }
  | { readonly kind: "new"; readonly name?: string }

export type InventorySnapshot = {
  readonly sessions_total?: number
  readonly sessions_next_cursor?: string | null
  readonly sessions_loading?: boolean
  readonly sessions_load_error?: string

  readonly schema_version?: number
  readonly inventory_version: string
  readonly structural_version?: string
  readonly activity_revision?: string
  readonly generated_at_ms?: number
  readonly projects?: readonly RuntimeProject[]
  readonly sessions: readonly RuntimeSessionSummary[]
  readonly terminals?: readonly unknown[]
  readonly external_provider_sessions?: readonly ExternalProviderSessionRecord[]
  readonly external_provider_sessions_has_more?: boolean
  readonly external_provider_sessions_next_cursor?: string | null
  readonly provider_accounts?: readonly ProviderAccountProfile[]
  readonly git_credentials?: readonly {
    readonly credentialId: string
    readonly hostname: string
    readonly label: string
  }[]
  readonly launch_target?: {
    readonly repository_state?: "ready" | "not-repository" | "unborn" | null
    readonly workspace_id: string
    readonly worktree_id: string
    readonly workspace_label?: string | null
    readonly directory?: string | null
    readonly worktree_label?: string | null
  } | null
}

type ExternalProviderSessionCapabilities = {
  readonly can_read_history?: boolean
}

type ExternalProviderSessionRecord = {
  readonly external_session_id: string
  readonly provider: string
  readonly provider_session_id: string
  readonly title?: string | null
  readonly title_source?: string | null
  readonly first_prompt_preview?: string | null
  readonly created_at_ms?: number | null
  readonly last_modified_at_ms: number
  readonly worktree_path?: string | null
  readonly account_profile: string
  readonly capabilities?: ExternalProviderSessionCapabilities
}

export type WorkspaceWorktreeRecord = {
  readonly path: string
  readonly branch?: string | null
  readonly label?: string | null
  readonly current: boolean
}

export type ProviderCatalogStatus = "idle" | "loading" | "slow" | "ready" | "stale" | "error"
export type InventoryStatus = "idle" | "loading" | "ready" | "stale" | "error"
type KernelConnectionStatus = "unavailable" | "connecting" | "connected" | "reconnecting" | "error"

export type DevelopmentSelection = SliceDevelopmentSelection








export type KernelSliceRecord = {
  readonly id: string
  readonly name: string
  readonly status: string
  readonly environment_session_id?: string | null
  readonly display_mode?: "headless" | "headed" | null
  readonly last_operation?: string | null
  readonly last_operation_status?: "accepted" | "in_progress" | "completed" | "failed" | "reconciled" | null
  readonly last_error?: string | null
  readonly last_operation_at_ms?: number | null
  readonly workspace_id?: string | null
  readonly worktree_id?: string | null
  readonly workspace_mount?: string | null
  readonly development?: DevelopmentSelection | null
  readonly owner_kernel_id?: string | null
  readonly owner_machine_id?: string | null
  readonly worker_kernel_ref?: string | null
  readonly worker_kernel_id?: string | null
  readonly worker_machine_id?: string | null
  readonly relay_endpoint?: {
    readonly url?: string | null
    readonly private?: boolean | null
  } | null
  readonly display_endpoint?: {
    readonly slice_id?: string | null
    readonly kind?: "novnc" | "chariox_viewer" | "external" | string | null
    readonly url?: string | null
    readonly access?: "local" | "tunnel" | "public" | string | null
    readonly expires_at_ms?: number | null
    readonly capabilities?: readonly string[] | null
  } | null
  readonly session_ids?: readonly string[] | null
  readonly agent_ids?: readonly string[] | null
  readonly providers?: readonly string[] | null
  readonly provider_auth?: readonly {
    readonly provider: string
    readonly alias?: string | null
    readonly email?: string | null
    readonly account_id?: string | null
    readonly auth_type?: string | null
    readonly organization_id?: string | null
    readonly organization_name?: string | null
    readonly subscription_type?: string | null
    readonly state: string
  }[] | null
}

// A12: display/control metadata from the home kernel.
type RuntimeGoalTask = {
  readonly work_id: string; readonly agent_id: string; readonly prompt_id: string; readonly pending_prompt_id: string | null; readonly revision: number
  readonly state: "working" | "waiting" | "blocked" | "completed" | "cancelled"; readonly reason: string
  readonly progress_sequence: number; readonly last_progress_at_ms: number
  readonly obligations: readonly { readonly status: string }[]
  readonly wait: { readonly registration_ids: readonly string[]; readonly deadline_ms: number } | null
  readonly goal?: {
    readonly id: string; readonly objective: string; readonly objective_revision: number
    readonly active_elapsed_ms: number; readonly waiting_elapsed_ms: number; readonly state_since_ms: number
    readonly check_in_minutes: number; readonly next_check_in_ms: number | null; readonly paused: boolean
    readonly check_count: number; readonly evaluation: { readonly prompt_id: string; readonly result: unknown | null } | null
  } | null
}

export type RuntimeSessionSummary = {
  readonly id: string
  readonly project_id?: string | null
  readonly kernel_id?: string | null
  readonly kernel_alias?: string | null
  readonly machine_id?: string | null
  readonly owner_user_id?: string | null
  readonly hidden?: boolean | null
  readonly is_hidden?: boolean | null
  readonly workspace_live_sync_mode?: WorkspaceLiveSyncMode | null
  readonly alias?: string | null
  readonly repository_state?: "ready" | "not-repository" | "unborn" | null
  readonly workspace_id?: string | null
  readonly worktree_id?: string | null
  readonly workspace_label?: string | null
  readonly directory?: string | null
  readonly worktree_label?: string | null
  readonly created_at_ms?: number | null
  readonly last_used_at_ms?: number | null
  readonly last_prompt_sent_at_ms?: number | null
  readonly last_activity_at_ms?: number | null
  readonly status?: string | null
  readonly focused_agent_id?: string | null
  readonly connected_cli_count?: number | null
  readonly joined_collaborator_count?: number | null
  readonly pending_collaboration_invite_count?: number | null
  readonly activity?: RuntimeSessionActivitySummary | null
  readonly agents?: readonly RuntimeAgentSummary[] | null
  readonly agent_work?: readonly RuntimeGoalTask[] | null
  readonly metaagent_tasks?: readonly RuntimeMetaagentTaskSummary[] | null
  readonly queued_metaagent_tasks?: readonly RuntimeQueuedMetaagentTaskSummary[] | null
  readonly agent_prompt_schedules?: readonly RuntimeAgentPromptScheduleSummary[] | null
  readonly workflows?: readonly RuntimeWorkflowSummary[] | null
  readonly workflow_publications?: readonly RuntimeWorkflowPublicationSummary[] | null
  readonly workflow_runs?: readonly RuntimeWorkflowRunSummary[] | null
  readonly workflow_runtime_instances?: readonly RuntimeWorkflowEndpointInstanceSummary[] | null
  readonly workflow_prompt_queues?: readonly RuntimeWorkflowPromptQueueDefinition[] | null
  readonly workflow_queued_prompts?: readonly RuntimeWorkflowQueuedPrompt[] | null
  readonly workflow_schedules?: readonly RuntimeWorkflowScheduleSummary[] | null
  readonly workflow_watchdogs?: readonly RuntimeWorkflowWatchdogSummary[] | null
  readonly external_provider_imports?: readonly RuntimeExternalProviderImportMetadata[] | null
}

type RuntimeAgentPromptScheduleSummary = {
  readonly id: string
  readonly agent_id: string
  readonly kind: "once" | "recurring"
  readonly interval_seconds: number
  readonly prompt: string
  readonly created_at_ms: number
  readonly next_run_at_ms: number
  readonly runs_dispatched?: number | null
  readonly last_triggered_at_ms?: number | null
  readonly last_error?: string | null
}

type RuntimeMetaagentTaskSummary = {
  readonly task_id?: string | null
  readonly metaagent_id: string
  readonly status: string
  readonly task_markdown?: string | null
  readonly plan_markdown?: string | null
  readonly blocked_reason?: string | null
  readonly completion_summary?: string | null
  readonly created_at_ms?: number | null
  readonly updated_at_ms?: number | null
}

type RuntimeQueuedMetaagentTaskSummary = {
  readonly id: string
  readonly metaagent_id: string
  readonly source_attachment_id?: string | null
  readonly task_markdown?: string | null
  readonly created_at_ms?: number | null
}

type RuntimeExternalProviderObservedCursor = {
  readonly last_observed_turn_id?: string | null
  readonly last_observed_at_ms?: number | null
  readonly last_observed_merge_key?: string | null
}

type RuntimeExternalProviderImportMetadata = {
  readonly external_provider_session_id: string
  readonly external_provider: string
  readonly external_provider_session_provider_id: string
  readonly observed_cursor: RuntimeExternalProviderObservedCursor
  readonly last_observed_turn_id?: string | null
  readonly last_observed_at_ms?: number | null
  readonly imported_at_ms: number
}

export type RuntimeWorkflowPublicationSummary = {
  readonly id: string
  readonly session_id?: string | null
  readonly runtime_session_id?: string | null
  readonly source_session_id?: string | null
  readonly workflow_id?: string | null
  readonly endpoint_id?: string | null
  readonly source_workflow_revision?: number | null
  readonly source_snapshot_digest?: string | null
  readonly creation_operation_key?: string | null
  readonly creation_request_digest?: string | null
  /** Protocol 366: the App plan pinned at the first deployment preparation. */
  readonly apps?: { readonly schema?: string | null; readonly apps?: readonly unknown[] | null } | null
  readonly queue_ref?: string | null
  readonly alias?: string | null
  readonly enabled?: boolean | null
  readonly kind?: "ingress" | "schedule_only" | string | null
  readonly route?: string | null
  readonly methods?: readonly string[] | null
  readonly parser?: unknown
  readonly input_schema?: unknown
  readonly trace_exposure?: {
    readonly nodes?: Readonly<Record<string, readonly string[]>> | null
  } | null
  readonly transport?: { readonly kind?: string | null } | string | null
  readonly mode?: "sync" | "async" | string | null
  readonly sync_timeout_ms?: number | null
  readonly poll_ms?: number | null
  readonly status?: string | null
  readonly open_url?: string | null
  readonly viewer_url?: string | null
  readonly display_url?: string | null
  readonly tunnel_url?: string | null
  readonly public_url?: string | null
  readonly local_url?: string | null
  readonly deployment?: {
    readonly kind?: string | null
    readonly url?: string | null
    readonly viewer_url?: string | null
    readonly display_url?: string | null
    readonly tunnel_url?: string | null
    readonly public_url?: string | null
    readonly local_url?: string | null
    readonly access?: "local" | "tunnel" | "public" | string | null
    readonly location?: string | null
    readonly binding?: {
      readonly setup_id?: string | null
      readonly operation_key?: string | null
      readonly deployment_id?: string | null
      readonly release_id?: string | null
      readonly package_digest?: string | null
      readonly desired_revision?: number | null
      readonly bound_at_ms?: number | null
    } | null
  } | string | null
  readonly runtime?: {
    readonly reachable?: boolean | null
    readonly error?: string | null
  } | null
  readonly runtime_last_heartbeat_at_ms?: number | null
  readonly runtime_last_error?: string | null
  readonly runtime_logs?: readonly RuntimeWorkflowPublicationLogEntry[] | null
  readonly schedule_count?: number | null
  readonly schedules?: readonly RuntimeWorkflowScheduleSummary[] | null
  readonly watchdog_count?: number | null
  readonly watchdogs?: readonly RuntimeWorkflowWatchdogSummary[] | null
  readonly latest_run?: RuntimeWorkflowRunSummary | null
  readonly recent_runs?: readonly RuntimeWorkflowRunSummary[] | null
  readonly latest_output?: RuntimeWorkflowPublicationOutputSummary | null
  readonly created_at_ms?: number | null
  readonly updated_at_ms?: number | null
}

type RuntimeWorkflowPublicationLogEntry = {
  readonly at_ms?: number | null
  readonly level?: string | null
  readonly message?: string | null
}

export type RuntimeWorkflowScheduleSummary = {
  readonly id: string
  readonly workflow_id?: string | null
  readonly endpoint_id?: string | null
  readonly queue_id?: string | null
  readonly queue_ref?: string | null
  readonly enabled?: boolean | null
  readonly trigger?: RuntimeWorkflowScheduleTrigger | null
  readonly invocation_prompt?: string | null
  readonly overlap_policy?: "skip" | "queue" | string | null
  readonly max_runs?: number | null
  readonly runs_started?: number | null
  readonly status?: string | null
  readonly last_status?: string | null
  readonly last_error?: string | null
  readonly last_workflow_run_id?: string | null
  readonly next_run_at_ms?: number | null
  readonly last_run_at_ms?: number | null
  readonly created_at_ms?: number | null
  readonly updated_at_ms?: number | null
}

type RuntimeWorkflowScheduleTrigger =
  | { readonly kind?: "interval"; readonly every_seconds?: number | null }
  | { readonly kind?: "cron"; readonly expression?: string | null; readonly timezone?: string | null }
  | { readonly kind?: string | null; readonly [key: string]: unknown }

type RuntimeWorkflowWatchdogSummary = RuntimeWorkflowScheduleSummary

export type RuntimeWorkflowPublicationOutputSummary = {
  readonly kind?: "partial" | "final" | string | null
  readonly message?: unknown | null
  readonly artifacts?: readonly unknown[] | null
  readonly intermediate_output_id?: string | null
}

type RuntimeSessionActivitySummary = {
  readonly pending_interaction_count?: number | null
  readonly agent_count?: number | null
  readonly working_agent_count?: number | null
  readonly active_prompt_count?: number | null
  readonly queued_prompt_count?: number | null
  readonly error_agent_count?: number | null
  readonly remote_agent_count?: number | null
  readonly missing_worker_provider_run_count?: number | null
  readonly home_proxy_agent_count?: number | null
  readonly remote_extension_sync_issue_count?: number | null
  readonly remote_extension_pending_revoke_count?: number | null
  readonly unread_idle_agent_count?: number | null
}

export type RuntimeItemActivitySummary = {
  readonly working?: boolean | null
  readonly active_prompt_count?: number | null
  readonly queued_prompt_count?: number | null
  readonly error?: boolean | null
  readonly unread_idle_output?: boolean | null
}

type RuntimeExtensionKind = "mcp" | "skill" | "script" | "connector" | "app"

type RuntimeExtensionGrant = {
  readonly kind: RuntimeExtensionKind
  readonly name: string
  readonly environment?: string | null
  readonly credential?: string | null
  readonly max_safety?: string | null
}

type RuntimeRemoteExecutionSummary = {
  readonly worker_kernel_id?: string | null
  readonly worker_machine_id?: string | null
  readonly execution_lease_id?: string | null
  readonly leased_agent_id?: string | null
  readonly active_worker_provider_run_id?: string | null
  readonly kind?: string | null
}

type RuntimeAgentPlacementSummary = {
  readonly kernel_id: string
  readonly machine_id: string
  readonly slice_id?: string | null
  readonly slice_name?: string | null
  readonly slice_display_endpoint?: {
    readonly slice_id?: string | null
    readonly kind?: string | null
    readonly url?: string | null
    readonly access?: string | null
    readonly expires_at_ms?: number | null
    readonly capabilities?: readonly string[] | null
  } | null
}

type RuntimeRemoteExtensionManifestSyncStatus = {
  readonly state: "synced" | "syncing" | "pending" | "failed" | "stale"
  readonly manifest_hash?: string | null
  readonly last_attempted_at_ms?: number | null
  readonly last_synced_at_ms?: number | null
  readonly last_error?: string | null
  readonly pending_revoke?: boolean | null
}

export type RuntimeMetaagentEventCounts = {
  readonly total?: number | null
  readonly unread?: number | null
  readonly unacked?: number | null
  readonly by_kind?: Record<string, number> | null
  readonly by_prompt_delivery_status?: Record<string, number> | null
}

export type RuntimeAgentSummary = {
  readonly id: string
  readonly agent_ref?: string | null
  readonly alias?: string | null
  readonly created_at_ms?: number | null
  readonly last_prompt_sent_at_ms?: number | null
  readonly provider?: string | null
  readonly account_profile?: string | null
  readonly account_label?: string | null
  readonly model?: string | null
  readonly variant?: string | null
  readonly mode?: string | null
  readonly permission?: string | null
  readonly workspace_id?: string | null
  readonly worktree_id?: string | null
  readonly workspace_label?: string | null
  readonly directory?: string | null
  readonly worktree_label?: string | null
  readonly extension_grants?: readonly RuntimeExtensionGrant[] | null
  readonly remote_execution?: RuntimeRemoteExecutionSummary | null
  readonly runtime_placement?: RuntimeAgentPlacementSummary | null
  readonly remote_extension_manifest_sync?: RuntimeRemoteExtensionManifestSyncStatus | null
  readonly external_provider_import?: RuntimeExternalProviderImportMetadata | null
  readonly activity?: RuntimeItemActivitySummary | null
  readonly metaagent_event_counts?: RuntimeMetaagentEventCounts | null
  readonly meta_mode?: RuntimeAgentMetaModeSummary | null
  readonly role?: "regular" | "meta" | string | null
}

type RuntimeAgentMetaModeSummary = {
  readonly task_id?: string | null
  readonly activated_at_ms?: number | null
  readonly baseline_execution_mode_override?: "build" | "plan" | string | null
  readonly baseline_permission_level_override?: "required" | "yolo" | string | null
}

export type RuntimeWorkflowRegistrySource = {
  readonly entry_name: string
  readonly version: string
  readonly source_scope?: string | null
  readonly source_sha256?: string | null
  readonly definition_sha256?: string | null
}

export type RuntimeWorkflowSummary = {
  readonly id: string
  readonly alias?: string | null
  readonly prompt?: string | null
  readonly created_at_ms?: number | null
  readonly revision?: number | null
  readonly registry_source?: RuntimeWorkflowRegistrySource | null
  readonly code_source?: {
    readonly artifact_name: string
    readonly language: "java_script" | "type_script"
    readonly source_sha256: string
    readonly origin: "authored" | "generated"
    readonly workflow_revision: number
    readonly bindings?: unknown
    readonly created_at_ms: number
    readonly updated_at_ms: number
  } | null
  readonly canvas_layout?: RuntimeWorkflowCanvasLayout | null
  readonly run_output_schema_ref?: string | null
  readonly schemas?: readonly RuntimeWorkflowSchemaSummary[] | null
  readonly flush_agent_context_before_run?: boolean | null
  readonly activity?: RuntimeItemActivitySummary | null
  readonly nodes?: readonly RuntimeWorkflowNodeSummary[] | null
  readonly edges?: readonly RuntimeWorkflowEdgeSummary[] | null
  readonly endpoints?: readonly RuntimeWorkflowEndpointSummary[] | null
  /** Who the workflow's runs need; absent on a kernel that does not say, which reads as the person. */
  readonly responsible?: unknown
  readonly responsible_notice?: unknown
}

type RuntimeWorkflowSchemaSummary = {
  readonly id: string
  readonly alias?: string | null
  readonly description?: string | null
  readonly schema: unknown
}

export type RuntimeWorkflowCanvasPoint = {
  readonly x: number
  readonly y: number
}

export type RuntimeWorkflowCanvasLayout = {
  readonly version?: number | null
  readonly revision?: number | null
  readonly coordinate_space?: string | null
  readonly nodes?: Record<string, RuntimeWorkflowCanvasPoint> | null
  readonly endpoints?: Record<string, RuntimeWorkflowCanvasPoint> | null
  readonly exits?: Record<string, RuntimeWorkflowCanvasPoint> | null
  readonly edges?: Record<string, { readonly waypoints?: readonly RuntimeWorkflowCanvasPoint[] | null }> | null
}

export type WorkflowProofFieldSelector =
  | { readonly kind: "json_pointer"; readonly pointer: string }
  | { readonly kind: "key"; readonly key: string }

export type WorkflowProofNumberComparison = "eq" | "ne" | "lt" | "le" | "gt" | "ge"

export type WorkflowProofRunValue =
  | { readonly kind: "run_id" }
  | { readonly kind: "workflow_id" }
  | { readonly kind: "input_field"; readonly selector: WorkflowProofFieldSelector }

export type WorkflowProofCheck =
  | {
    readonly kind: "file_exists"
    readonly label?: string | null
    readonly path: string
    readonly require_fresh?: boolean
    readonly referenced_extensions?: readonly string[]
  }
  | {
    readonly kind: "file_contains"
    readonly label?: string | null
    readonly path: string
    readonly contains: readonly string[]
    readonly require_fresh?: boolean
  }
  | {
    readonly kind: "file_number"
    readonly label?: string | null
    readonly path: string
    readonly selector: WorkflowProofFieldSelector
    readonly comparison: WorkflowProofNumberComparison
    readonly expected: string
    readonly require_fresh?: boolean
  }
  | {
    readonly kind: "field_equals_run_value"
    readonly label?: string | null
    readonly path: string
    readonly selector: WorkflowProofFieldSelector
    readonly run_value: WorkflowProofRunValue
    readonly require_fresh?: boolean
  }
  | {
    readonly kind: "fields_differ"
    readonly label?: string | null
    readonly path: string
    readonly first: WorkflowProofFieldSelector
    readonly second_path?: string | null
    readonly second: WorkflowProofFieldSelector
    readonly require_fresh?: boolean
  }
  | {
    readonly kind: "command"
    readonly label?: string | null
    readonly argv: readonly string[]
    readonly cwd?: string | null
    readonly timeout_ms?: number
  }

export type WorkflowProofCheckOutcome = {
  readonly label: string
  readonly passed: boolean
  readonly path?: string | null
  readonly reason?: string | null
}

export type WorkflowNodeProofCheckState = {
  readonly passed: boolean
  readonly outcomes?: readonly WorkflowProofCheckOutcome[] | null
  readonly best_failed_count?: number | null
  readonly stalled_rounds?: number | null
  readonly reminder_count?: number | null
  readonly last_counted_prompt_id?: string | null
  readonly evaluated_at_ms?: number | null
}

export type RuntimeWorkflowNodeSummary = {
  readonly id: string
  readonly agent_id?: string | null
  readonly public_label?: string | null
  readonly instructions?: string | null
  readonly can_complete_workflow_run?: boolean | null
  readonly can_emit_intermediate_run_output?: boolean | null
  readonly wait_for_all_inputs?: boolean | null
  readonly intermediate_output_schema_ref?: string | null
  readonly max_turns?: number | null
  readonly proof_checks?: readonly WorkflowProofCheck[] | null
}

export type RuntimeWorkflowEdgeSummary = {
  readonly id: string
  readonly from_node_id?: string | null
  readonly to_node_id?: string | null
  readonly source_side?: "top" | "right" | "bottom" | "left" | null
  readonly target_side?: "top" | "right" | "bottom" | "left" | null
  readonly handoff_schema_ref?: string | null
  readonly validation_policy?: "warn" | "halt" | null
}

export type RuntimeWorkflowEndpointSummary = {
  readonly id: string
  readonly alias?: string | null
  readonly entry_node_id?: string | null
  readonly max_instances?: number | null
}

export type RuntimeWorkflowEndpointInstanceSummary = {
  readonly id: string
  readonly workflow_id: string
  readonly endpoint_id: string
  readonly workflow_revision?: number | null
  readonly ordinal?: number | null
  readonly primary?: boolean | null
  readonly node_agent_ids?: Readonly<Record<string, string>> | null
  readonly worktree_id?: string | null
  readonly status?: "idle" | "busy" | "stale" | string | null
  readonly active_run_id?: string | null
  readonly created_at_ms?: number | null
  readonly updated_at_ms?: number | null
}

export type RuntimeWorkflowNodeRunSummary = {
  readonly id: string
  readonly node_id?: string | null
  readonly agent_id?: string | null
  readonly iteration_index?: number | null
  readonly status?: string | null
  readonly summary?: string | null
  readonly completion?: {
    readonly summary?: string | null
    readonly output?: { readonly message?: unknown | null } | null
  } | null
  readonly thinking_traces?: readonly {
    readonly id?: string | null
    readonly message?: string | null
    readonly timestamp_ms?: number | null
  }[] | null
  readonly provider_run_id?: string | null
  readonly rendered_prompt?: string | null
  readonly turn?: {
    readonly provider_run_id?: string | null
  } | null
  readonly turn_envelope?: {
    readonly provider_run_id?: string | null
    readonly prepared_at_ms?: number | null
    readonly rendered_prompt?: string | null
    readonly runtime_tool_calls?: readonly {
      readonly tool_name?: string | null
      readonly ok?: boolean | null
      readonly timestamp_ms?: number | null
      readonly error?: string | null
    }[] | null
  } | null
  readonly created_at_ms?: number | null
  readonly started_at_ms?: number | null
  readonly completed_at_ms?: number | null
  readonly proof_check_state?: WorkflowNodeProofCheckState | null
}

type RuntimeWorkflowMessageSummary = {
  readonly [key: string]: unknown
  readonly id?: string | null
  readonly source_node_run_id?: string | null
  readonly source_node_iteration_index?: number | null
  readonly edge_id?: string | null
  readonly target_node_id?: string | null
  readonly message_type?: string | null
  readonly summary?: string | null
  readonly handoff_payload?: string | null
  readonly consumed_by_node_run_id?: string | null
  readonly created_at_ms?: number | null
}

export type RuntimeWorkflowRunSummary = {
  readonly created_before_ownership_tracking?: boolean
  readonly id: string
  readonly workflow_id?: string | null
  readonly workflow_revision?: number | null
  readonly registry_source?: RuntimeWorkflowRegistrySource | null
  readonly endpoint_id?: string | null
  readonly runtime_instance_id?: string | null
  readonly invocation_source?: "manual" | "scheduled" | "event" | string | null
  readonly runtime_agent_ids_by_node?: Readonly<Record<string, string>> | null
  readonly publication_invocation?: {
    readonly publication_id?: string | null
    readonly hook_id?: string | null
    readonly invocation_id?: string | null
    readonly transport?: string | null
    readonly endpoint_id?: string | null
    readonly queue_ref?: string | null
    readonly input?: unknown
    readonly artifacts?: readonly unknown[] | null
    readonly mode?: string | null
    readonly caller?: unknown
  } | null
  readonly queue_ref?: string | null
  readonly queue_item_id?: string | null
  readonly received_at_ms?: number | null
  readonly queued_at_ms?: number | null
  readonly entry_node_id?: string | null
  /** The run's number in its workflow, and whether it still needs someone, and why. */
  readonly number?: number | null
  readonly attention?: boolean | null
  readonly outcome?: unknown
  readonly status?: string | null
  readonly invocation_prompt?: string | null
  readonly active_node_run_id?: string | null
  readonly completed_by_node_run_id?: string | null
  readonly node_runs?: readonly RuntimeWorkflowNodeRunSummary[] | null
  readonly messages?: readonly RuntimeWorkflowMessageSummary[] | null
  readonly failure_events?: readonly unknown[] | null
  readonly intermediate_outputs?: readonly {
    readonly id?: string | null
    readonly source_node_run_id?: string | null
    readonly output?: unknown | null
    readonly valid?: boolean | null
    readonly warning?: string | null
    readonly timestamp_ms?: number | null
  }[] | null
  readonly final_output?: unknown | null
  readonly created_at_ms?: number | null
  readonly started_at_ms?: number | null
  readonly completed_at_ms?: number | null
  readonly proof_check_state?: WorkflowNodeProofCheckState | null
}

export type RuntimeWorkflowPromptQueueDefinition = {
  readonly id: string
  readonly workflow_id?: string | null
  readonly alias?: string | null
  readonly priority?: number | null
  readonly enabled?: boolean | null
  readonly created_at_ms?: number | null
  readonly updated_at_ms?: number | null
}

type RuntimeWorkflowQueuedPrompt = {
  readonly id: string
  readonly queue_id?: string | null
  readonly workflow_id?: string | null
  readonly endpoint_id?: string | null
  readonly prompt?: string | null
  readonly source?: string | null
  readonly status?: string | null
  readonly created_at_ms?: number | null
  readonly updated_at_ms?: number | null
  readonly dispatched_at_ms?: number | null
  readonly workflow_run_id?: string | null
  /** Set while a notification send is unconfirmed: held (never re-sent) until this deadline. */
  readonly delivery_uncertain_until_ms?: number | null
}



export type KernelTarget = {
  readonly kernelRef: string
  readonly localDaemonProtocolVersion?: number | null
  readonly daemonId?: string
  readonly machineId?: string
  /** What people see: the computer's name, with "-2" for a later kernel on it and a short ID on a name clash. */
  readonly name?: string
  readonly acceptingLeases?: boolean | null
  readonly available_providers?: readonly string[]
  readonly provider_accounts?: readonly ProviderAccountSummary[]
  readonly freshness?: {
    readonly effectiveStatus?: string | null
    readonly heartbeatAgeMs?: number | null
    readonly staleAfterMs?: number | null
    readonly reason?: string | null
    readonly nextAction?: string | null
  } | null
  readonly status: string
}



/** What the page's boot gate reads of the selected kernel's connection and first data. */
export type KernelBootState = {
  kernelConnectionStatus: KernelConnectionStatus
  kernelDiscoveryEmpty?: boolean | null
  target: KernelTarget | null
  inventory: InventorySnapshot | null
  inventoryStatus: InventoryStatus
}
