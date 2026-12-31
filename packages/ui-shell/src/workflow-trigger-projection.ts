// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { publicationOpenUrl, publicationRuntimeError, publicationStatus, publicationViewerUrl } from "@chariox/terminal-domain/workflows"
import type {
  RuntimeSessionSummary,
  RuntimeWorkflowEndpointSummary,
  RuntimeWorkflowPublicationOutputSummary,
  RuntimeWorkflowPublicationSummary,
  RuntimeWorkflowRunSummary,
  RuntimeWorkflowScheduleSummary,
  RuntimeWorkflowSummary,
} from "@chariox/kernel-transport/runtime-types"
import { workflowSchedulesForSession } from "./react/workflows/workflowScheduleProjection.js"


type WorkflowTriggerItem = {
  readonly session: RuntimeSessionSummary
  readonly workflow: RuntimeWorkflowSummary | null
  readonly endpoint: RuntimeWorkflowEndpointSummary | null
  readonly publication: RuntimeWorkflowPublicationSummary
  readonly schedules: readonly RuntimeWorkflowScheduleSummary[]
  readonly latestRun: RuntimeWorkflowRunSummary | null
  readonly recentRuns: readonly RuntimeWorkflowRunSummary[]
}

type WorkflowTriggerTraceEvent = {
  readonly id: string
  readonly kind: "user" | "intermediate" | "final" | "summary" | "assistant" | "thinking" | "tool"
  readonly label: string
  readonly detail: string
  readonly nodeId?: string | null
  readonly atMs?: number | null
  readonly tone?: "ready" | "error" | "idle"
}



export function workflowTriggerItems(sessions: readonly RuntimeSessionSummary[]): readonly WorkflowTriggerItem[] {
  const items: WorkflowTriggerItem[] = []
  for (const session of sessions) {
    const publications = session.workflow_publications ?? []
    if (publications.length === 0) continue

    const workflowsById = new Map<string, { readonly workflow: RuntimeWorkflowSummary; readonly endpoints: Map<string, RuntimeWorkflowEndpointSummary> | null }>()
    for (const workflow of session.workflows ?? []) {
      const workflowId = workflow.id
      if (!workflowsById.has(workflowId)) {
        let endpoints: Map<string, RuntimeWorkflowEndpointSummary> | null = null
        if (workflow.endpoints?.length) {
          endpoints = new Map()
          for (const endpoint of workflow.endpoints) {
            if (!endpoints.has(endpoint.id)) endpoints.set(endpoint.id, endpoint)
          }
        }
        workflowsById.set(workflowId, { workflow, endpoints })
      }
    }

    const runsByPublication = new Map<string, RuntimeWorkflowRunSummary[]>()
    for (const run of session.workflow_runs ?? []) {
      const pubId = run.publication_invocation?.publication_id
      if (!pubId) continue
      const bucket = runsByPublication.get(pubId)
      if (bucket) bucket.push(run)
      else runsByPublication.set(pubId, [run])
    }
    for (const bucket of runsByPublication.values()) {
      bucket.sort((left, right) => workflowRunSortTime(right) - workflowRunSortTime(left))
    }

    let schedulesByWorkflowEndpoint: Map<string, Map<string, RuntimeWorkflowScheduleSummary[]>> | null = null
    let queuesByWorkflowRef: Map<string, Map<string, { readonly id: string; readonly alias?: string | null }>> | null = null
    const sessionSchedulesFor = (workflowId: string, endpointId: string, queueRef: string): readonly RuntimeWorkflowScheduleSummary[] => {
      if (schedulesByWorkflowEndpoint === null) {
        schedulesByWorkflowEndpoint = new Map()
        for (const schedule of workflowSchedulesForSession(session)) {
          if (!schedule.workflow_id || !schedule.endpoint_id) continue
          let byEndpoint = schedulesByWorkflowEndpoint.get(schedule.workflow_id)
          if (!byEndpoint) schedulesByWorkflowEndpoint.set(schedule.workflow_id, byEndpoint = new Map())
          const bucket = byEndpoint.get(schedule.endpoint_id)
          if (bucket) bucket.push(schedule)
          else byEndpoint.set(schedule.endpoint_id, [schedule])
        }
        for (const byEndpoint of schedulesByWorkflowEndpoint.values()) {
          for (const bucket of byEndpoint.values()) {
            bucket.sort((left, right) => (left.next_run_at_ms ?? Number.MAX_SAFE_INTEGER) - (right.next_run_at_ms ?? Number.MAX_SAFE_INTEGER))
          }
        }
      }
      const candidates = schedulesByWorkflowEndpoint.get(workflowId)?.get(endpointId)
      if (!candidates?.length) return []
      if (queuesByWorkflowRef === null) {
        queuesByWorkflowRef = new Map()
        for (const queue of session.workflow_prompt_queues ?? []) {
          if (!queue.workflow_id) continue
          let byRef = queuesByWorkflowRef.get(queue.workflow_id)
          if (!byRef) queuesByWorkflowRef.set(queue.workflow_id, byRef = new Map())
          if (!byRef.has(queue.id)) byRef.set(queue.id, queue)
          const alias = queue.alias?.trim()
          if (alias && !byRef.has(alias)) byRef.set(alias, queue)
        }
      }
      const normalized = queueRef.trim() || "default"
      const queueRefs = new Set<string>([normalized])
      const queue = queuesByWorkflowRef.get(workflowId)?.get(normalized)
      if (queue) {
        queueRefs.add(queue.id)
        const alias = queue.alias?.trim()
        if (alias) queueRefs.add(alias)
      }
      return candidates.filter((schedule) => {
        const qId = schedule.queue_id?.trim()
        const qRef = schedule.queue_ref?.trim()
        if (!qId && !qRef) return queueRefs.has("default")
        return (Boolean(qId) && queueRefs.has(qId!)) || (Boolean(qRef) && queueRefs.has(qRef!))
      })
    }

    for (const publication of publications) {
      const workflowEntry = publication.workflow_id ? workflowsById.get(publication.workflow_id) ?? null : null
      const workflow = workflowEntry?.workflow ?? null
      const embeddedSchedules = publicationSchedules(publication)
      const schedules = embeddedSchedules.length > 0
        ? embeddedSchedules
        : publication.workflow_id?.trim() && publication.endpoint_id?.trim()
          ? sessionSchedulesFor(publication.workflow_id.trim(), publication.endpoint_id.trim(), publication.queue_ref?.trim() || "default")
          : []
      const runs = runsByPublication.get(publication.id) ?? []
      const latestRun = publication.latest_run ?? runs[0] ?? null
      items.push({
        session,
        workflow,
        endpoint: workflowEntry && publication.endpoint_id ? workflowEntry.endpoints?.get(publication.endpoint_id) ?? null : null,
        publication,
        schedules,
        latestRun,
        recentRuns: publication.recent_runs ?? runs,
      })
    }
  }
  return items.sort((left, right) => {
    const leftUpdated = typeof left.publication.updated_at_ms === "number" ? left.publication.updated_at_ms : 0
    const rightUpdated = typeof right.publication.updated_at_ms === "number" ? right.publication.updated_at_ms : 0
    return rightUpdated - leftUpdated
      || left.publication.id.localeCompare(right.publication.id)
      || left.session.id.localeCompare(right.session.id)
  })
}

export function formatPublicationName(publication: RuntimeWorkflowPublicationSummary): string {
  return publication.alias?.trim() || publication.id
}


export function formatEndpointContext(item: WorkflowTriggerItem): string {
  const endpoint = item.endpoint
  if (endpoint?.alias?.trim()) {
    return `${endpoint.id} (${endpoint.alias.trim()})`
  }
  return item.publication.endpoint_id?.trim() || "unknown endpoint"
}

function workflowRunSortTime(run: RuntimeWorkflowRunSummary): number {
  return run.completed_at_ms ?? run.started_at_ms ?? run.created_at_ms ?? 0
}

export function publicationTraceEvents(item: WorkflowTriggerItem): readonly WorkflowTriggerTraceEvent[] {
  const run = item.latestRun
  if (!run) return []
  const events: WorkflowTriggerTraceEvent[] = []
  const seen = new Set<string>()
  const nodeRunsById = new Map((run.node_runs ?? []).map((nodeRun) => [nodeRun.id, nodeRun]))
  const add = (event: WorkflowTriggerTraceEvent): void => {
    if (!event.detail.trim()) return
    const key = JSON.stringify([
      event.kind,
      event.nodeId === undefined ? 0 : event.nodeId === null ? 1 : 2,
      event.nodeId ?? null,
      event.detail,
      event.atMs === undefined ? 0 : event.atMs === null ? 1 : 2,
      event.atMs ?? null,
    ])
    if (seen.has(key)) return
    seen.add(key)
    events.push(event)
  }

  const invocation = unknownRecord(run.publication_invocation)
  const invocationInput = unknownRecord(invocation?.input)
  const invocationPrompt = stringValue(invocationInput?.prompt)
  if (invocationPrompt) {
    const nodeIds = [...new Set((run.node_runs ?? []).map((nodeRun) => nodeRun.node_id).filter(Boolean))]
    for (const nodeId of nodeIds.length ? nodeIds : [null]) {
      add({
        id: `prompt:${run.id}:${nodeId ?? "workflow"}`,
        kind: "user",
        label: "user prompt",
        detail: invocationPrompt,
        nodeId,
        atMs: run.created_at_ms,
        tone: "idle",
      })
    }
  }

  for (const output of run.intermediate_outputs ?? []) {
    const nodeId = output.source_node_run_id
      ? nodeRunsById.get(output.source_node_run_id)?.node_id ?? output.source_node_run_id
      : null
    add({
      id: output.id?.trim() || `intermediate:${events.length}`,
      kind: "intermediate",
      label: "intermediate output",
      detail: formatTraceValue(output.output),
      nodeId,
      atMs: output.timestamp_ms,
      tone: output.valid === false ? "error" : "ready",
    })
  }

  if (run.final_output != null) {
    const finalNodeRunId = run.completed_by_node_run_id ?? run.active_node_run_id
    add({
      id: `final:${run.id}`,
      kind: "final",
      label: "final output",
      detail: formatTraceValue(run.final_output),
      nodeId: (finalNodeRunId ? nodeRunsById.get(finalNodeRunId)?.node_id : null) ?? null,
      atMs: run.completed_at_ms,
      tone: "ready",
    })
  }

  if (publicationRunContainsExposedNodeTraces(item, run.id)) {
    for (const nodeRun of run.node_runs ?? []) {
      const summary = nodeRun.completion?.summary?.trim() || nodeRun.summary?.trim()
      if (summary) {
        add({
          id: `summary:${nodeRun.id}`,
          kind: "summary",
          label: "assistant summary",
          detail: summary,
          nodeId: nodeRun.node_id,
          atMs: nodeRun.completed_at_ms,
          tone: "idle",
        })
      }
      if (nodeRun.completion?.output?.message != null) {
        add({
          id: `assistant:${nodeRun.id}`,
          kind: "assistant",
          label: "assistant output",
          detail: formatTraceValue(nodeRun.completion.output.message),
          nodeId: nodeRun.node_id,
          atMs: nodeRun.completed_at_ms,
          tone: "idle",
        })
      }
      for (const thinking of nodeRun.thinking_traces ?? []) {
        add({
          id: thinking.id?.trim() || `thinking:${nodeRun.id}:${events.length}`,
          kind: "thinking",
          label: "thinking trace",
          detail: thinking.message?.trim() ?? "",
          nodeId: nodeRun.node_id,
          atMs: thinking.timestamp_ms,
          tone: "idle",
        })
      }
      for (const tool of nodeRun.turn_envelope?.runtime_tool_calls ?? []) {
        const toolName = tool.tool_name?.trim() || "tool"
        add({
          id: `tool:${nodeRun.id}:${tool.timestamp_ms ?? events.length}`,
          kind: "tool",
          label: "tool use",
          detail: tool.ok === false && tool.error?.trim() ? `${toolName}: ${tool.error.trim()}` : toolName,
          nodeId: nodeRun.node_id,
          atMs: tool.timestamp_ms,
          tone: tool.ok === false ? "error" : "ready",
        })
      }
    }
    for (const [index, message] of (run.messages ?? []).entries()) {
      const record = unknownRecord(message)
      if (!record) continue
      const sourceRunId = stringValue(record.source_node_run_id)
      const detail = stringValue(record.summary) || stringValue(record.handoff_payload)
      const userPrompt = stringValue(record.message_type) === "user_prompt"
        || (Boolean(invocationPrompt) && detail === invocationPrompt)
      add({
        id: stringValue(record.id) || `message:${run.id}:${index}`,
        kind: userPrompt ? "user" : "assistant",
        label: userPrompt ? "user prompt" : "assistant message",
        detail,
        nodeId: sourceRunId ? nodeRunsById.get(sourceRunId)?.node_id ?? sourceRunId : null,
        atMs: numberValue(record.created_at_ms),
        tone: "idle",
      })
    }
  }

  const latestOutput = item.publication.latest_output
  if (latestOutput) {
    add({
      id: `latest:${item.publication.id}`,
      kind: latestOutput.kind === "partial" ? "intermediate" : "final",
      label: latestOutput.kind === "partial" ? "intermediate output" : "final output",
      detail: formatPublicationOutput(latestOutput),
      atMs: run.completed_at_ms,
      tone: "ready",
    })
  }

  return events.sort((left, right) => {
    const kindDifference = traceKindOrder(left.kind) - traceKindOrder(right.kind)
    if (kindDifference !== 0 && (left.kind === "user" || right.kind === "user" || left.kind === "summary" || right.kind === "summary")) {
      return kindDifference
    }
    const timeDifference = (left.atMs ?? Number.MAX_SAFE_INTEGER) - (right.atMs ?? Number.MAX_SAFE_INTEGER)
    if (timeDifference !== 0) return timeDifference
    return kindDifference
  })
}

function traceKindOrder(kind: WorkflowTriggerTraceEvent["kind"]): number {
  if (kind === "user") return 0
  if (kind === "summary") return 2
  return 1
}

function publicationRunContainsExposedNodeTraces(item: WorkflowTriggerItem, runId: string): boolean {
  return item.publication.latest_run?.id === runId
    || (item.publication.recent_runs ?? []).some((run) => run.id === runId)
}

function formatTraceValue(value: unknown): string {
  const record = unknownRecord(value)
  return formatUnknownValue(record && "message" in record ? record.message : value)
}

function unknownRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? value as Record<string, unknown>
    : null
}

function stringValue(value: unknown): string {
  return typeof value === "string" ? value.trim() : ""
}

function numberValue(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null
}

function formatPublicationOutput(output: RuntimeWorkflowPublicationOutputSummary | null | undefined): string {
  if (!output) return ""
  const message = formatUnknownValue(output.message)
  const artifactCount = output.artifacts?.length ?? 0
  return `${message || "output"}${artifactCount ? ` · ${artifactCount} artifacts` : ""}`
}


function formatUnknownValue(value: unknown): string {
  if (value == null) return ""
  if (typeof value === "string") return value
  try {
    return JSON.stringify(value)
  } catch {
    return String(value)
  }
}






function publicationSchedules(publication: RuntimeWorkflowPublicationSummary): readonly RuntimeWorkflowScheduleSummary[] {
  const byId = new Map<string, RuntimeWorkflowScheduleSummary>()
  const anonymous: RuntimeWorkflowScheduleSummary[] = []
  for (const schedule of [...(publication.schedules ?? []), ...(publication.watchdogs ?? [])]) {
    const id = schedule.id?.trim()
    if (id) {
      byId.set(id, schedule)
    } else {
      anonymous.push(schedule)
    }
  }
  return [...byId.values(), ...anonymous]
    .sort((left, right) => (left.next_run_at_ms ?? Number.MAX_SAFE_INTEGER) - (right.next_run_at_ms ?? Number.MAX_SAFE_INTEGER))
}




export { publicationOpenUrl, publicationRuntimeError, publicationStatus, publicationViewerUrl }
