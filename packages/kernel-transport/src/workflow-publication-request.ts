// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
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
