// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
/** What a person picks: the kernel fills in the label. */
export type ResponsibleTarget =
  | { readonly kind: "person" }
  | { readonly kind: "agent"; readonly kernel_id: string; readonly room_id: string; readonly agent_id: string }

export type WorkflowCanvasLayoutPatch =
  | { readonly kind: "node_position"; readonly node_id: string; readonly x: number; readonly y: number }
  | { readonly kind: "endpoint_position"; readonly endpoint_id: string; readonly x: number; readonly y: number }
  | { readonly kind: "exit_position"; readonly node_id: string; readonly x: number; readonly y: number }
  | { readonly kind: "edge_waypoints"; readonly edge_id: string; readonly waypoints: readonly { readonly x: number; readonly y: number }[] }

export const workflowCodeRoundTripMinimumProtocolVersion = 256

export function kernelSupportsWorkflowCodeRoundTrip(protocolVersion: number | null | undefined): boolean {
  return typeof protocolVersion === "number"
    && protocolVersion >= workflowCodeRoundTripMinimumProtocolVersion
}

export function applyWorkflowCodeRequest(sessionId: string, source: string) {
  return {
    ApplyWorkflowCode: {
      session_id: sessionId,
      node_path: "node",
      source,
    },
  }
}

export function importWorkflowCodePackageRequest(
  sessionId: string,
  workflowCodePackage: Record<string, unknown>,
) {
  return {
    ImportWorkflowCodePackage: {
      session_id: sessionId,
      package: workflowCodePackage,
      overwrite: true,
      node_path: "node",
    },
  }
}

export function applyWorkflowCodeArtifactRequest(sessionId: string, name: string) {
  return {
    ApplyWorkflowCodeArtifact: {
      session_id: sessionId,
      name,
    },
  }
}

export function createWorkflowCodeArtifactRequest(
  sessionId: string,
  name: string,
  source: string,
) {
  return {
    CreateWorkflowCodeArtifact: {
      session_id: sessionId,
      name,
      language: "java_script",
      node_path: "node",
      source,
    },
  }
}

export function updateWorkflowCodeArtifactRequest(
  sessionId: string,
  name: string,
  source: string,
) {
  return {
    UpdateWorkflowCodeArtifact: {
      session_id: sessionId,
      name,
      language: "java_script",
      node_path: "node",
      source,
    },
  }
}

export function getWorkflowCodeArtifactRequest(sessionId: string, name: string) {
  return { GetWorkflowCodeArtifact: { session_id: sessionId, name } }
}

export function resolveWorkflowRequest(sessionId: string, workflowRef: string) {
  return {
    ResolveWorkflow: {
      session_id: sessionId,
      workflow_ref: workflowRef,
    },
  }
}

export function bindWorkflowCodeSourceRequest(
  sessionId: string,
  workflowRef: string,
  artifactName: string,
  origin: "authored" | "generated",
  expectedWorkflowRevision: number,
) {
  return {
    BindWorkflowCodeSource: {
      session_id: sessionId,
      workflow_ref: workflowRef,
      artifact_name: artifactName,
      origin,
      expected_workflow_revision: expectedWorkflowRevision,
    },
  }
}

export function rebuildWorkflowCodeSourceRequest(
  sessionId: string,
  workflowRef: string,
  expectedWorkflowRevision: number,
  confirm = false,
) {
  return {
    RebuildWorkflowCodeSource: {
      session_id: sessionId,
      workflow_ref: workflowRef,
      expected_workflow_revision: expectedWorkflowRevision,
      confirm,
    },
  }
}

export function updateWorkflowCodeSourceFromWorkflowRequest(
  sessionId: string,
  workflowRef: string,
  expectedWorkflowRevision: number,
  expectedGeneratedSourceSha256?: string,
) {
  return {
    UpdateWorkflowCodeSourceFromWorkflow: {
      session_id: sessionId,
      workflow_ref: workflowRef,
      expected_workflow_revision: expectedWorkflowRevision,
      ...(expectedGeneratedSourceSha256
        ? { expected_generated_source_sha256: expectedGeneratedSourceSha256 }
        : {}),
      confirm: Boolean(expectedGeneratedSourceSha256),
    },
  }
}

export type WorkflowDesignPoint = {
  readonly x: number
  readonly y: number
}

export type WorkflowDesignWorkflow = {
  readonly id: string
  readonly alias?: string | null
  readonly prompt?: string | null
  readonly flush_agent_context_before_run?: boolean | null
  readonly max_concurrent?: number | null
  readonly run_output_schema_ref?: string | null
  readonly schemas?: readonly WorkflowSchemaDefinition[]
}

export type WorkflowDesignWorkflowPatch = {
  readonly alias?: string | null
  readonly prompt?: string | null
  readonly flush_agent_context_before_run?: boolean | null
  readonly max_concurrent?: number | null
  readonly run_output_schema_ref?: string | null
}

export type WorkflowSchemaDefinition = {
  readonly id: string
  readonly alias?: string | null
  readonly description?: string | null
  readonly schema: unknown
}

export type WorkflowDesignSchemaPatch = {
  readonly alias?: string | null
  readonly description?: string | null
  readonly schema?: unknown
}

export type WorkflowDesignNode = {
  readonly id: string
  readonly agent_id: string
  readonly label?: string | null
  readonly instructions?: string | null
  readonly can_complete_workflow_run?: boolean | null
  readonly can_emit_intermediate_run_output?: boolean | null
  readonly wait_for_all_inputs?: boolean | null
  readonly intermediate_output_schema_ref?: string | null
  readonly max_turns?: number | null
}

export type WorkflowDesignNodePatch = {
  readonly label?: string | null
  readonly instructions?: string | null
  readonly can_complete_workflow_run?: boolean | null
  readonly can_emit_intermediate_run_output?: boolean | null
  readonly wait_for_all_inputs?: boolean | null
  readonly intermediate_output_schema_ref?: string | null
  readonly max_turns?: number | null
}

export type WorkflowDesignEdge = {
  readonly id: string
  readonly from_node_id: string
  readonly to_node_id: string
  readonly source_side?: "top" | "right" | "bottom" | "left" | null
  readonly target_side?: "top" | "right" | "bottom" | "left" | null
  readonly handoff_schema_ref?: string | null
  readonly validation_policy?: "warn" | "halt" | null
}

export type WorkflowDesignEdgePatch = {
  readonly handoff_schema_ref?: string | null
  readonly validation_policy?: "warn" | "halt" | null
}

export type WorkflowDesignEndpoint = {
  readonly id: string
  readonly alias?: string | null
  readonly entry_node_id: string
  readonly max_instances?: number | null
}

export type WorkflowDesignEndpointPatch = {
  readonly alias?: string | null
  readonly entry_node_id?: string | null
  readonly max_instances?: number | null
}

export type WorkflowDesignOp =
  | { readonly kind: "workflow_create"; readonly workflow: WorkflowDesignWorkflow }
  | { readonly kind: "workflow_update"; readonly workflow_id: string; readonly patch: WorkflowDesignWorkflowPatch }
  | { readonly kind: "workflow_remove"; readonly workflow_id: string }
  | { readonly kind: "schema_add"; readonly workflow_id: string; readonly schema: WorkflowSchemaDefinition }
  | { readonly kind: "schema_update"; readonly workflow_id: string; readonly schema_id: string; readonly patch: WorkflowDesignSchemaPatch }
  | { readonly kind: "schema_remove"; readonly workflow_id: string; readonly schema_id: string }
  | { readonly kind: "node_add"; readonly workflow_id: string; readonly node: WorkflowDesignNode; readonly position?: WorkflowDesignPoint | null }
  | { readonly kind: "node_update"; readonly workflow_id: string; readonly node_id: string; readonly patch: WorkflowDesignNodePatch }
  | { readonly kind: "node_move"; readonly workflow_id: string; readonly node_id: string; readonly position: WorkflowDesignPoint }
  | { readonly kind: "node_remove"; readonly workflow_id: string; readonly node_id: string }
  | { readonly kind: "edge_add"; readonly workflow_id: string; readonly edge: WorkflowDesignEdge }
  | { readonly kind: "edge_update"; readonly workflow_id: string; readonly edge_id: string; readonly patch: WorkflowDesignEdgePatch }
  | { readonly kind: "edge_remove"; readonly workflow_id: string; readonly edge_id: string }
  | { readonly kind: "endpoint_add"; readonly workflow_id: string; readonly endpoint: WorkflowDesignEndpoint; readonly position?: WorkflowDesignPoint | null }
  | { readonly kind: "endpoint_update"; readonly workflow_id: string; readonly endpoint_id: string; readonly patch: WorkflowDesignEndpointPatch }
  | { readonly kind: "endpoint_move"; readonly workflow_id: string; readonly endpoint_id: string; readonly position: WorkflowDesignPoint }
  | { readonly kind: "endpoint_remove"; readonly endpoint_id: string; readonly workflow_id: string }

export type WorkflowDesignOpForwarded = {
  readonly session_id: string
  readonly origin_client_id: string
  readonly op_id: string
  readonly kernel_sequence: number
  readonly op: WorkflowDesignOp
}

/** `CreateAgentWorkflow` (Freeform Trigger/Deploy) needs kernel protocol 352. */
export const agentWorkflowMinimumProtocolVersion = 352

export function kernelSupportsAgentWorkflows(protocolVersion: number | null | undefined): boolean {
  return typeof protocolVersion === "number" && protocolVersion >= agentWorkflowMinimumProtocolVersion
}

/** A visible one-node workflow for one of the caller's agents (protocol 352). */
export function createAgentWorkflowRequest(
  sessionId: string,
  agentId: string,
  reason: "trigger" | "deploy",
) {
  return {
    CreateAgentWorkflow: { session_id: sessionId, agent_id: agentId, reason, surface: "web", alias: null },
  }
}

export function applyWorkflowDesignOpRequest(
  sessionId: string,
  originClientId: string,
  opId: string,
  op: WorkflowDesignOp,
) {
  return {
    ApplyWorkflowDesignOp: {
      session_id: sessionId,
      origin_client_id: originClientId,
      op_id: opId,
      op,
    },
  }
}

export function updateWorkflowCanvasLayoutRequest(
  sessionId: string,
  workflowRef: string,
  patches: readonly WorkflowCanvasLayoutPatch[],
  baseLayoutRevision?: number | null,
) {
  return {
    UpdateWorkflowCanvasLayout: {
      session_id: sessionId,
      workflow_ref: workflowRef,
      base_layout_revision: baseLayoutRevision ?? null,
      patches,
    },
  }
}

export function invokeWorkflowEndpointRequest(
  sessionId: string,
  workflowRef: string,
  endpointRef: string,
  prompt?: string | null,
  queueRef?: string | null,
) {
  return {
    InvokeWorkflowEndpoint: {
      session_id: sessionId,
      workflow_ref: workflowRef,
      endpoint_ref: endpointRef,
      prompt: prompt?.trim() || null,
      queue_ref: queueRef?.trim() || null,
    },
  }
}

export type WorkflowScheduleTrigger =
  | { readonly kind: "interval"; readonly every_seconds: number }
  | { readonly kind: "cron"; readonly expression: string; readonly timezone: string }

export type WorkflowScheduleOverlapPolicy = "skip" | "queue"

export function createWorkflowScheduleRequest(
  sessionId: string,
  workflowRef: string,
  endpointRef: string,
  trigger: WorkflowScheduleTrigger,
  invocationPrompt: string,
  overlapPolicy: WorkflowScheduleOverlapPolicy,
  maxRuns?: number | null,
  queueRef?: string | null,
) {
  return {
    CreateWorkflowSchedule: {
      session_id: sessionId,
      workflow_ref: workflowRef,
      endpoint_ref: endpointRef,
      queue_ref: queueRef?.trim() || null,
      trigger,
      invocation_prompt: invocationPrompt,
      overlap_policy: overlapPolicy,
      max_runs_configured: maxRuns !== undefined,
      max_runs: maxRuns ?? null,
    },
  }
}

export function listWorkflowSchedulesRequest(sessionId: string, workflowRef?: string | null) {
  return {
    ListWorkflowSchedules: {
      session_id: sessionId,
      workflow_ref: workflowRef?.trim() || null,
    },
  }
}

export function listWorkflowRunsRequest(
  sessionId: string,
  workflowRef?: string | null,
  page: { readonly cursor?: string | null; readonly limit?: number | null } = {},
) {
  return {
    ListWorkflowRuns: {
      session_id: sessionId,
      workflow_ref: workflowRef?.trim() || null,
      ...(page.cursor ? { cursor: page.cursor } : {}),
      ...(page.limit == null ? {} : { limit: page.limit }),
    },
  }
}

export function setWorkflowScheduleEnabledRequest(
  sessionId: string,
  scheduleRef: string,
  enabled: boolean,
) {
  return {
    SetWorkflowScheduleEnabled: {
      session_id: sessionId,
      schedule_ref: scheduleRef,
      enabled,
    },
  }
}

export function removeWorkflowScheduleRequest(sessionId: string, scheduleRef: string) {
  return {
    RemoveWorkflowSchedule: {
      session_id: sessionId,
      schedule_ref: scheduleRef,
    },
  }
}

export function previewWorkflowScheduleRequest(
  trigger: WorkflowScheduleTrigger,
  afterMs?: number | null,
  count?: number | null,
) {
  return {
    PreviewWorkflowSchedule: {
      trigger,
      after_ms: afterMs ?? null,
      count: count ?? null,
    },
  }
}

export type CreateWorkflowPublicationOptions = {
  readonly expectedWorkflowRevision?: number | null
  readonly operationKey?: string | null
  readonly alias?: string | null
  readonly queueRef?: string | null
  readonly kind?: "ingress" | "schedule_only" | string | null
  readonly route?: string | null
  readonly methods?: readonly string[]
  readonly transport?: unknown | null
  readonly parser?: unknown | null
  readonly inputSchema?: unknown | null
  readonly traceExposure?: unknown | null
  readonly mode?: string | null
  readonly syncTimeoutMs?: number | null
  readonly pollMs?: number | null
}

export function listWorkflowPublicationsRequest(sessionId: string) {
  return {
    ListWorkflowPublications: {
      session_id: sessionId,
    },
  }
}

export function createWorkflowPublicationRequest(
  sessionId: string,
  workflowRef: string,
  endpointRef: string,
  options: CreateWorkflowPublicationOptions = {},
) {
  const payload: Record<string, unknown> = {
    session_id: sessionId,
    workflow_ref: workflowRef,
    endpoint_ref: endpointRef,
    expected_workflow_revision: options.expectedWorkflowRevision ?? null,
    operation_key: options.operationKey ?? null,
    queue_ref: options.queueRef ?? null,
    alias: options.alias ?? null,
    route: options.route ?? null,
    methods: [...(options.methods ?? [])],
    transport: options.transport ?? null,
    parser: options.parser ?? null,
    input_schema: options.inputSchema ?? null,
    trace_exposure: options.traceExposure ?? null,
    mode: options.mode ?? null,
    sync_timeout_ms: options.syncTimeoutMs ?? null,
    poll_ms: options.pollMs ?? null,
  }
  if (options.kind !== undefined) {
    payload.kind = options.kind
  }
  return {
    CreateWorkflowPublication: payload,
  }
}

export function disableWorkflowPublicationRequest(
  sessionId: string,
  publicationRef: string,
) {
  return {
    DisableWorkflowPublication: {
      session_id: sessionId,
      publication_ref: publicationRef,
    },
  }
}

export function exportWorkflowPublicationPackageRequest(
  sessionId: string,
  publicationRef: string,
  options: {
    readonly kernelUrl?: string | null
    readonly agentApp?: unknown | null
    readonly agentAppAssetsDir?: string | null
  } = {},
) {
  return {
    ExportWorkflowPublicationPackage: {
      session_id: sessionId,
      publication_ref: publicationRef,
      kernel_url: options.kernelUrl ?? null,
      agent_app: options.agentApp ?? null,
      agent_app_assets_dir: options.agentAppAssetsDir ?? null,
    },
  }
}

export type WorkflowPublicationRuntimeControlAction = "start" | "stop" | "restart" | "inspect"

export function controlWorkflowPublicationRuntimeRequest(
  sessionId: string,
  publicationRef: string,
  action: WorkflowPublicationRuntimeControlAction,
  options: {
    readonly host?: string | null
    readonly port?: number | null
    readonly kernelUrl?: string | null
  } = {},
) {
  return {
    ControlWorkflowPublicationRuntime: {
      session_id: sessionId,
      publication_ref: publicationRef,
      action,
      host: options.host ?? null,
      port: options.port ?? null,
      kernel_url: options.kernelUrl ?? null,
    },
  }
}

export function bindWorkflowPublicationDeploymentRequest(
  sessionId: string,
  publicationRef: string,
  input: {
    readonly setupId: string
    readonly operationKey: string
    readonly deploymentId: string
    readonly environmentId: string
    readonly releaseId: string
    readonly packageDigest: string
    readonly desiredRevision: number
    readonly callerClaimsPublicKeyPem: string
  },
) {
  return {
    BindWorkflowPublicationDeployment: {
      session_id: sessionId,
      publication_ref: publicationRef,
      setup_id: input.setupId,
      operation_key: input.operationKey,
      deployment_id: input.deploymentId,
      environment_id: input.environmentId,
      release_id: input.releaseId,
      package_digest: input.packageDigest,
      desired_revision: input.desiredRevision,
      caller_claims_public_key_pem: input.callerClaimsPublicKeyPem,
    },
  }
}

export type WorkflowCodeSourceExportFormat = "inline" | "directory"
export type WorkflowCodeSourceExportAgentMode = "portable_generated" | "existing_agents"

export type WorkflowCodeSourceExportTarget =
  | { readonly kind: "artifact"; readonly name: string }
  | { readonly kind: "workflow"; readonly workflowRef: string }

export type WorkflowCodePackageExportTarget =
  | { readonly kind: "artifact"; readonly name: string }
  | { readonly kind: "workflow"; readonly workflowRef: string }

export function exportWorkflowCodeSourceRequest(
  sessionId: string,
  target: WorkflowCodeSourceExportTarget,
  format: WorkflowCodeSourceExportFormat = "inline",
  agentMode: WorkflowCodeSourceExportAgentMode = "portable_generated",
) {
  return {
    ExportWorkflowCodeSource: {
      session_id: sessionId,
      target: target.kind === "artifact"
        ? { kind: "artifact", name: target.name }
        : { kind: "workflow", workflow_ref: target.workflowRef },
      format,
      agent_mode: agentMode,
    },
  }
}

export function exportWorkflowCodePackageRequest(
  sessionId: string,
  name: string,
  target?: WorkflowCodePackageExportTarget,
  agentMode: WorkflowCodeSourceExportAgentMode = "portable_generated",
) {
  return {
    ExportWorkflowCodePackage: {
      session_id: sessionId,
      name,
      ...(target
        ? {
            target: target.kind === "artifact"
              ? { kind: "artifact", name: target.name }
              : { kind: "workflow", workflow_ref: target.workflowRef },
            agent_mode: agentMode,
          }
        : {}),
    },
  }
}

export type WorkflowRegistryScope = "workspace" | "user"

export type WorkflowRegistryProviderRebinding = {
  readonly node: string
  readonly provider?: string | null
  readonly model?: string | null
  readonly effort?: string | null
  readonly accountProfile?: string | null
}

export type WorkflowRegistryAgentRebinding = {
  readonly node: string
  readonly agentRef: string
}

export function listWorkflowRegistryRequest(sessionId: string) {
  return {
    ListWorkflowRegistry: {
      session_id: sessionId,
    },
  }
}

export function getWorkflowRegistryEntryRequest(sessionId: string, name: string) {
  return {
    GetWorkflowRegistryEntry: {
      session_id: sessionId,
      name,
    },
  }
}

export function addWorkflowRegistryEntryFromWorkflowRequest(
  sessionId: string,
  name: string,
  workflowRef: string,
  scope: WorkflowRegistryScope = "workspace",
  agentMode: WorkflowCodeSourceExportAgentMode = "portable_generated",
) {
  return {
    AddWorkflowRegistryEntryFromWorkflow: {
      session_id: sessionId,
      name,
      workflow_ref: workflowRef,
      scope,
      agent_mode: agentMode,
    },
  }
}

export function deleteWorkflowRegistryEntryRequest(
  sessionId: string,
  name: string,
  scope: WorkflowRegistryScope = "workspace",
) {
  return {
    DeleteWorkflowRegistryEntry: {
      session_id: sessionId,
      name,
      scope,
    },
  }
}

export function loadWorkflowRegistryEntryRequest(
  sessionId: string,
  name: string,
  providerRebindings: readonly WorkflowRegistryProviderRebinding[] = [],
  parameters: Record<string, unknown> = {},
  agentRebindings: readonly WorkflowRegistryAgentRebinding[] = [],
) {
  return {
    LoadWorkflowRegistryEntry: {
      session_id: sessionId,
      name,
      ...(Object.keys(parameters).length > 0 ? { parameters } : {}),
      provider_rebindings: providerRebindings.map(providerRebindingPayload),
      ...(agentRebindings.length > 0 ? { agent_rebindings: agentRebindings.map(agentRebindingPayload) } : {}),
    },
  }
}

export function runWorkflowRegistryEntryRequest(
  sessionId: string,
  name: string,
  endpointRef: string | null,
  prompt: string | null,
  queueRef: string | null = null,
  providerRebindings: readonly WorkflowRegistryProviderRebinding[] = [],
  parameters: Record<string, unknown> = {},
  agentRebindings: readonly WorkflowRegistryAgentRebinding[] = [],
) {
  return {
    RunWorkflowRegistryEntry: {
      session_id: sessionId,
      name,
      ...(Object.keys(parameters).length > 0 ? { parameters } : {}),
      endpoint_ref: endpointRef?.trim() || null,
      prompt: prompt?.trim() || null,
      queue_ref: queueRef?.trim() || null,
      provider_rebindings: providerRebindings.map(providerRebindingPayload),
      ...(agentRebindings.length > 0 ? { agent_rebindings: agentRebindings.map(agentRebindingPayload) } : {}),
    },
  }
}

function providerRebindingPayload(rebinding: WorkflowRegistryProviderRebinding) {
  return {
    node: rebinding.node,
    provider: rebinding.provider ?? null,
    model: rebinding.model ?? null,
    effort: rebinding.effort ?? null,
    account_profile: rebinding.accountProfile ?? null,
  }
}

function agentRebindingPayload(rebinding: WorkflowRegistryAgentRebinding) {
  return {
    node: rebinding.node,
    agent_ref: rebinding.agentRef,
  }
}

export function listWorkflowPromptQueuesRequest(sessionId: string, workflowRef: string) {
  return {
    ListWorkflowPromptQueues: {
      session_id: sessionId,
      workflow_ref: workflowRef,
    },
  }
}

export function createWorkflowPromptQueueRequest(sessionId: string, workflowRef: string, alias: string, priority: number) {
  return {
    CreateWorkflowPromptQueue: {
      session_id: sessionId,
      workflow_ref: workflowRef,
      alias,
      priority,
    },
  }
}

export function updateWorkflowPromptQueueRequest(
  sessionId: string,
  workflowRef: string,
  queueRef: string,
  patch: { readonly alias?: string | null; readonly priority?: number | null; readonly enabled?: boolean | null },
) {
  return {
    UpdateWorkflowPromptQueue: {
      session_id: sessionId,
      workflow_ref: workflowRef,
      queue_ref: queueRef,
      alias: patch.alias === undefined ? null : patch.alias,
      priority: patch.priority === undefined ? null : patch.priority,
      enabled: patch.enabled === undefined ? null : patch.enabled,
    },
  }
}

export function removeWorkflowPromptQueueRequest(sessionId: string, workflowRef: string, queueRef: string) {
  return {
    RemoveWorkflowPromptQueue: {
      session_id: sessionId,
      workflow_ref: workflowRef,
      queue_ref: queueRef,
    },
  }
}

export function listQueuedWorkflowPromptsRequest(sessionId: string) {
  return {
    ListQueuedWorkflowPrompts: {
      session_id: sessionId,
    },
  }
}

export function updateQueuedWorkflowPromptRequest(
  sessionId: string,
  queueItemRef: string,
  patch: { readonly prompt?: string | null; readonly queueRef?: string | null; readonly retryDelivery?: boolean },
) {
  return {
    UpdateQueuedWorkflowPrompt: {
      session_id: sessionId,
      queue_item_ref: queueItemRef,
      prompt: patch.prompt === undefined ? null : patch.prompt,
      queue_ref: patch.queueRef === undefined ? null : patch.queueRef,
      ...(patch.retryDelivery ? { retry_delivery: true } : {}),
    },
  }
}

export function removeQueuedWorkflowPromptRequest(sessionId: string, queueItemRef: string) {
  return {
    RemoveQueuedWorkflowPrompt: {
      session_id: sessionId,
      queue_item_ref: queueItemRef,
    },
  }
}

export function clearWorkflowPromptQueueRequest(sessionId: string, workflowRef: string, queueRef: string) {
  return {
    ClearWorkflowPromptQueue: {
      session_id: sessionId,
      workflow_ref: workflowRef,
      queue_ref: queueRef,
    },
  }
}

export function cancelWorkflowRunRequest(sessionId: string, workflowRunRef: string) {
  return {
    CancelWorkflowRun: {
      session_id: sessionId,
      workflow_run_ref: workflowRunRef,
    },
  }
}

export function pauseWorkflowRunRequest(sessionId: string, workflowRunRef: string) {
  return {
    PauseWorkflowRun: {
      session_id: sessionId,
      workflow_run_ref: workflowRunRef,
    },
  }
}

export function resumeWorkflowRunRequest(sessionId: string, workflowRunRef: string) {
  return {
    ResumeWorkflowRun: {
      session_id: sessionId,
      workflow_run_ref: workflowRunRef,
    },
  }
}

/** The person (or an agent of theirs) takes over a workflow's runs; the kernel fills in the agent's label and refuses a target it cannot reach. */
export function setWorkflowResponsibleRequest(sessionId: string, workflowRef: string, responsible: ResponsibleTarget) {
  return { SetWorkflowResponsible: { session_id: sessionId, workflow_ref: workflowRef, responsible } }
}

/** Opening a run that needed someone settles it: the kernel stops asking for it. */
export function clearWorkflowRunAttentionRequest(sessionId: string, runRef: string) {
  return { ClearWorkflowRunAttention: { session_id: sessionId, run_ref: runRef } }
}
