// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { formatWorkflowConsolePayload } from "@chariox/terminal-domain/workflows"
import { projectTerminalOutputRecord } from "./terminal/output-records.js"
import {
  mergeTerminalOutputEntry,
} from "./terminal/output-entry-state.js"
import {
  normalizeTerminalRuntimeInteraction,
} from "./terminal/runtime-interactions.js"
import {
  createTerminalRuntimeState,
} from "./terminal/runtime-state.js"
import {
  readNumberField,
  readRecordField,
  readStringField,
} from "./terminal/kernel-response-parsing.js"
import type {
  TerminalAgentHistoryState,
  TerminalOutputEntry,
  TerminalQueuedPrompt,
  TerminalRuntimeState,
  TerminalTurnState,
} from "./terminal/runtime-state.js"
import type {
  RuntimeAgentSummary,
  RuntimeSessionSummary,
  RuntimeWorkflowNodeRunSummary,
  RuntimeWorkflowRunSummary,
  RuntimeWorkflowSummary,
  KernelSliceRecord,
} from "@chariox/kernel-transport/runtime-types"
import {
  activityToTerminalStatus,
  deriveTerminalAgentActivity,
} from "./terminal-agent-activity.js"
import {
  terminalAgentTranscriptProjection,
  terminalAgentIdPlacementUnavailable,
  terminalToneForStatus,
} from "./terminal/freeform-agent-projection.js"
import type { WorkflowKernelLogEntry } from "./workflow-kernel-log.js"
import {
  isTerminalWorkflowRunStatus,
  normalizedWorkflowEdges,
  normalizedWorkflowEndpoints,
  normalizedWorkflowNodes,
  resolveDisplayWorkflowRun,
  workflowNodeRuns,
  workflowRuns,
} from "./react/workflows/workflow-model.js"

type WorkflowConsoleLogEntry = WorkflowKernelLogEntry & {
  readonly modelTrace: boolean
}

type WorkflowModelTrace = {
  readonly key: string
  readonly nodeId: string
  readonly agent: RuntimeAgentSummary | null
  readonly nodeRun: RuntimeWorkflowNodeRunSummary | null
  readonly nodeLabel: string
  readonly logs: readonly WorkflowConsoleLogEntry[]
  readonly entries: readonly TerminalOutputEntry[]
  readonly turns: ReadonlyMap<string, TerminalTurnState>
  readonly queuedPrompts: readonly TerminalQueuedPrompt[]
  readonly runtimeState: TerminalRuntimeState | null
  readonly status: string
  readonly tone: "working" | "idle" | "error"
  readonly emptyMessage: string
  readonly history: TerminalAgentHistoryState | null
}

type WorkflowConsoleProjection = {
  readonly logs: readonly WorkflowConsoleLogEntry[]
  readonly finalOutput: WorkflowConsoleLogEntry | null
  readonly selectedTrace: WorkflowModelTrace | null
  readonly selectedTraceHint: string
}

/** The trigger classes Freeform Trigger offers. */
type WorkflowTriggerKind = "human_http" | "schedule" | "event_based"

/** What the person selected on the workflow, which the console shows the trace of. */
type WorkflowSelectedElement =
  | { readonly type: "workflow"; readonly workflowId: string }
  | { readonly type: "node"; readonly workflowId: string; readonly nodeId: string }
  | { readonly type: "node_extensions"; readonly workflowId: string; readonly nodeId: string }
  | { readonly type: "edge"; readonly workflowId: string; readonly edgeId: string }
  | {
    readonly type: "endpoint"
    readonly workflowId: string
    readonly endpointId: string
    /** Set by Freeform Trigger: the trigger setup the inspector opens at. */
    readonly trigger?: WorkflowTriggerKind
  }
  | { readonly type: "exit"; readonly workflowId: string; readonly nodeId: string }

export function workflowConsoleProjection(
  session: RuntimeSessionSummary,
  workflow: RuntimeWorkflowSummary,
  kernelLogs: readonly WorkflowKernelLogEntry[],
  selectedElement: WorkflowSelectedElement | null = null,
  options: {
    readonly terminalRuntimeState?: TerminalRuntimeState | null
    readonly slices?: readonly KernelSliceRecord[]
    readonly runtimeInstanceId?: string | null
  } = {},
): WorkflowConsoleProjection {
  const selectedRuntimeRuns = options.runtimeInstanceId
    ? workflowRuns(session).filter((run) => (
        run.workflow_id === workflow.id && run.runtime_instance_id === options.runtimeInstanceId
      ))
    : []
  const scopedSession = options.runtimeInstanceId
    ? {
        ...session,
        workflow_runs: workflowRuns(session).filter((run) => (
          run.workflow_id !== workflow.id || run.runtime_instance_id === options.runtimeInstanceId
        )),
      }
    : session
  const logs = workflowConsoleLogs(
    scopedSession,
    workflow,
    options.runtimeInstanceId
      ? workflowKernelLogsForRuntimeInstance(kernelLogs, selectedRuntimeRuns, options.runtimeInstanceId)
      : kernelLogs,
  )
  return {
    logs,
    finalOutput: workflowFinalOutputEntry(scopedSession, workflow),
    selectedTrace: selectedModelTrace(
      scopedSession,
      workflow,
      logs,
      selectedElement,
      options.terminalRuntimeState ?? null,
      options.slices ?? [],
    ),
    selectedTraceHint: selectedTraceHint(workflow, selectedElement),
  }
}

function workflowKernelLogsForRuntimeInstance(
  kernelLogs: readonly WorkflowKernelLogEntry[],
  runs: readonly RuntimeWorkflowRunSummary[],
  runtimeInstanceId: string,
): readonly WorkflowKernelLogEntry[] {
  const workflowRunIds = new Set(runs.map((run) => run.id))
  const agentIds = new Set(runs.flatMap((run) => [
    ...Object.values(run.runtime_agent_ids_by_node ?? {}),
    ...workflowNodeRuns(run).flatMap((nodeRun) => nodeRun.agent_id ? [nodeRun.agent_id] : []),
  ]))
  const providerRunIds = new Set(runs.flatMap((run) => workflowNodeRuns(run).flatMap((nodeRun) => [
    nodeRun.id,
    nodeRun.provider_run_id,
    nodeRun.turn?.provider_run_id,
    nodeRun.turn_envelope?.provider_run_id,
  ].flatMap((providerRunId) => providerRunId ? [providerRunId] : []))))

  return kernelLogs.filter((entry) => {
    if (entry.event === "session_unavailable" || entry.event === "replay_gap") {
      return true
    }
    if (entry.runtimeInstanceId) {
      return entry.runtimeInstanceId === runtimeInstanceId
    }
    if (entry.workflowRunId) {
      return workflowRunIds.has(entry.workflowRunId)
    }
    if (entry.agentId) {
      return agentIds.has(entry.agentId)
    }
    if (entry.providerRunId) {
      return providerRunIds.has(entry.providerRunId)
    }
    const payload = readRecordField({ payload: entry.payload }, "payload")
    const payloadRun = readRecordField(payload, "workflow_run")
    const payloadRuntimeInstanceId = readStringField(payloadRun, "runtime_instance_id")
      ?? readStringField(payload, "runtime_instance_id")
    if (payloadRuntimeInstanceId) {
      return payloadRuntimeInstanceId === runtimeInstanceId
    }
    const payloadWorkflowRunId = readStringField(payloadRun, "id")
      ?? readStringField(payload, "workflow_run_id")
    if (payloadWorkflowRunId) {
      return workflowRunIds.has(payloadWorkflowRunId)
    }
    const payloadAgentId = readStringField(payload, "agent_id")
    if (payloadAgentId) {
      return agentIds.has(payloadAgentId)
    }
    const payloadProviderRunId = readStringField(payload, "provider_run_id")
    return Boolean(payloadProviderRunId && providerRunIds.has(payloadProviderRunId))
  })
}

const compareConsoleLog = (left: WorkflowKernelLogEntry, right: WorkflowKernelLogEntry): number =>
  left.atMs - right.atMs || left.id.localeCompare(right.id)

function insertConsoleLogSorted(list: WorkflowConsoleLogEntry[], item: WorkflowConsoleLogEntry): void {
  const index = list.findIndex((existing) => compareConsoleLog(existing, item) >= 0)
  if (index === -1) {
    list.push(item)
  } else {
    list.splice(index, 0, item)
  }
}

function workflowConsoleLogs(
  session: RuntimeSessionSummary,
  workflow: RuntimeWorkflowSummary,
  kernelLogs: readonly WorkflowKernelLogEntry[],
): readonly WorkflowConsoleLogEntry[] {
  const projected = workflowRunLogEntries(session, workflow)
  const merged: WorkflowKernelLogEntry[] = []
  for (const entry of kernelLogs) {
    if (entry.event !== "final_output" && isRuntimeConsoleKernelLog(entry)) {
      merged.push(entry)
    }
  }
  for (const entry of projected) {
    if (entry.event !== "final_output") {
      merged.push(entry)
    }
  }
  merged.sort(compareConsoleLog)
  return merged.map((entry) => ({
    ...entry,
    modelTrace: Boolean(entry.agentId || entry.providerRunId || entry.event === "terminal_output"),
  }))
}

function workflowRunLogEntries(
  session: RuntimeSessionSummary,
  workflow: RuntimeWorkflowSummary,
): readonly WorkflowKernelLogEntry[] {
  const displayRun = resolveDisplayWorkflowRun(workflow.id, workflowRuns(session))
  if (!displayRun) {
    return []
  }
  const entries: WorkflowKernelLogEntry[] = []
  const baseAt = typeof displayRun.created_at_ms === "number" ? displayRun.created_at_ms : Date.now()
  if (displayRun.invocation_prompt?.trim()) {
    entries.push(workflowRunEntry(displayRun.id, "invocation_prompt", "input", displayRun.invocation_prompt, session.id, baseAt, displayRun.invocation_prompt))
  }
  for (const [index, message] of ((displayRun.messages ?? []) as unknown[]).entries()) {
    entries.push(workflowRunEntry(displayRun.id, `message-${index}`, "run message", summarizePayload(message), session.id, baseAt + index + 1, message))
  }
  const failures = (displayRun.failure_events ?? []) as unknown[]
  let nodeRunsById: Map<string, RuntimeWorkflowNodeRunSummary> | null = null
  if (failures.length > 0) {
    nodeRunsById = new Map()
    for (const nodeRun of workflowNodeRuns(displayRun)) {
      const id = nodeRun.id
      if (!nodeRunsById.has(id)) {
        nodeRunsById.set(id, nodeRun)
      }
    }
  }
  for (const [index, failure] of failures.entries()) {
    const sourceNodeRunId = readStringField(failure as Record<string, unknown>, "source_node_run_id")
    const sourceNodeRun = sourceNodeRunId ? nodeRunsById?.get(sourceNodeRunId) ?? null : null
    const atMs = readNumberField(failure as Record<string, unknown>, "timestamp_ms")
      ?? sourceNodeRun?.completed_at_ms
      ?? baseAt + index + 200
    entries.push({
      ...workflowRunEntry(displayRun.id, `failure-${index}`, "failure", summarizePayload(failure), session.id, atMs, failure),
      agentId: sourceNodeRun?.agent_id ?? null,
      providerRunId: sourceNodeRun ? sourceNodeRunId : null,
    })
  }
  return entries
}

function workflowFinalOutputEntry(
  session: RuntimeSessionSummary,
  workflow: RuntimeWorkflowSummary,
): WorkflowConsoleLogEntry | null {
  const displayRun = resolveDisplayWorkflowRun(workflow.id, workflowRuns(session))
  if (!displayRun || displayRun.final_output === null || displayRun.final_output === undefined) {
    return null
  }
  const atMs = typeof displayRun.completed_at_ms === "number"
    ? displayRun.completed_at_ms
    : typeof displayRun.created_at_ms === "number" ? displayRun.created_at_ms : Date.now()
  return {
    ...workflowRunEntry(displayRun.id, "final_output", "final output", summarizePayload(displayRun.final_output), session.id, atMs, displayRun.final_output),
    modelTrace: false,
  }
}

function workflowRunEntry(
  runId: string,
  key: string,
  label: string,
  detail: string,
  sessionId: string,
  atMs: number,
  payload: unknown,
): WorkflowKernelLogEntry {
  return {
    id: `workflow-run:${runId}:${key}`,
    atMs,
    source: "workflow_run",
    event: key,
    label,
    detail,
    sessionId,
    agentId: null,
    providerRunId: null,
    workflowRunId: runId,
    payload,
  }
}

function selectedModelTrace(
  session: RuntimeSessionSummary,
  workflow: RuntimeWorkflowSummary,
  logs: readonly WorkflowConsoleLogEntry[],
  selectedElement: WorkflowSelectedElement | null,
  terminalRuntimeState: TerminalRuntimeState | null,
  slices: readonly KernelSliceRecord[],
): WorkflowModelTrace | null {
  const targetNode = selectedTraceNode(workflow, selectedElement)
  if (!targetNode?.agent_id) {
    return null
  }
  const traceRun = selectedTraceWorkflowRun(session, workflow.id, targetNode.id, targetNode.agent_id)
  const run = traceRun.run
  const nodeRun = traceRun.nodeRun
  const runtimeAgentId = nodeRun?.agent_id?.trim()
    || run?.runtime_agent_ids_by_node?.[targetNode.id]?.trim()
    || targetNode.agent_id
  let agent: RuntimeAgentSummary | null = null
  for (const candidate of session.agents ?? []) {
    if (candidate.meta_mode) {
      continue
    }
    if (candidate.id === runtimeAgentId) {
      agent = candidate
      break
    }
    if (!agent && candidate.id === targetNode.agent_id) {
      agent = candidate
    }
  }
  const nodeLabel = targetNode.public_label?.trim() || agent?.alias?.trim() || targetNode.id
  const selectedProviderRunIds = selectedTraceProviderRunIds(session, runtimeAgentId, nodeRun)
  const nodePromptLog = nodeRun
    ? workflowNodeRunRenderedPromptEntry(session.id, run?.id ?? workflow.id, nodeRun, targetNode.agent_id)
    : null
  const nodeSummaryLog = nodeRun
    ? workflowNodeRunSummaryEntry(session.id, run?.id ?? workflow.id, nodeRun, targetNode.agent_id)
    : null
  // `logs` is already sorted by `compareConsoleLog`; filter preserves order and at most two synthetic entries are inserted in O(N).
  const traceLogs = logs.filter((entry) => {
    if (runtimeAgentId && entry.agentId === runtimeAgentId) {
      return true
    }
    return Boolean(entry.providerRunId && selectedProviderRunIds.has(entry.providerRunId))
  })
  if (nodeSummaryLog) {
    insertConsoleLogSorted(traceLogs, nodeSummaryLog)
  }
  if (nodePromptLog) {
    insertConsoleLogSorted(traceLogs, nodePromptLog)
  }
  const unavailable = terminalAgentIdPlacementUnavailable(runtimeAgentId, slices)
  const runtimeTrace = runtimeAgentId
    ? terminalAgentTranscriptProjection(terminalRuntimeState, runtimeAgentId, { unavailable })
    : null
  const historyState = runtimeAgentId
    ? terminalRuntimeState?.historyByAgentId.get(runtimeAgentId) ?? null
    : null
  const interactionRuntimeState = runtimeAgentId
    ? activeInteractionRuntimeState(runtimeAgentId, session, terminalRuntimeState)
    : null
  const traceOwnsActiveRun = selectedTraceOwnsActiveRun(run, nodeRun, targetNode.id)
  const fallbackStatus = selectedTraceStatus(session, runtimeAgentId, agent, run, nodeRun, targetNode.id)
  const status = unavailable
    ? "ERROR"
    : traceOwnsActiveRun
      ? runtimeTrace?.status ?? fallbackStatus
      : fallbackStatus
  const tone = unavailable
    ? "error"
    : traceOwnsActiveRun
      ? runtimeTrace?.tone ?? terminalToneForStatus(fallbackStatus)
      : terminalToneForStatus(fallbackStatus)
  const transcriptStatus = unavailable
    ? "ERROR"
    : nodeRun && !isTerminalWorkflowRunStatus(nodeRun.status)
    ? "WORKING"
    : fallbackStatus
  const fallbackTrace = workflowTraceTranscript(agent?.id ?? runtimeAgentId, traceLogs, transcriptStatus)
  const nodeRunPromptAtMs = nodePromptLog?.atMs ?? nodeRun?.started_at_ms ?? nodeRun?.created_at_ms
  const previousNodeRunCompletedAtMs = nodeRun && run
    ? previousWorkflowNodeRunCompletion(run, nodeRun, runtimeAgentId)
    : null
  const timedFallbackTrace = nodeRun && typeof nodeRunPromptAtMs === "number"
    ? workflowTraceWithNodeRunTiming(
        fallbackTrace,
        agent?.id ?? runtimeAgentId,
        nodeRun,
        nodeRunPromptAtMs,
        nodeSummaryLog?.id ?? null,
        previousNodeRunCompletedAtMs,
      )
    : fallbackTrace
  const lifecycleSource = runtimeTrace ?? timedFallbackTrace
  const lifecycleTranscript = status === "WORKING"
    ? lifecycleSource
    : settledWorkflowTrace(lifecycleSource, nodeRun?.completed_at_ms)
  return {
    key: nodeRun?.id ?? targetNode.id,
    nodeId: targetNode.id,
    agent,
    nodeRun,
    nodeLabel,
    logs: traceLogs,
    ...lifecycleTranscript,
    queuedPrompts: runtimeTrace?.queuedPrompts
      ?? terminalRuntimeState?.queuedPromptsByAgentId.get(runtimeAgentId)
      ?? [],
    runtimeState: runtimeTrace ? interactionRuntimeState ?? terminalRuntimeState : interactionRuntimeState,
    status,
    tone: tone === "ready" ? "idle" : tone,
    emptyMessage: selectedTraceEmptyMessage({
      hasRuntimeTrace: Boolean(runtimeTrace),
      historyState,
      nodeRun,
      status,
    }),
    history: historyState,
  }
}

function settledWorkflowTrace(
  transcript: {
    readonly entries: readonly TerminalOutputEntry[]
    readonly turns: ReadonlyMap<string, TerminalTurnState>
    readonly status?: string
    readonly tone?: "working" | "idle" | "error"
  },
  completedAtMs: number | null | undefined,
): typeof transcript {
  if (![...transcript.turns.values()].some((turn) => turn.completedAtMs === undefined)) {
    return transcript
  }
  return {
    ...transcript,
    turns: new Map([...transcript.turns].map(([turnId, turn]) => {
      if (turn.completedAtMs !== undefined) {
        return [turnId, turn]
      }
      const settledAtMs = Math.max(
        turn.startedAtMs,
        turn.lastEntryAtMs,
        completedAtMs ?? 0,
      )
      return [turnId, {
        ...turn,
        lastEntryAtMs: settledAtMs,
        completedAtMs: settledAtMs,
        expanded: false,
      }]
    })),
  }
}

function previousWorkflowNodeRunCompletion(
  run: NonNullable<ReturnType<typeof resolveDisplayWorkflowRun>>,
  nodeRun: RuntimeWorkflowNodeRunSummary,
  agentId: string,
): number | null {
  const startedAtMs = nodeRun.started_at_ms ?? nodeRun.created_at_ms ?? Number.POSITIVE_INFINITY
  return workflowNodeRuns(run)
    .filter((candidate) => (
      candidate.id !== nodeRun.id
      && candidate.agent_id === agentId
      && typeof candidate.completed_at_ms === "number"
      && candidate.completed_at_ms <= startedAtMs
    ))
    .sort((left, right) => (right.completed_at_ms ?? 0) - (left.completed_at_ms ?? 0))[0]
    ?.completed_at_ms ?? null
}

function workflowTraceWithNodeRunTiming(
  transcript: {
    readonly entries: readonly TerminalOutputEntry[]
    readonly turns: ReadonlyMap<string, TerminalTurnState>
    readonly status?: string
    readonly tone?: "working" | "idle" | "error"
  },
  agentId: string,
  nodeRun: RuntimeWorkflowNodeRunSummary,
  renderedPromptAtMs: number,
  nodeSummaryLogId: string | null,
  previousNodeRunCompletedAtMs: number | null,
): typeof transcript {
  const prompt = transcript.entries
    .filter((entry) => (
      entry.role === "user"
      && entry.turnId
      && typeof entry.createdAtMs === "number"
      && Math.abs(entry.createdAtMs - renderedPromptAtMs) <= 2_000
    ))
    .sort((left, right) => (
      Math.abs(((left.turnId ? transcript.turns.get(left.turnId)?.startedAtMs : undefined) ?? renderedPromptAtMs) - renderedPromptAtMs)
      - Math.abs(((right.turnId ? transcript.turns.get(right.turnId)?.startedAtMs : undefined) ?? renderedPromptAtMs) - renderedPromptAtMs)
      || Math.abs((left.createdAtMs ?? 0) - renderedPromptAtMs)
      - Math.abs((right.createdAtMs ?? 0) - renderedPromptAtMs)
    ))[0]
  const summary = nodeSummaryLogId
    ? transcript.entries.find((entry) => entry.key === `workflow-trace:${nodeSummaryLogId}`)
    : null
  const anchor = prompt ?? summary
  if (!anchor) {
    return transcript
  }
  const startedAtMs = nodeRun.started_at_ms ?? renderedPromptAtMs
  const sourceTurn = anchor.turnId ? transcript.turns.get(anchor.turnId) ?? null : null
  const adjacentRuntimeTurn = [...transcript.turns.values()]
    .filter((candidate) => (
      candidate.id !== sourceTurn?.id
      && candidate.agentId === agentId
      && Math.abs(candidate.startedAtMs - startedAtMs) <= 15_000
      && (previousNodeRunCompletedAtMs === null || candidate.startedAtMs >= previousNodeRunCompletedAtMs - 2_000)
      && transcript.entries.some((entry) => (
        entry.turnId === candidate.id
        && (entry.role === "assistant" || entry.role === "error" || entry.role === "tool")
      ))
    ))
    .sort((left, right) => (
      Math.abs(left.startedAtMs - startedAtMs) - Math.abs(right.startedAtMs - startedAtMs)
      || right.startedAtMs - left.startedAtMs
    ))[0] ?? null
  const previousTurn = adjacentRuntimeTurn ?? sourceTurn ?? [...transcript.turns.values()]
    .filter((candidate) => candidate.agentId === agentId && candidate.startedAtMs < startedAtMs)
    .sort((left, right) => right.startedAtMs - left.startedAtMs)[0] ?? null
  const splitTurn = !sourceTurn || Math.abs(sourceTurn.startedAtMs - startedAtMs) > 2_000
  const turnId = adjacentRuntimeTurn?.id
    ?? (splitTurn ? `workflow-node-run:${nodeRun.id}` : sourceTurn.id)
  const nextTurn: TerminalTurnState = {
    ...(adjacentRuntimeTurn ?? sourceTurn ?? {
      agentId,
      lastEntryAtMs: startedAtMs,
      kernelObservedActive: true,
      expanded: true,
    }),
    id: turnId,
    startedAtMs,
    lastEntryAtMs: Math.max(adjacentRuntimeTurn?.lastEntryAtMs ?? sourceTurn?.lastEntryAtMs ?? startedAtMs, startedAtMs),
  }
  if (isTerminalWorkflowRunStatus(nodeRun.status)) {
    if (typeof nodeRun.completed_at_ms === "number") {
      nextTurn.completedAtMs = Math.max(startedAtMs, nodeRun.completed_at_ms)
      nextTurn.lastEntryAtMs = Math.max(nextTurn.lastEntryAtMs, nextTurn.completedAtMs)
      nextTurn.expanded = false
    }
  } else {
    delete nextTurn.completedAtMs
    nextTurn.expanded = true
  }
  const turns = new Map(transcript.turns)
  const reassignmentBoundaryAtMs = previousNodeRunCompletedAtMs ?? renderedPromptAtMs - 15_000
  const sourceTurnHasRetainedEntries = sourceTurn
    ? transcript.entries.some((entry) => (
        entry.turnId === sourceTurn.id
        && entry !== anchor
        && (typeof entry.createdAtMs !== "number" || entry.createdAtMs < reassignmentBoundaryAtMs)
      ))
    : false
  if (sourceTurn && sourceTurn.id !== turnId && !sourceTurnHasRetainedEntries) {
    turns.delete(sourceTurn.id)
  }
  if (splitTurn && previousTurn && previousNodeRunCompletedAtMs !== null) {
    turns.set(previousTurn.id, {
      ...previousTurn,
      lastEntryAtMs: Math.max(previousTurn.startedAtMs, previousNodeRunCompletedAtMs),
      completedAtMs: Math.max(previousTurn.startedAtMs, previousNodeRunCompletedAtMs),
      expanded: false,
    })
  }
  turns.set(nextTurn.id, nextTurn)
  const entries = splitTurn || Boolean(adjacentRuntimeTurn)
    ? transcript.entries.map((entry) => (
        entry === anchor
        || ((sourceTurn && entry.turnId === sourceTurn.id)
          || (adjacentRuntimeTurn && entry.turnId === adjacentRuntimeTurn.id))
          && typeof entry.createdAtMs === "number"
          && entry.createdAtMs >= reassignmentBoundaryAtMs
          ? { ...entry, turnId }
          : entry
      ))
    : transcript.entries
  return { ...transcript, entries, turns }
}

function selectedTraceWorkflowRun(
  session: RuntimeSessionSummary,
  workflowId: string,
  nodeId: string,
  agentId: string,
): { readonly run: ReturnType<typeof resolveDisplayWorkflowRun>; readonly nodeRun: RuntimeWorkflowNodeRunSummary | null } {
  const runs = workflowRuns(session)
  const displayRun = resolveDisplayWorkflowRun(workflowId, runs)
  const displayNodeRun = selectedTraceNodeRun(displayRun, nodeId, agentId)
  if (displayNodeRun) {
    return { run: displayRun, nodeRun: displayNodeRun }
  }
  if (selectedTraceOwnsActiveRun(displayRun, null, nodeId)) {
    return { run: displayRun, nodeRun: null }
  }
  for (const run of [...runs].filter((candidate) => candidate.workflow_id === workflowId).sort(compareWorkflowRunsForSelectedTrace)) {
    const nodeRun = selectedTraceNodeRun(run, nodeId, agentId)
    if (nodeRun) {
      return { run, nodeRun }
    }
  }
  return { run: displayRun, nodeRun: null }
}

function selectedTraceNodeRun(
  run: ReturnType<typeof resolveDisplayWorkflowRun>,
  nodeId: string,
  agentId: string,
): RuntimeWorkflowNodeRunSummary | null {
  let exactBest: RuntimeWorkflowNodeRunSummary | null = null
  let fallbackBest: RuntimeWorkflowNodeRunSummary | null = null
  for (const candidate of workflowNodeRuns(run)) {
    if (candidate.node_id === nodeId) {
      if (!exactBest || compareWorkflowNodeRunsForSelectedTrace(candidate, exactBest) < 0) {
        exactBest = candidate
      }
    } else if (!exactBest && !candidate.node_id && candidate.agent_id === agentId) {
      if (!fallbackBest || compareWorkflowNodeRunsForSelectedTrace(candidate, fallbackBest) < 0) {
        fallbackBest = candidate
      }
    }
  }
  return exactBest ?? fallbackBest
}

function compareWorkflowRunsForSelectedTrace(
  left: NonNullable<ReturnType<typeof resolveDisplayWorkflowRun>>,
  right: NonNullable<ReturnType<typeof resolveDisplayWorkflowRun>>,
): number {
  const leftTerminal = isTerminalWorkflowRunStatus(left.status) ? 1 : 0
  const rightTerminal = isTerminalWorkflowRunStatus(right.status) ? 1 : 0
  const leftAt = left.started_at_ms ?? left.created_at_ms ?? 0
  const rightAt = right.started_at_ms ?? right.created_at_ms ?? 0
  return leftTerminal - rightTerminal || rightAt - leftAt || right.id.localeCompare(left.id)
}

function compareWorkflowNodeRunsForSelectedTrace(
  left: RuntimeWorkflowNodeRunSummary,
  right: RuntimeWorkflowNodeRunSummary,
): number {
  const leftTerminal = isTerminalWorkflowRunStatus(left.status) ? 1 : 0
  const rightTerminal = isTerminalWorkflowRunStatus(right.status) ? 1 : 0
  const leftAt = left.started_at_ms ?? left.created_at_ms ?? 0
  const rightAt = right.started_at_ms ?? right.created_at_ms ?? 0
  return leftTerminal - rightTerminal || rightAt - leftAt || right.id.localeCompare(left.id)
}

function selectedTraceEmptyMessage(options: {
  readonly hasRuntimeTrace: boolean
  readonly historyState: TerminalAgentHistoryState | null
  readonly nodeRun: RuntimeWorkflowNodeRunSummary | null
  readonly status: string
}): string {
  const { hasRuntimeTrace, historyState, nodeRun, status } = options
  if (historyState?.loading || (historyState && !historyState.bootstrapped && !historyState.error)) {
    return "Loading machine history."
  }
  if (historyState?.error) {
    return `History unavailable: ${historyState.error}`
  }
  if (hasRuntimeTrace) {
    return "No Freeform output for the selected agent."
  }
  return status === "working" || nodeRun
    ? "Waiting for model output."
    : "No active workflow turn for the selected agent."
}

function workflowNodeRunRenderedPromptEntry(
  sessionId: string,
  runId: string,
  nodeRun: RuntimeWorkflowNodeRunSummary,
  agentId: string,
): WorkflowConsoleLogEntry | null {
  const rawNodeRun = nodeRun as Record<string, unknown>
  const turnEnvelope = readRecordField(rawNodeRun, "turn_envelope")
  const renderedPrompt = readStringField(turnEnvelope, "rendered_prompt")
    ?? readStringField(rawNodeRun, "rendered_prompt")
  const detail = renderedPrompt?.trim()
  if (!detail) {
    return null
  }
  const providerRunId = readStringField(rawNodeRun, "provider_run_id")
    ?? readStringField(turnEnvelope, "provider_run_id")
    ?? readStringField(readRecordField(rawNodeRun, "turn"), "provider_run_id")
  const atMs = readNumberField(turnEnvelope, "prepared_at_ms")
    ?? nodeRun.started_at_ms
    ?? nodeRun.created_at_ms
    ?? Date.now()
  return {
    id: `workflow-run:${runId}:node-run:${nodeRun.id}:rendered-prompt`,
    atMs,
    source: "workflow_run",
    event: "node_rendered_prompt",
    label: "input",
    detail,
    sessionId,
    agentId,
    providerRunId,
    payload: detail,
    modelTrace: true,
  }
}

function workflowNodeRunSummaryEntry(
  sessionId: string,
  runId: string,
  nodeRun: RuntimeWorkflowNodeRunSummary,
  agentId: string,
): WorkflowConsoleLogEntry | null {
  const rawNodeRun = nodeRun as Record<string, unknown>
  const detail = readStringField(rawNodeRun, "summary")?.trim()
  if (!detail) {
    return null
  }
  const turnEnvelope = readRecordField(rawNodeRun, "turn_envelope")
  const providerRunId = readStringField(rawNodeRun, "provider_run_id")
    ?? readStringField(turnEnvelope, "provider_run_id")
    ?? readStringField(readRecordField(rawNodeRun, "turn"), "provider_run_id")
    ?? nodeRun.id
  const atMs = nodeRun.completed_at_ms
    ?? readNumberField(rawNodeRun, "completed_at_ms")
    ?? nodeRun.started_at_ms
    ?? nodeRun.created_at_ms
    ?? Date.now()
  return {
    id: `workflow-run:${runId}:node-run:${nodeRun.id}:summary`,
    atMs,
    source: "workflow_run",
    event: "node_summary",
    label: "summary",
    detail,
    sessionId,
    agentId,
    providerRunId,
    payload: detail,
    modelTrace: true,
  }
}

function selectedTraceProviderRunIds(
  session: RuntimeSessionSummary,
  agentId: string,
  nodeRun: RuntimeWorkflowNodeRunSummary | null,
): ReadonlySet<string> {
  const ids = new Set<string>()
  if (nodeRun?.id) {
    ids.add(nodeRun.id)
  }
  const rawNodeRun = nodeRun as Record<string, unknown> | null
  const serializedNodeProviderRunId = readStringField(rawNodeRun, "provider_run_id")
    ?? readStringField(readRecordField(rawNodeRun, "turn"), "provider_run_id")
  if (serializedNodeProviderRunId) {
    ids.add(serializedNodeProviderRunId)
  }
  const agentActivity = readRecordField(readRecordField(session, "agent_activity"), agentId)
  const activeTurnProviderRunId = readStringField(readRecordField(agentActivity, "active_turn"), "provider_run_id")
  if (activeTurnProviderRunId) {
    ids.add(activeTurnProviderRunId)
  }
  return ids
}

function activeInteractionRuntimeState(
  agentId: string,
  session: RuntimeSessionSummary,
  runtimeState: TerminalRuntimeState | null,
): TerminalRuntimeState | null {
  if (runtimeState?.activeInteractionsByAgentId.has(agentId)) {
    return runtimeState
  }
  const rawInteractions = Array.isArray((session as Record<string, unknown>).active_interactions)
    ? (session as Record<string, unknown>).active_interactions as unknown[]
    : []
  const interaction = rawInteractions
    .map((rawInteraction) => normalizeTerminalRuntimeInteraction(rawInteraction))
    .find((candidate) => candidate?.agentId === agentId)
  if (!interaction) {
    return null
  }
  const state = runtimeState ? {
    ...runtimeState,
    activeInteractionsByAgentId: new Map(runtimeState.activeInteractionsByAgentId),
    interactionChoiceSelection: new Map(runtimeState.interactionChoiceSelection),
  } : createTerminalRuntimeState()
  state.activeInteractionsByAgentId.set(agentId, interaction)
  state.interactionChoiceSelection.set(interaction.id, 0)
  return state
}

function selectedTraceStatus(
  session: RuntimeSessionSummary,
  agentId: string,
  agent: RuntimeAgentSummary | null,
  run: RuntimeWorkflowRunSummary | null,
  nodeRun: RuntimeWorkflowNodeRunSummary | null,
  nodeId: string,
): "WORKING" | "IDLE" | "ERROR" {
  const hasSelectedFailure = run?.failure_events?.some((failure) => {
    const source = readStringField(failure as Record<string, unknown>, "source_node_run_id")
    return !source || source === nodeRun?.id
  }) === true
  if (hasSelectedFailure && (isTerminalWorkflowRunStatus(run?.status) || isTerminalWorkflowRunStatus(nodeRun?.status))) {
    return "ERROR"
  }
  if (run && isTerminalWorkflowRunStatus(run.status)) {
    return nodeRun && isTerminalWorkflowRunStatus(nodeRun.status)
      ? terminalWorkflowRunAgentStatus(nodeRun.status)
      : terminalWorkflowRunAgentStatus(run.status)
  }
  if (nodeRun && isTerminalWorkflowRunStatus(nodeRun.status)) {
    return terminalWorkflowRunAgentStatus(nodeRun.status)
  }
  if (!selectedTraceOwnsActiveRun(run, nodeRun, nodeId)) {
    return "IDLE"
  }
  if (readRecordField(readRecordField(session, "agent_activity"), agentId)) {
    return activityToTerminalStatus(deriveTerminalAgentActivity(session as Record<string, unknown>, agentId))
  }
  if (agent?.activity?.error === true) {
    return "ERROR"
  }
  if (agent?.activity?.working === true || (agent?.activity?.active_prompt_count ?? 0) > 0) {
    return "WORKING"
  }
  return "WORKING"
}

function selectedTraceOwnsActiveRun(
  run: RuntimeWorkflowRunSummary | null,
  nodeRun: RuntimeWorkflowNodeRunSummary | null,
  nodeId: string,
): boolean {
  if (!run || isTerminalWorkflowRunStatus(run.status)) {
    return false
  }
  if (nodeRun) {
    return !isTerminalWorkflowRunStatus(nodeRun.status)
  }
  return workflowNodeRuns(run).length === 0 && run.entry_node_id === nodeId
}

function workflowTraceTranscript(
  agentId: string,
  logs: readonly WorkflowConsoleLogEntry[],
  status: string | null | undefined,
): { readonly entries: readonly TerminalOutputEntry[]; readonly turns: ReadonlyMap<string, TerminalTurnState> } {
  const entries: TerminalOutputEntry[] = []
  const entryByKey = new Map<string, TerminalOutputEntry>()
  const turns = new Map<string, TerminalTurnState>()
  let activeTurn: TerminalTurnState | null = null
  let activePrompt: TerminalOutputEntry | null = null
  for (const log of logs) {
    const projection = workflowTraceEntry(agentId, log)
    if (!projection) {
      continue
    }
    const entry = projection.entry
    if (entry.role === "user") {
      if (activePrompt && workflowTracePromptRecordsAreDuplicates(activePrompt, entry)) {
        continue
      }
      if (activeTurn && activeTurn.completedAtMs === undefined) {
        activeTurn.completedAtMs = activeTurn.lastEntryAtMs
        activeTurn.expanded = false
      }
      activeTurn = {
        id: `workflow-trace-turn:${agentId}:${log.id}`,
        agentId,
        startedAtMs: entry.createdAtMs ?? log.atMs,
        lastEntryAtMs: entry.createdAtMs ?? log.atMs,
        kernelObservedActive: true,
        expanded: true,
      }
      turns.set(activeTurn.id, activeTurn)
      activePrompt = { ...entry, turnId: activeTurn.id }
      mergeWorkflowTraceEntry(entries, entryByKey, activePrompt, projection)
      continue
    }
    if (activeTurn) {
      activeTurn.lastEntryAtMs = Math.max(activeTurn.lastEntryAtMs, entry.createdAtMs ?? log.atMs)
      mergeWorkflowTraceEntry(entries, entryByKey, { ...entry, turnId: activeTurn.id }, projection)
    } else {
      mergeWorkflowTraceEntry(entries, entryByKey, entry, projection)
    }
  }
  if (activeTurn && traceStatusSettled(status)) {
    activeTurn.completedAtMs = activeTurn.lastEntryAtMs
    activeTurn.expanded = false
  }
  return { entries, turns }
}

function workflowTracePromptRecordsAreDuplicates(
  previous: TerminalOutputEntry,
  incoming: TerminalOutputEntry,
): boolean {
  const previousAt = previous.createdAtMs
  const incomingAt = incoming.createdAtMs
  return previous.text.trim() === incoming.text.trim()
    && typeof previousAt === "number"
    && typeof incomingAt === "number"
    && Math.abs(incomingAt - previousAt) <= 1_000
}

type WorkflowTraceEntryProjection = {
  readonly entry: TerminalOutputEntry
  readonly append: boolean
  readonly replace: boolean
}

function mergeWorkflowTraceEntry(
  entries: TerminalOutputEntry[],
  entryByKey: Map<string, TerminalOutputEntry>,
  entry: TerminalOutputEntry,
  options: Pick<WorkflowTraceEntryProjection, "append" | "replace">,
): void {
  const existing = entryByKey.get(entry.key)
  if (!existing) {
    entries.push(entry)
    entryByKey.set(entry.key, entry)
    return
  }
  mergeTerminalOutputEntry(existing, entry, {
    text: options.append && !options.replace ? "append" : "replace",
  })
}

function workflowTraceEntry(agentId: string, log: WorkflowConsoleLogEntry): WorkflowTraceEntryProjection | null {
  if (log.source === "user_prompt") {
    const prompt = typeof (log.payload as { prompt?: unknown } | null)?.prompt === "string"
      ? (log.payload as { prompt: string }).prompt
      : log.detail
    return {
      entry: {
        key: `workflow-trace:${log.id}`,
        role: "user",
        agentId,
        createdAtMs: log.atMs,
        text: prompt,
      },
      append: false,
      replace: false,
    }
  }
  if (log.source === "terminal_output" && log.payload && typeof log.payload === "object" && !Array.isArray(log.payload)) {
    if (log.agentId !== agentId) {
      return null
    }
    const projection = projectTerminalOutputRecord(log.payload as Record<string, unknown>, {
      fallbackAgentId: log.agentId,
      createdAtMs: log.atMs,
      createEntryId: () => log.id,
      source: { eventId: log.id, recordIndex: 0 },
    })
    if (
      projection.state === "decoded"
      && projection.shouldRenderInAgentPane
      && projection.entry
      && projection.entry.agentId === agentId
    ) {
      return {
        entry: {
          ...projection.entry,
          key: projection.entry.key || `workflow-trace:${log.id}`,
          createdAtMs: projection.entry.createdAtMs ?? log.atMs,
        },
        append: projection.append,
        replace: projection.replace,
      }
    }
  }
  if (log.source === "workflow_run" && (log.event === "invocation_prompt" || log.event === "node_rendered_prompt")) {
    return {
      entry: {
        key: `workflow-trace:${log.id}`,
        role: "user",
        agentId,
        createdAtMs: log.atMs,
        text: log.detail,
      },
      append: false,
      replace: false,
    }
  }
  if (log.source === "workflow_run" && log.event === "node_summary") {
    if (log.agentId && log.agentId !== agentId) {
      return null
    }
    return {
      entry: {
        key: `workflow-trace:${log.id}`,
        role: "assistant",
        agentId,
        createdAtMs: log.atMs,
        text: log.detail,
      },
      append: false,
      replace: false,
    }
  }
  if (log.source === "workflow_run" && log.event.startsWith("failure")) {
    if (log.agentId && log.agentId !== agentId) {
      return null
    }
    return {
      entry: {
        key: `workflow-trace:${log.id}`,
        role: "error",
        agentId,
        createdAtMs: log.atMs,
        text: log.detail,
      },
      append: false,
      replace: false,
    }
  }
  return null
}

function traceStatusSettled(status: string | null | undefined): boolean {
  if (!status) {
    return true
  }
  const normalized = status.toLowerCase()
  return normalized === "idle" || normalized === "ready" || normalized === "error" || isTerminalWorkflowRunStatus(status)
}

function terminalWorkflowRunAgentStatus(status: string | null | undefined): "IDLE" | "ERROR" {
  const normalized = (status ?? "").toLowerCase()
  if (
    normalized.includes("fail")
    || normalized.includes("error")
  ) {
    return "ERROR"
  }
  return "IDLE"
}

function selectedTraceNode(
  workflow: RuntimeWorkflowSummary,
  selectedElement: WorkflowSelectedElement | null,
): ReturnType<typeof normalizedWorkflowNodes>[number] | null {
  if (!selectedElement || selectedElement.workflowId !== workflow.id) {
    return null
  }
  const nodes = normalizedWorkflowNodes(workflow)
  if (selectedElement.type === "node" || selectedElement.type === "node_extensions" || selectedElement.type === "exit") {
    return nodes.find((node) => node.id === selectedElement.nodeId) ?? null
  }
  if (selectedElement.type === "endpoint") {
    const endpoint = normalizedWorkflowEndpoints(workflow).find((candidate) => candidate.id === selectedElement.endpointId)
    return endpoint?.entry_node_id ? nodes.find((node) => node.id === endpoint.entry_node_id) ?? null : null
  }
  if (selectedElement.type === "edge") {
    const edge = normalizedWorkflowEdges(workflow).find((candidate) => candidate.id === selectedElement.edgeId)
    return edge?.from_node_id ? nodes.find((node) => node.id === edge.from_node_id) ?? null : null
  }
  return null
}

function selectedTraceHint(
  workflow: RuntimeWorkflowSummary,
  selectedElement: WorkflowSelectedElement | null,
): string {
  if (!selectedElement || selectedElement.workflowId !== workflow.id) {
    return "select a workflow node, edge, entry point, or exit point"
  }
  if (selectedElement.type === "workflow") {
    return "select a node or connection to inspect one agent trace"
  }
  if (!selectedTraceNode(workflow, selectedElement)) {
    return "selected workflow item is not linked to an agent"
  }
  return "selected agent"
}


function isRuntimeConsoleKernelLog(entry: WorkflowKernelLogEntry): boolean {
  return entry.source === "terminal_output"
    || entry.source === "user_prompt"
    || entry.event === "runtime_notices"
    || entry.event === "assistant_message_completed"
    || entry.event === "workflow_run_updated"
    || entry.event === "session_unavailable"
    || entry.event === "replay_gap"
}

function summarizePayload(value: unknown): string {
  if (typeof value === "string") {
    return trimLogText(value)
  }
  if (value && typeof value === "object" && !Array.isArray(value)) {
    const record = value as Record<string, unknown>
    const terminalProjection = projectTerminalOutputRecord(record, {
      fallbackAgentId: null,
      createdAtMs: Date.now(),
      createEntryId: () => "workflow-console",
    })
    if (terminalProjection.state === "decoded") {
      return trimLogText(terminalProjection.text)
    }
    for (const key of ["message", "text", "content", "error", "summary"]) {
      const candidate = record[key]
      if (typeof candidate === "string" && candidate.trim()) {
        return trimLogText(candidate)
      }
    }
  }
  return trimLogText(JSON.stringify(value))
}

function trimLogText(value: string): string {
  const normalized = value.replace(/\s+/g, " ").trim()
  return normalized.length > 420 ? `${normalized.slice(0, 420)}...` : normalized
}

export { formatWorkflowConsolePayload }
