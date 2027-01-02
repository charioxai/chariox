import type { ExtensionGrant } from "./kernel-types-extensions.js"
import type { RuntimeSession } from "./kernel-types-session.js"
import type { AgentInstance } from "./kernel-types-runtime.js"

/** Who answers for a workflow: the person, or an agent that gets each run's needs as a prompt. */
export type WorkflowResponsible =
  | { kind: "person" }
  | { kind: "agent"; kernel_id: string; room_id: string; agent_id: string; label: string }

/** Set when the responsible agent was deleted or its kernel left the account; the person answers again. */
export type WorkflowResponsibleNotice = { kind: "agent_gone" | "machine_gone"; label: string }

/** How a run that needs someone stands: failed with its first failure, or a node held on a named thing. */
export type WorkflowRunOutcome =
  | { kind: "failed"; reason: string; detail: string }
  | {
      kind: "waiting"
      on:
        | "provider_profile_unavailable"
        | "provider_profile_unverified"
        | "provider_profile_unauthenticated"
        | "provider_profile_usage_exhausted"
        | "blocked_on_workspace_claim"
      node_id: string
      detail?: string
    }

export type WorkflowDefinition = {
  gate?: WorkflowGateDefinition | null
  created_by_agent_id?: string | null
  responsible?: WorkflowResponsible
  responsible_notice?: WorkflowResponsibleNotice
  id: string
  alias: string | null
  prompt?: string | null
  controlled_by_metaagent_id?: string | null
  /** Set on a workflow generated when an agent got a trigger or deployment. */
  origin?: {
    source_agent_id: string
    reason: "trigger" | "deploy"
    surface: "web" | "tui" | "cli"
    created_at_ms: number
  }
  created_at_ms?: number
  /** Set while the workflow is archived: hidden from lists, refused for new runs. */
  archived_at_ms?: number | null
  revision?: number
  code_source?: WorkflowCodeSourceBinding | null
  registry_source?: WorkflowRegistrySource | null
  flush_agent_context_before_run?: boolean
  max_concurrent?: number
  run_output_schema_ref?: string | null
  schemas?: WorkflowSchemaDefinition[]
  canvas_layout?: WorkflowCanvasLayout | null
  nodes?: WorkflowNodeDefinition[]
  edges?: WorkflowEdgeDefinition[]
  endpoints?: WorkflowEndpointDefinition[]
}

export type WorkflowCodeSourceOrigin = "authored" | "generated"

export type WorkflowCodeSourceBinding = {
  artifact_name: string
  language: WorkflowCodeLanguage
  source_sha256: string
  origin: WorkflowCodeSourceOrigin
  workflow_revision: number
  bindings: WorkflowCodeApplyReport
  created_at_ms: number
  updated_at_ms: number
}

export type WorkflowSchemaDefinition = {
  id: string
  alias?: string | null
  description?: string | null
  schema: unknown
}

export type WorkflowCodeDefinition = {
  schema_version?: number
  parameters_schema?: unknown | null
  workflow: WorkflowCodeWorkflow
  schemas?: WorkflowCodeSchemaDefinition[]
  nodes?: WorkflowCodeNodeDefinition[]
  edges?: WorkflowCodeEdgeDefinition[]
  endpoints?: WorkflowCodeEndpointDefinition[]
  queues?: WorkflowCodeQueueDefinition[]
  schedules?: WorkflowCodeScheduleDefinition[]
  /** Legacy workflow-code import shape. New definitions should use schedules. */
  watchdogs?: WorkflowCodeWatchdogDefinition[]
}

export type WorkflowCodeWorkflow = {
  gate?: WorkflowGateDefinition | null
  alias?: string | null
  prompt?: string | null
  flush_agent_context_before_run?: boolean | null
  max_concurrent?: number | null
  run_output_schema?: string | null
  intermediate_output_schema?: string | null
}

export type WorkflowCodeSchemaDefinition = {
  handle: string
  alias?: string | null
  description?: string | null
  schema: unknown
}

export type WorkflowCodeNodeDefinition = {
  handle: string
  agent: WorkflowCodeAgentBinding
  public_label?: string | null
  instructions?: string | null
  can_complete_workflow_run?: boolean | null
  can_emit_intermediate_run_output?: boolean | null
  wait_for_all_inputs?: boolean | null
  intermediate_output_schema?: string | null
  max_turns?: number | null
  extensions?: ExtensionGrant[]
  canvas?: WorkflowCodeCanvasPoint | null
}

export type WorkflowCodeAgentBinding =
  | ({ kind: "create" } & WorkflowCodeAgentCreate)
  | ({ kind: "existing" } & WorkflowCodeExistingAgent)

export type WorkflowCodeAgentCreate = {
  alias?: string | null
  provider: string
  model?: string | null
  effort?: string | null
  account_profile?: string | null
}

export type WorkflowCodeExistingAgent = {
  agent_ref: string
}

export type WorkflowCodeEdgeDefinition = {
  handle: string
  from_node: string
  to_node: string
  source_side?: "top" | "right" | "bottom" | "left" | null
  target_side?: "top" | "right" | "bottom" | "left" | null
  handoff_schema?: string | null
  validation_policy?: "warn" | "halt" | null
  canvas?: WorkflowCodeCanvasEdge | null
}

export type WorkflowCodeEndpointDefinition = {
  entry_nodes?: string[]
  handle: string
  entry_node: string
  alias?: string | null
  canvas?: WorkflowCodeCanvasPoint | null
}

export type WorkflowCodeQueueDefinition = {
  handle: string
  alias: string
  priority?: number
  enabled?: boolean
}

export type WorkflowCodeScheduleDefinition = {
  handle: string
  endpoint: string
  queue?: string | null
  enabled?: boolean | null
  trigger: WorkflowScheduleTrigger
  invocation_prompt: string
  overlap_policy: "skip" | "queue"
  max_runs?: number | null
}

export type WorkflowCodeWatchdogDefinition = {
  handle: string
  endpoint: string
  queue?: string | null
  enabled?: boolean | null
  interval_seconds: number
  invocation_prompt: string
  policy: "skip" | "queue"
  max_wakeups?: number | null
}

export type WorkflowCodeCanvasPoint = {
  x: number
  y: number
}

export type WorkflowCodeCanvasEdge = {
  points?: WorkflowCodeCanvasPoint[]
}

export type WorkflowCodeValidationReport = {
  ok: boolean
  diagnostics?: WorkflowCodeValidationDiagnostic[]
}

export type WorkflowCodeValidationDiagnostic = {
  severity: "error" | "warning"
  code: string
  message: string
  handle?: string | null
  source_span?: WorkflowCodeSourceSpan | null
}

export type WorkflowCodeSourceSpan = {
  start_line: number
  start_column: number
  end_line: number
  end_column: number
}

export type WorkflowCodeCompileResult = {
  definition: WorkflowCodeDefinition
  validation: WorkflowCodeValidationReport
  logs: string
}

export type WorkflowCodeApplyReport = {
  workflow_id: string
  schema_refs?: Record<string, string>
  node_ids?: Record<string, string>
  agent_ids?: Record<string, string>
  edge_ids?: Record<string, string>
  endpoint_ids?: Record<string, string>
  queue_ids?: Record<string, string>
  schedule_ids?: Record<string, string>
  /** Legacy apply report field. New reports use schedule_ids. */
  watchdog_ids?: Record<string, string>
  canvas_layout_applied: boolean
  warnings?: WorkflowCodeApplyWarning[]
}

export type WorkflowCodeApplyWarning = {
  code: string
  message: string
  handle?: string | null
}

export type WorkflowCodeStructuralChange = {
  resource: string
  current_count: number
  source_count: number
  restore_missing: number
  remove_visual_only: number
  replace_existing: number
}

export type WorkflowCodeRebuildPreview = {
  workflow_id: string
  current_workflow_revision: number
  source_workflow_revision: number
  source_sha256: string
  diverged: boolean
  restored_schemas: number
  restored_nodes: number
  restored_edges: number
  restored_endpoints: number
  restored_queues: number
  restored_schedules: number
  changes: WorkflowCodeStructuralChange[]
}

export type WorkflowCodeSourceUpdatePreview = {
  workflow_id: string
  workflow_revision: number
  previous_source_sha256: string
  generated_source_sha256: string
  changed: boolean
  previous_line_count: number
  generated_line_count: number
  added_lines: number
  removed_lines: number
  generated_source: string
}

export type WorkflowCodeProviderRebinding = {
  node: string
  provider: string
  model?: string | null
  effort?: string | null
  account_profile?: string | null
}

export type WorkflowCodeAgentRebinding = {
  node: string
  agent_ref: string
}

export type WorkflowCodeCompileAndApplyResult = {
  compile: WorkflowCodeCompileResult
  apply: WorkflowCodeApplyReport
}

export type WorkflowCodeRunResult = {
  apply: WorkflowCodeCompileAndApplyResult
  invocation: WorkflowCodeRunInvocation
}

export type WorkflowCodeRunInvocation =
  | { kind: "entry_accepted"; entry: WorkflowGateEntry }
  | {
      kind: "started"
      workflow_run: WorkflowRun
      workflow: WorkflowDefinition
      endpoint: WorkflowEndpointDefinition
    }
  | {
      kind: "enqueued"
      queued_prompt: WorkflowQueuedPrompt
      workflow: WorkflowDefinition
      endpoint: WorkflowEndpointDefinition
    }

export type WorkflowCodeLanguage = "java_script" | "type_script"

export type WorkflowCodeArtifactMetadata = {
  name: string
  language: WorkflowCodeLanguage
  path: string
  source_sha256: string
  source_bytes: number
  validation: WorkflowCodeValidationReport
  provenance: WorkflowCodeArtifactProvenance
  history?: WorkflowCodeArtifactHistoryEntry[]
  created_at_ms: number
  updated_at_ms: number
}

export type WorkflowCodeArtifactActor = {
  user_id: string
  metaagent_id?: string | null
}

export type WorkflowCodeArtifactProvenance = {
  created_by: WorkflowCodeArtifactActor
  updated_by: WorkflowCodeArtifactActor
}

export type WorkflowCodeArtifactHistoryEntry = {
  action: WorkflowCodeArtifactHistoryAction
  at_ms: number
  actor: WorkflowCodeArtifactActor
  source_sha256: string
  validation_ok?: boolean | null
  workflow_id?: string | null
  warnings?: WorkflowCodeApplyWarning[]
}

export type WorkflowCodeArtifactHistoryAction =
  | "created"
  | "updated"
  | "imported"
  | "applied"
  | "run"

export type WorkflowCodeArtifact = {
  metadata: WorkflowCodeArtifactMetadata
  source: string
  definition: WorkflowCodeDefinition
}

export type WorkflowCodeArtifactPackage = {
  package_version: number
  name: string
  language: WorkflowCodeLanguage
  source: string
  source_sha256: string
  source_bytes: number
  definition_sha256: string
  definition: WorkflowCodeDefinition
  validation: WorkflowCodeValidationReport
  exported_at_ms: number
}

export type WorkflowCodeSourceExportFormat = "inline" | "directory"
export type WorkflowCodeSourceExportAgentMode = "portable_generated" | "existing_agents"

export type WorkflowCodePackageExportTarget =
  | { kind: "artifact"; name: string }
  | { kind: "workflow"; workflow_ref: string }

export type WorkflowCodeSourceExportTarget =
  | { kind: "artifact"; name: string }
  | { kind: "workflow"; workflow_ref: string }

export type WorkflowCodeSourceExportFile = {
  path: string
  contents: string
  sha256: string
}

export type WorkflowRegistrySourceScope = "workspace" | "user" | "builtin"
export type WorkflowRegistrySourceKind = "single_file" | "source_directory"

export type WorkflowRegistrySourceInput =
  | {
      kind: "single_file"
      source: string
      source_path?: string | null
    }
  | {
      kind: "source_directory"
      files: WorkflowCodeSourceExportFile[]
    }

export type WorkflowRegistryValidationSummary = {
  ok: boolean
  diagnostics?: string[]
}

export type WorkflowRegistryEntrySummary = {
  endpoints?: string[]
  queues?: string[]
  nodes?: string[]
  default_endpoint?: string | null
}

export type WorkflowRegistrySource = {
  entry_name: string
  version: string
  source_scope: WorkflowRegistrySourceScope
  source_sha256: string
  definition_sha256: string
}

export type WorkflowRegistryEntryMetadata = {
  created_by_agent_id?: string | null
  name: string
  version?: string | null
  source_scope: WorkflowRegistrySourceScope
  source_kind: WorkflowRegistrySourceKind
  source_path: string
  source_sha256: string
  source_bytes: number
  definition_sha256?: string | null
  created_at_ms: number
  updated_at_ms: number
  validation: WorkflowRegistryValidationSummary
  summary?: WorkflowRegistryEntrySummary | null
  parameters_schema?: unknown | null
}

export type WorkflowCodeSourceExport = {
  name: string
  language: WorkflowCodeLanguage
  format: WorkflowCodeSourceExportFormat
  source_path: string
  source: string
  source_sha256: string
  source_bytes: number
  definition_sha256: string
  files?: WorkflowCodeSourceExportFile[]
}

export type WorkflowCodeValidatedResponse = {
  WorkflowCodeValidated: {
    result: WorkflowCodeCompileResult
  }
}

export type WorkflowCodeAppliedResponse = {
  WorkflowCodeApplied: {
    result: WorkflowCodeCompileAndApplyResult
    session: RuntimeSession
  }
}

export type WorkflowCodeSourceBoundResponse = {
  WorkflowCodeSourceBound: {
    workflow: WorkflowDefinition
    session: RuntimeSession
  }
}

export type WorkflowCodeRebuildPreviewResponse = {
  WorkflowCodeRebuildPreview: {
    preview: WorkflowCodeRebuildPreview
  }
}

export type WorkflowCodeSourceRebuiltResponse = {
  WorkflowCodeSourceRebuilt: {
    preview: WorkflowCodeRebuildPreview
    result: WorkflowCodeApplyReport
    session: RuntimeSession
  }
}

export type WorkflowCodeSourceUpdatePreviewResponse = {
  WorkflowCodeSourceUpdatePreview: {
    preview: WorkflowCodeSourceUpdatePreview
  }
}

export type WorkflowCodeSourceUpdatedResponse = {
  WorkflowCodeSourceUpdated: {
    preview: WorkflowCodeSourceUpdatePreview
    workflow: WorkflowDefinition
    session: RuntimeSession
  }
}

export type WorkflowCodeRunResponse = {
  WorkflowCodeRun: {
    result: WorkflowCodeRunResult
    session: RuntimeSession
  }
}

export type WorkflowCodeArtifactCreatedResponse = {
  WorkflowCodeArtifactCreated: {
    artifact: WorkflowCodeArtifact
  }
}

export type WorkflowCodeArtifactUpdatedResponse = {
  WorkflowCodeArtifactUpdated: {
    artifact: WorkflowCodeArtifact
  }
}

export type WorkflowCodeArtifactResponse = {
  WorkflowCodeArtifact: {
    artifact: WorkflowCodeArtifact
  }
}

export type WorkflowCodeArtifactsListedResponse = {
  WorkflowCodeArtifactsListed: {
    artifacts: WorkflowCodeArtifactMetadata[]
  }
}

export type WorkflowCodeArtifactDeletedResponse = {
  WorkflowCodeArtifactDeleted: {
    name: string
    path: string
  }
}

export type WorkflowCodeArtifactExportedResponse = {
  WorkflowCodeArtifactExported: {
    package: WorkflowCodeArtifactPackage
  }
}

export type WorkflowCodeArtifactImportedResponse = {
  WorkflowCodeArtifactImported: {
    artifact: WorkflowCodeArtifact
  }
}

export type WorkflowCodePackageExportedResponse = {
  WorkflowCodePackageExported: {
    package: WorkflowCodeArtifactPackage
  }
}

export type WorkflowCodePackageImportedResponse = {
  WorkflowCodePackageImported: {
    artifact: WorkflowCodeArtifact
  }
}

export type WorkflowCodeSourceExportedResponse = {
  WorkflowCodeSourceExported: {
    export: WorkflowCodeSourceExport
  }
}

export type WorkflowRegistryListedResponse = {
  WorkflowRegistryListed: {
    entries: WorkflowRegistryEntryMetadata[]
  }
}

export type WorkflowRegistryEntryResponse = {
  WorkflowRegistryEntry: {
    entry: WorkflowRegistryEntryMetadata
  }
}

export type WorkflowRegistryEntryAddedResponse = {
  WorkflowRegistryEntryAdded: {
    entry: WorkflowRegistryEntryMetadata
  }
}

export type WorkflowRegistryEntryDeletedResponse = {
  WorkflowRegistryEntryDeleted: {
    name: string
    path: string
  }
}

export type WorkflowRegistryEntryLoadedResponse = {
  WorkflowRegistryEntryLoaded: {
    entry: WorkflowRegistryEntryMetadata
    result: WorkflowCodeCompileAndApplyResult
    session: RuntimeSession
  }
}

export type WorkflowRegistryEntryRunResponse = {
  WorkflowRegistryEntryRun: {
    entry: WorkflowRegistryEntryMetadata
    result: WorkflowCodeRunResult
    session: RuntimeSession
  }
}

export type WorkflowCanvasPoint = {
  x: number
  y: number
}

export type WorkflowCanvasLayout = {
  version?: number | null
  revision: number
  coordinate_space: string
  nodes?: Record<string, WorkflowCanvasPoint>
  endpoints?: Record<string, WorkflowCanvasPoint>
  exits?: Record<string, WorkflowCanvasPoint>
  edges?: Record<string, { waypoints?: WorkflowCanvasPoint[] }>
}

export type WorkflowDesignWorkflow = {
  id: string
  alias?: string | null
  prompt?: string | null
  flush_agent_context_before_run?: boolean | null
  max_concurrent?: number | null
  run_output_schema_ref?: string | null
  schemas?: WorkflowSchemaDefinition[]
}

export type WorkflowDesignWorkflowPatch = {
  alias?: string | null
  prompt?: string | null
  flush_agent_context_before_run?: boolean | null
  max_concurrent?: number | null
  run_output_schema_ref?: string | null
}

export type WorkflowDesignSchemaPatch = {
  alias?: string | null
  description?: string | null
  schema?: unknown
}

export type WorkflowProofFieldSelector =
  | { kind: "json_pointer"; pointer: string }
  | { kind: "key"; key: string }

export type WorkflowProofNumberComparison = "eq" | "ne" | "lt" | "le" | "gt" | "ge"

export type WorkflowProofRunValue =
  | { kind: "run_id" }
  | { kind: "workflow_id" }
  | { kind: "input_field"; selector: WorkflowProofFieldSelector }

export type WorkflowProofCheck =
  | {
    kind: "file_exists"
    label?: string | null
    path: string
    require_fresh?: boolean
    referenced_extensions?: string[]
  }
  | {
    kind: "file_contains"
    label?: string | null
    path: string
    contains: string[]
    require_fresh?: boolean
  }
  | {
    kind: "file_number"
    label?: string | null
    path: string
    selector: WorkflowProofFieldSelector
    comparison: WorkflowProofNumberComparison
    expected: string
    require_fresh?: boolean
  }
  | {
    kind: "field_equals_run_value"
    label?: string | null
    path: string
    selector: WorkflowProofFieldSelector
    run_value: WorkflowProofRunValue
    require_fresh?: boolean
  }
  | {
    kind: "fields_differ"
    label?: string | null
    path: string
    first: WorkflowProofFieldSelector
    second_path?: string | null
    second: WorkflowProofFieldSelector
    require_fresh?: boolean
  }

export type WorkflowDesignNode = {
  id: string
  agent_id: string
  label?: string | null
  instructions?: string | null
  can_complete_workflow_run?: boolean | null
  can_emit_intermediate_run_output?: boolean | null
  wait_for_all_inputs?: boolean | null
  intermediate_output_schema_ref?: string | null
  max_turns?: number | null
  proof_checks?: WorkflowProofCheck[]
}

export type WorkflowDesignNodePatch = {
  label?: string | null
  instructions?: string | null
  can_complete_workflow_run?: boolean | null
  can_emit_intermediate_run_output?: boolean | null
  wait_for_all_inputs?: boolean | null
  intermediate_output_schema_ref?: string | null
  max_turns?: number | null
  proof_checks?: WorkflowProofCheck[]
}

export type WorkflowDesignEdge = {
  id: string
  from_node_id: string
  to_node_id: string
  source_side?: "top" | "right" | "bottom" | "left" | null
  target_side?: "top" | "right" | "bottom" | "left" | null
  handoff_schema_ref?: string | null
  validation_policy?: "warn" | "halt" | null
}

export type WorkflowDesignEdgePatch = {
  handoff_schema_ref?: string | null
  validation_policy?: "warn" | "halt" | null
}

export type WorkflowDesignEndpoint = {
  id: string
  alias?: string | null
  entry_node_id: string
  max_instances?: number
}

export type WorkflowDesignEndpointPatch = {
  alias?: string | null
  entry_node_id?: string | null
  max_instances?: number
}

export type WorkflowDesignOp =
  | { kind: "workflow_create"; workflow: WorkflowDesignWorkflow }
  | { kind: "workflow_update"; workflow_id: string; patch: WorkflowDesignWorkflowPatch }
  | { kind: "workflow_remove"; workflow_id: string }
  | { kind: "workflow_archive"; workflow_id: string; archived: boolean }
  | { kind: "schema_add"; workflow_id: string; schema: WorkflowSchemaDefinition }
  | { kind: "schema_update"; workflow_id: string; schema_id: string; patch: WorkflowDesignSchemaPatch }
  | { kind: "schema_remove"; workflow_id: string; schema_id: string }
  | { kind: "node_add"; workflow_id: string; node: WorkflowDesignNode; position?: WorkflowCanvasPoint | null }
  | { kind: "node_update"; workflow_id: string; node_id: string; patch: WorkflowDesignNodePatch }
  | { kind: "node_move"; workflow_id: string; node_id: string; position: WorkflowCanvasPoint }
  | { kind: "node_remove"; workflow_id: string; node_id: string }
  | { kind: "edge_add"; workflow_id: string; edge: WorkflowDesignEdge }
  | { kind: "edge_update"; workflow_id: string; edge_id: string; patch: WorkflowDesignEdgePatch }
  | { kind: "edge_remove"; workflow_id: string; edge_id: string }
  | { kind: "endpoint_add"; workflow_id: string; endpoint: WorkflowDesignEndpoint; position?: WorkflowCanvasPoint | null }
  | { kind: "endpoint_update"; workflow_id: string; endpoint_id: string; patch: WorkflowDesignEndpointPatch }
  | { kind: "endpoint_move"; workflow_id: string; endpoint_id: string; position: WorkflowCanvasPoint }
  | { kind: "endpoint_remove"; workflow_id: string; endpoint_id: string }

export type WorkflowDesignOpForwarded = {
  session_id: string
  origin_client_id: string
  op_id: string
  kernel_sequence: number
  op: WorkflowDesignOp
}

export type WorkflowEndpointDefinition = {
  entry_nodes?: string[]
  id: string
  owner_user_id?: string
  alias: string | null
  entry_node_id: string
  max_instances?: number
}

export type WorkflowPublicationDefinition = {
  id: string
  session_id: string
  workflow_id: string
  endpoint_id: string
  queue_ref?: string | null
  alias?: string | null
  enabled: boolean
  kind?: "ingress" | "schedule_only" | "event_based" | string | null
  route?: string | null
  methods?: string[]
  transport?: unknown | null
  parser?: unknown | null
  input_schema?: unknown | null
  trace_exposure?: PublicationTraceExposurePolicy | null
  mode?: string | null
  sync_timeout_ms?: number | null
  poll_ms?: number | null
  source_workflow_revision?: number | null
  source_snapshot_digest?: string | null
  creation_operation_key?: string | null
  creation_request_digest?: string | null
  runtime_materialization?: { key: string; agent_id_map: Record<string, string> }
  /** The App plan of the owner's latest deployment export (377: per release). */
  apps?: WorkflowPublicationApps
  /** Protocol 377: each exported release's App plan by package digest, newest last. */
  release_app_plans?: { package_digest: string; plan: WorkflowPublicationApps }[]
  /** A plan a publication pinned before 377, kept for its releases of then. */
  pre_release_app_plan?: WorkflowPublicationApps
  /** Releases whose plans were pruned; they have no App plan. */
  pruned_release_digests?: string[]
  /** Protocol 378: each exported release's inputs digest by package digest, newest last. */
  release_inputs?: { package_digest: string; inputs_digest: string }[]
  status?: string | null
  open_url?: string | null
  viewer_url?: string | null
  deployment?: unknown | null
  runtime_last_heartbeat_at_ms?: number | null
  runtime_last_error?: string | null
  runtime?: unknown | null
  schedule_count?: number | null
  schedules?: unknown[]
  watchdog_count?: number | null
  watchdogs?: unknown[]
  latest_run?: unknown | null
  recent_runs?: unknown[]
  latest_output?: unknown | null
  runtime_logs?: WorkflowPublicationRuntimeLogEntry[]
  created_by_user_id: string
  created_at_ms: number
  updated_at_ms: number
}

/** Protocol 366: the Apps a publication's workflow uses, pinned at its first
 * deployment preparation (`apps.json` and `capabilities.apps` in its package). */
export type WorkflowPublicationApps = {
  schema: "chariox.publication-apps.v1"
  apps: WorkflowPublicationApp[]
}

export type WorkflowPublicationApp = {
  installation_id: string
  app_id: string
  version: string
  publisher_id: string
  publisher_key_id: string
  publisher_key_fingerprint: string
  package_digest: string
  schema_version: number
  capabilities_digest: string
  grants: { agent_id: string; node_ids: string[] }[]
  automations: {
    automation_id: string
    event_name: string
    event_version: number
    endpoint_id: string
    queue_id: string
    scheduled: boolean
  }[]
  inbox_routes: {
    route_id: string
    event_name: string
    source_event_type: string
    source_event_version: number
    connection: { generator_id: string; connection_id: string; connection_scope: string } | null
  }[]
  connections: { generator_id: string; connection_id: string; actions: string[] }[]
}

export type WorkflowPublicationRuntimeLogEntry = {
  at_ms: number
  level: string
  message: string
}

export type WorkflowEventDeliveryReceipt = {
  delivery_id: string
  binding_id: string
  occurrence_id: string
  queued_prompt_id: string
  accepted_at_ms: number
  expires_at_ms: number
}

export type WorkflowPublicationPackageFile = {
  path: string
  content_base64: string
  executable?: boolean
}

export type WorkflowPublicationPackageExportedResponse = {
  WorkflowPublicationPackageExported: {
    publication: WorkflowPublicationDefinition
    package_version: number
    package_digest: string
    package_archive_base64: string
    package_files: WorkflowPublicationPackageFile[]
  }
}

export type WorkflowPublicationRuntimeAction = "start" | "stop" | "restart" | "inspect"

export type WorkflowPublicationRuntimeControlledResponse = {
  WorkflowPublicationRuntimeControlled: {
    publication: WorkflowPublicationDefinition
    action: WorkflowPublicationRuntimeAction
    status: string
    local_url?: string | null
    open_url?: string | null
    viewer_url?: string | null
    process_id?: number | null
    message?: string | null
  }
}

export type WorkflowPublicationEndpointRegisteredResponse = {
  WorkflowPublicationEndpointRegistered: {
    publication: WorkflowPublicationDefinition
    open_url: string
    viewer_url: string
    access: string
    expires_at_ms?: number | null
  }
}

export type PublicationTraceLevel =
  | "output_summary"
  | "assistant_messages"
  | "thinking"
  | "tool_use"

export type PublicationTraceExposurePolicy = {
  nodes?: Record<string, PublicationTraceLevel[]>
}

export type WorkflowPublicationSnapshot = {
  schema_version: number
  captured_at_ms?: number | null
  source_session?: WorkflowPublicationSourceSessionSnapshot | null
  workflow: WorkflowDefinition
  endpoint?: WorkflowEndpointDefinition | null
  queues?: WorkflowPromptQueueDefinition[]
  schedules?: WorkflowScheduleDefinition[]
  watchdogs?: WorkflowWatchdogDefinition[]
  agents?: AgentInstance[]
}

export type WorkflowPublicationSourceSessionSnapshot = {
  id?: string | null
  alias?: string | null
  workspace_id: string
  worktree_id: string
}

export type WorkflowScheduleTrigger =
  | { kind: "interval"; every_seconds: number }
  | { kind: "cron"; expression: string; timezone: string }

export type WorkflowScheduleDefinition = {
  id: string
  workflow_id: string
  endpoint_id: string
  queue_id?: string | null
  enabled: boolean
  trigger: WorkflowScheduleTrigger
  invocation_prompt: string
  overlap_policy: "skip" | "queue"
  max_runs?: number | null
  runs_started: number
  last_scheduled_for_ms?: number | null
  next_run_at_ms: number
  last_run_at_ms?: number | null
  last_status?: string | null
  last_error?: string | null
  last_workflow_run_id?: string | null
  pending_run?: boolean
  created_at_ms: number
  updated_at_ms: number
  interval_seconds?: number
  policy?: "skip" | "queue"
  max_wakeups?: number | null
  wakeups_executed?: number
}

export type WorkflowWatchdogDefinition = WorkflowScheduleDefinition

export type WorkflowPromptQueueDefinition = {
  id: string
  workflow_id: string
  alias: string
  priority: number
  enabled: boolean
  created_at_ms: number
  updated_at_ms: number
}

export type WorkflowQueuedPrompt = {
  gate_entry_id?: string | null
  gate_routes?: WorkflowGateRoute[]
  created_by_agent_id?: string | null
  id: string
  queue_id: string
  workflow_id: string
  endpoint_id: string
  prompt?: string | null
  publication_invocation?: WorkflowPublicationInvocationEnvelope | null
  source: "manual" | "scheduled" | "watchdog"
  schedule_id?: string | null
  watchdog_id?: string | null
  status: "queued" | "dispatching" | "running" | "completed" | "cancelled"
  created_at_ms: number
  updated_at_ms: number
  dispatched_at_ms?: number | null
  workflow_run_id?: string | null
  /** Set while a notification send is unconfirmed: held (never re-sent) until this deadline. */
}

export type WorkflowPublicationInvocationEnvelope = {
  http_method?: string | null
  publication_id: string
  hook_id?: string | null
  invocation_id: string
  transport: string
  endpoint_id: string
  queue_ref?: string | null
  input?: unknown
  artifacts?: unknown[]
  mode?: string | null
  caller?: unknown
}

export type WorkflowNodeDefinition = {
  id: string
  agent_id: string
  owner_user_id?: string
  created_by_user_id?: string
  public_label?: string
  instructions?: string | null
  can_complete_workflow_run?: boolean
  can_emit_intermediate_run_output?: boolean
  wait_for_all_inputs?: boolean
  intermediate_output_schema_ref?: string | null
  max_turns?: number | null
}

export type WorkflowEdgeDefinition = {
  id: string
  from_node_id: string
  to_node_id: string
  created_by_user_id?: string
  source_side?: "top" | "right" | "bottom" | "left" | null
  target_side?: "top" | "right" | "bottom" | "left" | null
  handoff_schema_ref?: string | null
  validation_policy?: "warn" | "halt" | null
}

export type WorkflowMessage = {
  id: string
  source_node_run_id: string | null
  source_node_iteration_index?: number | null
  edge_id?: string | null
  target_node_id: string
  message_type: string
  summary: string
  handoff_payload: string
  created_at_ms: number
}

export type WorkflowNodeRunProvider = {
  provider_run_id: string
  provider: string
  model: string
  account_profile: string
}

export type WorkflowNodeRun = {
  id: string
  node_id: string
  agent_id: string
  iteration_index?: number
  status: string
  workspace_claim_holding_run_id?: string
  waiting_reason?: "provider_profile_unavailable" | "provider_profile_unverified" | "provider_profile_unauthenticated" | "provider_profile_usage_exhausted"
  waiting_account?: string
  waiting_until_ms?: number
  summary: string | null
  /** The provider run that ended this node run's turn; absent when no provider run served it. */
  ran_on?: WorkflowNodeRunProvider
  completion?: {
    summary: string
    output?: {
      message: string
    } | null
  } | null
  turn_envelope?: {
    delivery_token: string
    state: string
    rendered_prompt?: string | null
    mailbox_content?: string | null
    handoff_payloads_json?: string | null
    runtime_tool_calls?: {
      tool_name: string
      arguments_json: string
      result_json?: string | null
      ok: boolean
      timestamp_ms: number
    }[]
    prepared_at_ms: number
    dispatched_at_ms?: number | null
    acknowledged_at_ms?: number | null
    validated_completed_at_ms?: number | null
  } | null
  thinking_traces?: {
    id: string
    message: string
    timestamp_ms: number
  }[]
  created_at_ms: number
  started_at_ms: number | null
  completed_at_ms: number | null
}

export type WorkflowFailureEvent = {
  kind: string
  /** Why the kernel itself stopped the run; absent for every other stop. */
  cause?: "room_ended"
  source_node_run_id: string
  edge_ids: string[]
  message: string
  timestamp_ms: number
}

export type WorkflowRun = {
  created_before_ownership_tracking?: boolean
  created_by_agent_id?: string | null
  id: string
  /** Monotonic per workflow; the first run is 1. */
  number?: number
  /** True while the run needs someone and nobody cleared that need. */
  attention?: boolean
  outcome?: WorkflowRunOutcome
  workflow_id: string
  workflow_revision?: number
  registry_source?: WorkflowRegistrySource | null
  endpoint_id: string
  entry_node_id: string
  runtime_instance_id?: string | null
  invocation_source?: "manual" | "scheduled" | "event"
  runtime_agent_ids_by_node?: Record<string, string>
  status: string
  invocation_prompt: string | null
  publication_invocation?: WorkflowPublicationInvocationEnvelope | null
  queue_ref?: string | null
  queue_item_id?: string | null
  received_at_ms?: number
  queued_at_ms?: number | null
  active_node_run_id: string | null
  node_runs: WorkflowNodeRun[]
  messages: WorkflowMessage[]
  failure_events?: WorkflowFailureEvent[]
  intermediate_outputs?: {
    id: string
    source_node_run_id: string
    output: {
      message: string
    }
    valid: boolean
    warning?: string | null
    timestamp_ms: number
  }[]
  final_output?: {
    message: string
    artifacts?: unknown[]
  } | null
  final_output_valid?: boolean | null
  final_output_warning?: string | null
  completed_by_node_run_id?: string | null
  created_at_ms: number
  started_at_ms: number | null
  completed_at_ms: number | null
}

export type WorkflowEndpointRuntimeInstance = {
  id: string
  workflow_id: string
  endpoint_id: string
  workflow_revision: number
  ordinal: number
  primary: boolean
  node_agent_ids: Record<string, string>
  worktree_id: string
  status: "idle" | "busy" | "stale"
  active_run_id?: string | null
  created_at_ms: number
  updated_at_ms: number
}

export type WorkflowConsoleEntry = {
  timestamp_ms: number
  source_node_run_id?: string | null
  source_agent_id?: string | null
  text: string
}

export type WorkflowConsole = {
  workflow_id: string
  entries?: WorkflowConsoleEntry[]
}

export type ReadDirectoryTreeResult = {
  session_id: string
  root_path: string
  entries: unknown[]
}

/** Protocol 436: public room-local inventory; independent of trigger admission. */
export type RoomWorkflowInventory = {
  session_id: string
  home_kernel_id: string
  revision: string
  workflow_count: number
  /** Archived workflows are left out of `workflows`. */
  archived_count?: number
  workflows: RoomWorkflowSummary[]
}
export type RoomWorkflowSummary = {
  workflow_id: string
  workflow_revision: number
  label: string
  state: "idle" | "running" | "paused" | "mixed"
  running_count: number
  paused_count: number
  queued_count: number
  runs: RoomWorkflowRunSummary[]
  endpoints: RoomWorkflowEndpointSummary[]
}
export type RoomWorkflowRunSummary = {
  created_before_ownership_tracking?: boolean
  run_id: string
  endpoint_id: string
  registry_source?: WorkflowRegistrySource | null
  status: WorkflowRun["status"]
  can_pause: boolean
  can_resume: boolean
  can_stop: boolean
}
export type RoomWorkflowEndpointSummary = {
  endpoint_id: string
  label: string
  entry_node_id: string
  can_start: boolean
  start_disabled_reason?: string | null
}
export type RoomWorkflowRunAction = "pause" | "resume" | "stop"
export type RoomWorkflowRunsControlled = {
  inventory: RoomWorkflowInventory
  results: { run_id: string; outcome: "applied" | "unchanged" | "failed"; error?: string | null }[]
}

export type WorkflowGateDefinition = {
  abi: "gate_v1"
  module_sha256: string
  config: Record<string, unknown>
  config_sha256: string
}
export type WorkflowGateRoute = { node_id: string; payload: unknown; prompt?: string | null }
export type WorkflowGateEntry = {
  entry_id: string
  session_id: string
  workflow_id: string
  workflow_revision: number
  module_sha256: string
  config_sha256: string
  binding_id: string
  disposition: "ready" | "evaluating" | "deferred" | "batched" | "waiting_for_queue" | "queued" | "dropped" | "failed" | "expired" | "cancelled"
  accepted_at_ms: number
  deadline_ms: number
  next_due_at_ms: number | null
  evaluation_count: number
  queued_prompt_id: string | null
  failure: string | null
  replay_compacted_at_ms?: number
  decisions: WorkflowGateDecisionRecord[]
}
export type WorkflowGateState = { workflow: Record<string, unknown>; binding: Record<string, unknown> }
export type WorkflowGateEvaluation = {
  input: {
    abi: "gate_v1"; entry_id: string; endpoint_id: string; allowed_entry_nodes: string[]; binding_id: string
    phase: "trigger" | "resume" | "batch_flush"; accepted_at_ms: number; evaluation_at_ms: number; deadline_ms: number
    trigger: null | { kind: "app_event" | "workflow_notification" | "http" | "schedule" | "manual"; occurrence_id: string; occurred_at_ms: number | null; data: Record<string, unknown> | null; data_schema: null | { source_kind: string; event_type: string; version: number; sha256: string; schema: Record<string, unknown> }; prompt: string | null; artifacts: unknown[] }
    batch: null | { key: string; flush_at_ms: number; items: { entry_id: string; payload: unknown }[] }
  }
  configuration: { workflow_revision: string; config_sha256: string; config: Record<string, unknown> }
  state: WorkflowGateState
}
export type WorkflowGateOutput = {
  decision: { kind: "run"; targets: WorkflowGateRoute[] } | { kind: "drop" } | { kind: "defer_until"; at_ms: number } | { kind: "batch"; key: string; flush_at_ms: number; payload: unknown }
  state: WorkflowGateState; reason: string; logs: string[]
}
export type WorkflowGateReport = { outcome: { Ok: WorkflowGateOutput } | { Err: string }; fuel_consumed: number; execution_ms: number; profile: string }
export type WorkflowGateDecisionRecord = { evaluation_number: number; evaluation?: WorkflowGateEvaluation; report?: WorkflowGateReport; compacted?: { evaluation_sha256: string; report_sha256: string; decision: string; target_nodes: string[]; next_due_at_ms: number | null; batch_key: string | null; reason: string; profile: string; fuel_consumed: number; execution_ms: number }; state_revision_before: number; state_revision_after: number }
export type WorkflowGateAction =
  | {kind:"entries";after?:string|null;limit:number}
  | {kind:"state";binding_id?:string|null}
  | {kind:"reset_state";reason:string}
  | { kind: "put_module"; wasm_base64: string; sha256: string }
  | { kind: "test"; module_sha256: string; evaluation: WorkflowGateEvaluation }
  | { kind: "entry"; entry_id: string }
  | { kind: "cancel"; entry_id: string; reason: string }
