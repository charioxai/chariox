// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type {
  RuntimeAgentSummary,
  RuntimeItemActivitySummary,
  RuntimeSessionSummary,
  RuntimeWorkflowEdgeSummary,
  RuntimeWorkflowEndpointSummary,
  RuntimeWorkflowEndpointInstanceSummary,
  RuntimeWorkflowCanvasPoint,
  RuntimeWorkflowNodeRunSummary,
  RuntimeWorkflowNodeSummary,
  RuntimeWorkflowRunSummary,
  RuntimeWorkflowSummary,
} from "@chariox/kernel-transport/runtime-types"
import { activitySummaryHasActiveTurnWork } from "../inventory/session-activity.js"
import type { WorkflowCanvasLayoutPatch } from "@chariox/kernel-transport/kernel-requests"

type WorkflowAutoLayout = {
  readonly nodePositions: Map<string, RuntimeWorkflowCanvasPoint>
  readonly endpointPositions: Map<string, RuntimeWorkflowCanvasPoint>
  readonly exitPositions: Map<string, RuntimeWorkflowCanvasPoint>
  readonly missingPatches: readonly WorkflowCanvasLayoutPatch[]
}

type WorkflowEdgeHandoffRecord = {
  readonly id: string
  readonly turn: number
  readonly schemaRef: string | null
  readonly schemaLabel: string
  readonly payload: string
  readonly validation: "validated" | "warning" | "unchecked"
  readonly warning: string | null
  readonly createdAtMs: number
}

type WorkflowEdgeHandoffHistory = {
  readonly runId: string | null
  readonly runIsHistorical: boolean
  readonly records: readonly WorkflowEdgeHandoffRecord[]
}

type WorkflowLayoutEdge = {
  readonly from_node_id: string
  readonly to_node_id: string
}

type LayoutRect = {
  readonly id: string
  readonly x: number
  readonly y: number
  readonly width: number
  readonly height: number
}

const workflowLayoutNodeSize = { width: 232, height: 96 }
const workflowLayoutEndpointSize = { width: 180, height: 78 }
const workflowLayoutExitSize = { width: 260, height: 152 }
const workflowLayoutGap = 36

export function normalizedWorkflowNodes(workflow: RuntimeWorkflowSummary): readonly RuntimeWorkflowNodeSummary[] {
  return (workflow.nodes ?? []).filter((node): node is RuntimeWorkflowNodeSummary => (
    typeof node.id === "string" && node.id.length > 0
  ))
}

export function normalizedWorkflowEdges(workflow: RuntimeWorkflowSummary): Array<RuntimeWorkflowEdgeSummary & { readonly from_node_id: string; readonly to_node_id: string }> {
  return ((workflow.edges ?? []) as RuntimeWorkflowEdgeSummary[]).filter((edge): edge is RuntimeWorkflowEdgeSummary & { readonly from_node_id: string; readonly to_node_id: string } => (
    typeof edge.id === "string"
    && typeof edge.from_node_id === "string"
    && edge.from_node_id.length > 0
    && typeof edge.to_node_id === "string"
    && edge.to_node_id.length > 0
  ))
}

export function normalizedWorkflowEndpoints(workflow: RuntimeWorkflowSummary): Array<RuntimeWorkflowEndpointSummary & { readonly entry_node_id: string }> {
  return ((workflow.endpoints ?? []) as RuntimeWorkflowEndpointSummary[]).filter((endpoint): endpoint is RuntimeWorkflowEndpointSummary & { readonly entry_node_id: string } => (
    typeof endpoint.id === "string"
    && endpoint.id.length > 0
    && typeof endpoint.entry_node_id === "string"
    && endpoint.entry_node_id.length > 0
  ))
}

export function sortedAgents(session: RuntimeSessionSummary): readonly RuntimeAgentSummary[] {
  return [...(session.agents ?? [])].filter((agent) => !agent.meta_mode).sort((left, right) => {
    const leftCreated = typeof left.created_at_ms === "number" ? left.created_at_ms : 0
    const rightCreated = typeof right.created_at_ms === "number" ? right.created_at_ms : 0
    return leftCreated - rightCreated || left.id.localeCompare(right.id)
  })
}

export function workflowRuns(session: RuntimeSessionSummary | null | undefined): readonly RuntimeWorkflowRunSummary[] {
  return session?.workflow_runs ?? []
}

export function workflowRuntimeInstances(
  session: RuntimeSessionSummary | null | undefined,
  workflow: RuntimeWorkflowSummary,
): readonly RuntimeWorkflowEndpointInstanceSummary[] {
  return [...(session?.workflow_runtime_instances ?? [])]
    .filter((instance) => (
      instance.workflow_id === workflow.id
      && instance.status?.trim().toLowerCase() !== "stale"
      && (
        // active copies keep the admitted revision even
        // when layout/design edits advance the template. The kernel owns liveness.
        Boolean(instance.active_run_id?.trim())
        || workflow.revision == null
        || instance.workflow_revision == null
        || instance.workflow_revision === workflow.revision
      )
    ))
    .sort((left, right) => (
      (positiveInteger(left.ordinal) ?? Number.MAX_SAFE_INTEGER) - (positiveInteger(right.ordinal) ?? Number.MAX_SAFE_INTEGER)
      || (left.created_at_ms ?? Number.MAX_SAFE_INTEGER) - (right.created_at_ms ?? Number.MAX_SAFE_INTEGER)
      || left.id.localeCompare(right.id)
    ))
}

function workflowRuntimeInstanceOrdinal(
  instance: RuntimeWorkflowEndpointInstanceSummary,
): number | null {
  return positiveInteger(instance.ordinal)
}

export function workflowRuntimeInstanceByOrdinal(
  session: RuntimeSessionSummary | null | undefined,
  workflow: RuntimeWorkflowSummary,
  ordinal: number | null | undefined,
): RuntimeWorkflowEndpointInstanceSummary | null {
  if (!ordinal) return null
  const matches = workflowRuntimeInstances(session, workflow)
    .filter((instance) => workflowRuntimeInstanceOrdinal(instance) === ordinal)
  return matches.length === 1 ? matches[0] : null
}

export function workflowRuntimeInstanceIdForSelection(
  session: RuntimeSessionSummary | null | undefined,
  workflow: RuntimeWorkflowSummary,
  ordinal: number | null | undefined,
  instanceId?: string | null,
): string | null {
  const selectedId = instanceId?.trim()
  if (selectedId) {
    return workflowRuntimeInstances(session, workflow)
      .find((instance) => instance.id === selectedId)?.id ?? null
  }
  return workflowRuntimeInstanceByOrdinal(session, workflow, ordinal)?.id ?? null
}

export function workflowNodeRuns(run: RuntimeWorkflowRunSummary | null): readonly RuntimeWorkflowNodeRunSummary[] {
  return run?.node_runs ?? []
}

/**
 * Whether a workflow node should render as WORKING. Terminal workflow state must
 * clear stale agent activity: the coarse `agent.activity` flag can linger after the
 * kernel/reviewer run has settled. We only trust that flag for the exact entry node
 * of an in-scope run whose entire node-run projection has not arrived yet. Activity
 * owned by another node or workflow must never make this node appear active.
 */
export function workflowNodeShowsWorking(input: {
  readonly nodeId: string
  readonly activeRunNodeIds: ReadonlySet<string>
  readonly pendingRunEntryNodeIds: ReadonlySet<string>
  readonly hasRuntimeInstances: boolean
  readonly agentActivity?: RuntimeItemActivitySummary | null
}): boolean {
  if (input.activeRunNodeIds.has(input.nodeId)) {
    return true
  }
  // Runtime-instance (deployed/multi-copy) workflows project node activity solely
  // from node runs above; their per-copy fan-out makes the session-level flag ambiguous.
  if (input.hasRuntimeInstances) {
    return false
  }
  if (!activitySummaryHasActiveTurnWork(input.agentActivity)) {
    return false
  }
  return input.pendingRunEntryNodeIds.has(input.nodeId)
}

function resolveActiveSessionWorkflowRun(session: RuntimeSessionSummary | null | undefined): RuntimeWorkflowRunSummary | null {
  const activeRuns = workflowRuns(session).filter((run) => !isTerminalWorkflowRunStatus(run.status))
  return sortWorkflowRunsNewestFirst(activeRuns)[0] ?? null
}

export function sessionHasActiveWorkflowActivity(session: RuntimeSessionSummary | null | undefined): boolean {
  return Boolean(resolveActiveSessionWorkflowRun(session))
    || (session?.workflows ?? []).some((workflow) => activitySummaryHasActiveTurnWork(workflow.activity))
}

export function resolveActiveWorkflowRun(
  workflowId: string,
  runs: readonly RuntimeWorkflowRunSummary[],
  runtimeInstanceId?: string | null,
): RuntimeWorkflowRunSummary | null {
  const activeRuns = runs.filter((run) => (
    run.workflow_id === workflowId
    && (!runtimeInstanceId || run.runtime_instance_id === runtimeInstanceId)
    && !isTerminalWorkflowRunStatus(run.status)
  ))
  return sortWorkflowRunsNewestFirst(activeRuns)[0] ?? null
}

export function resolveDisplayWorkflowRun(
  workflowId: string,
  runs: readonly RuntimeWorkflowRunSummary[],
  runtimeInstanceId?: string | null,
): RuntimeWorkflowRunSummary | null {
  const matchingRuns = runs.filter((run) => (
    run.workflow_id === workflowId
    && (!runtimeInstanceId || run.runtime_instance_id === runtimeInstanceId)
  ))
  const activeRun = resolveActiveWorkflowRun(workflowId, matchingRuns, runtimeInstanceId)
  return activeRun ?? sortWorkflowRunsNewestFirst(matchingRuns)[0] ?? null
}

export function workflowRunFinalOutputForExit(
  run: RuntimeWorkflowRunSummary | null,
  nodeId: string,
): unknown | null {
  if (run?.final_output === null || run?.final_output === undefined) {
    return null
  }
  const completingNodeRunId = run.completed_by_node_run_id?.trim()
  if (!completingNodeRunId) {
    return run.final_output
  }
  const completingNodeId = run.node_runs?.find((nodeRun) => nodeRun.id === completingNodeRunId)?.node_id
  return completingNodeId === nodeId ? run.final_output : null
}

export function workflowEdgeHandoffHistory(
  session: RuntimeSessionSummary | null | undefined,
  workflow: RuntimeWorkflowSummary,
  edgeId: string,
  runtimeInstanceId?: string | null,
): WorkflowEdgeHandoffHistory {
  const run = resolveDisplayWorkflowRun(workflow.id, workflowRuns(session), runtimeInstanceId)
  if (!run) {
    return { runId: null, runIsHistorical: false, records: [] }
  }
  const edge = normalizedWorkflowEdges(workflow).find((candidate) => candidate.id === edgeId)
  const nodeRunIteration = new Map(
    workflowNodeRuns(run).map((nodeRun) => [nodeRun.id, positiveInteger(nodeRun.iteration_index)]),
  )
  const schemaLabelById = new Map<string, string>()
  for (const schema of workflow.schemas ?? []) {
    const id = schema.id
    if (!schemaLabelById.has(id)) {
      const alias = schema.alias?.trim()
      schemaLabelById.set(id, alias ? `${alias} (${id})` : id)
    }
  }
  const records = (run.messages ?? [])
    .filter((message) => message.edge_id === edgeId && message.message_type === "handoff")
    .map((message, index): WorkflowEdgeHandoffRecord => {
      const envelope = parseWorkflowHandoffEnvelope(message.handoff_payload)
      const schemaRef = (envelope.schemaRef ?? edge?.handoff_schema_ref?.trim()) || null
      const warning = envelope.warning
      return {
        id: message.id || `${edgeId}-${index + 1}`,
        turn: positiveInteger(message.source_node_iteration_index)
          ?? (message.source_node_run_id ? nodeRunIteration.get(message.source_node_run_id) : null)
          ?? index + 1,
        schemaRef,
        schemaLabel: schemaRef ? (schemaLabelById.get(schemaRef) ?? schemaRef) : "no schema",
        payload: formatWorkflowHandoffValue(envelope.message ?? message.handoff_payload ?? ""),
        validation: warning ? "warning" : schemaRef ? "validated" : "unchecked",
        warning,
        createdAtMs: typeof message.created_at_ms === "number" ? message.created_at_ms : index,
      }
    })
    .sort((left, right) => left.turn - right.turn || left.createdAtMs - right.createdAtMs || left.id.localeCompare(right.id))
  return { runId: run.id, runIsHistorical: run.created_before_ownership_tracking === true, records }
}

export function isTerminalWorkflowRunStatus(status: string | null | undefined): boolean {
  return status === "Completed" || status === "Failed" || status === "Stopped" || status === "Cancelled"
}

function parseWorkflowHandoffEnvelope(value: string | null | undefined): {
  readonly message: unknown
  readonly schemaRef: string | null
  readonly warning: string | null
} {
  if (!value) {
    return { message: "", schemaRef: null, warning: null }
  }
  try {
    const parsed = JSON.parse(value) as unknown
    const record = objectRecord(parsed)
    const completion = objectRecord(record?.completion)
    const output = objectRecord(completion?.output)
    return {
      message: output && Object.hasOwn(output, "message") ? output.message : value,
      schemaRef: stringValue(record?.handoff_schema_ref),
      warning: stringValue(record?.validation_warning),
    }
  } catch {
    return { message: value, schemaRef: null, warning: null }
  }
}

function formatWorkflowHandoffValue(value: unknown): string {
  const normalized = normalizeEmbeddedWorkflowJson(value)
  if (typeof normalized === "string") {
    return normalized
  }
  return JSON.stringify(normalized, null, 2) ?? String(normalized)
}

function normalizeEmbeddedWorkflowJson(value: unknown): unknown {
  if (typeof value === "string") {
    const trimmed = value.trim()
    if ((trimmed.startsWith("{") && trimmed.endsWith("}")) || (trimmed.startsWith("[") && trimmed.endsWith("]"))) {
      try {
        return normalizeEmbeddedWorkflowJson(JSON.parse(trimmed))
      } catch {
        return value
      }
    }
    return value
  }
  if (Array.isArray(value)) {
    return value.map(normalizeEmbeddedWorkflowJson)
  }
  if (value !== null && typeof value === "object") {
    return Object.fromEntries(
      Object.entries(value as Record<string, unknown>)
        .map(([key, entry]) => [key, normalizeEmbeddedWorkflowJson(entry)]),
    )
  }
  return value
}

function objectRecord(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown>
    : null
}

function stringValue(value: unknown): string | null {
  return typeof value === "string" && value.trim() ? value.trim() : null
}

function positiveInteger(value: unknown): number | null {
  return typeof value === "number" && Number.isInteger(value) && value > 0 ? value : null
}

function workflowNodeCanCompleteRun(node: RuntimeWorkflowNodeSummary): boolean {
  return node.can_complete_workflow_run === true
}

export function createWorkflowAutoLayout(
  workflow: RuntimeWorkflowSummary,
  nodes: readonly RuntimeWorkflowNodeSummary[],
  edges: readonly WorkflowLayoutEdge[],
  endpoints: readonly (RuntimeWorkflowEndpointSummary & { readonly entry_node_id: string })[],
): WorkflowAutoLayout {
  const nodePositions = new Map<string, RuntimeWorkflowCanvasPoint>()
  const endpointPositions = new Map<string, RuntimeWorkflowCanvasPoint>()
  const exitPositions = new Map<string, RuntimeWorkflowCanvasPoint>()
  const missingPatches: WorkflowCanvasLayoutPatch[] = []
  const occupied: LayoutRect[] = []
  const nodeById = new Map(nodes.map((node) => [node.id, node]))
  const sortedEndpoints = [...endpoints].sort((left, right) => left.id.localeCompare(right.id))
  const sortedNodes = workflowNodesInLayoutOrder(nodes, edges, sortedEndpoints)

  for (const node of sortedNodes) {
    const point = validWorkflowPoint(workflow.canvas_layout?.nodes?.[node.id])
    if (!point) {
      continue
    }
    nodePositions.set(node.id, point)
    occupied.push(layoutRect(`node:${node.id}`, point, workflowLayoutNodeSize))
  }

  for (const endpoint of sortedEndpoints) {
    const point = validWorkflowPoint(workflow.canvas_layout?.endpoints?.[endpoint.id])
    if (!point) {
      continue
    }
    endpointPositions.set(endpoint.id, point)
    occupied.push(layoutRect(`endpoint:${endpoint.id}`, point, workflowLayoutEndpointSize))
  }

  for (const node of sortedNodes) {
    if (!workflowNodeCanCompleteRun(node)) {
      continue
    }
    const point = validWorkflowPoint(workflow.canvas_layout?.exits?.[node.id])
    if (!point) {
      continue
    }
    exitPositions.set(node.id, point)
    occupied.push(layoutRect(`exit:${node.id}`, point, workflowLayoutExitSize))
  }

  const outgoing = new Map<string, WorkflowLayoutEdge[]>()
  const incoming = new Map<string, WorkflowLayoutEdge[]>()
  for (const edge of edges) {
    let outList = outgoing.get(edge.from_node_id)
    if (!outList) { outList = []; outgoing.set(edge.from_node_id, outList) }
    outList.push(edge)
    let inList = incoming.get(edge.to_node_id)
    if (!inList) { inList = []; incoming.set(edge.to_node_id, inList) }
    inList.push(edge)
  }

  for (const node of sortedNodes) {
    if (nodePositions.has(node.id)) {
      continue
    }
    const position = autoPlaceWorkflowNode(node, nodePositions, incoming, outgoing, nodeById, occupied)
    nodePositions.set(node.id, position)
    occupied.push(layoutRect(`node:${node.id}`, position, workflowLayoutNodeSize))
    missingPatches.push({
      kind: "node_position",
      node_id: node.id,
      x: position.x,
      y: position.y,
    })
  }

  for (const node of sortedNodes) {
    if (!workflowNodeCanCompleteRun(node) || exitPositions.has(node.id)) {
      continue
    }
    const point = nodePositions.get(node.id)
    if (!point) {
      continue
    }
    const position = nextFreeWorkflowSlot(workflowExitPosition(point), occupied, workflowLayoutExitSize)
    exitPositions.set(node.id, position)
    occupied.push(layoutRect(`exit:${node.id}`, position, workflowLayoutExitSize))
    missingPatches.push({
      kind: "exit_position",
      node_id: node.id,
      x: position.x,
      y: position.y,
    })
  }

  for (const endpoint of sortedEndpoints) {
    if (endpointPositions.has(endpoint.id)) {
      continue
    }
    const entry = nodePositions.get(endpoint.entry_node_id)
    if (!entry) {
      continue
    }
    const position = nextFreeWorkflowSlot({
      x: entry.x + workflowLayoutNodeSize.width + 80,
      y: entry.y,
    }, occupied, workflowLayoutEndpointSize)
    endpointPositions.set(endpoint.id, position)
    occupied.push(layoutRect(`endpoint:${endpoint.id}`, position, workflowLayoutEndpointSize))
    missingPatches.push({
      kind: "endpoint_position",
      endpoint_id: endpoint.id,
      x: position.x,
      y: position.y,
    })
  }

  return { nodePositions, endpointPositions, exitPositions, missingPatches }
}

export function formatWorkflowNodeCanvasLabel(agent: RuntimeAgentSummary | undefined, node: RuntimeWorkflowNodeSummary): string {
  return node.public_label?.trim() || (agent ? formatAgentLabel(agent) : "collaborator node")
}

export function formatWorkflowNodeAlias(workflow: RuntimeWorkflowSummary, node: RuntimeWorkflowNodeSummary): string {
  return node.public_label?.trim() || defaultWorkflowNodeAlias(workflow, node.id)
}

function defaultWorkflowNodeAlias(workflow: RuntimeWorkflowSummary, nodeId: string): string {
  return `node-${workflowNodeOrdinal(workflow, nodeId)}`
}


function formatAgentLabel(agent: RuntimeAgentSummary | undefined): string {
  if (!agent) {
    return "unassigned"
  }
  return agent.alias?.trim() || agent.agent_ref?.trim() || agent.id
}

function workflowNodeOrdinal(workflow: RuntimeWorkflowSummary, nodeId: string): number {
  const index = normalizedWorkflowNodes(workflow).findIndex((node) => node.id === nodeId)
  return index >= 0 ? index + 1 : 0
}

function sortWorkflowRunsNewestFirst(runs: readonly RuntimeWorkflowRunSummary[]): RuntimeWorkflowRunSummary[] {
  return [...runs].sort((left, right) => workflowRunCreatedMs(right) - workflowRunCreatedMs(left) || right.id.localeCompare(left.id))
}

function workflowRunCreatedMs(run: RuntimeWorkflowRunSummary): number {
  return typeof run.created_at_ms === "number" ? run.created_at_ms : 0
}

function autoPlaceWorkflowNode(
  node: RuntimeWorkflowNodeSummary,
  positions: Map<string, RuntimeWorkflowCanvasPoint>,
  incoming: Map<string, WorkflowLayoutEdge[]>,
  outgoing: Map<string, WorkflowLayoutEdge[]>,
  nodeById: Map<string, RuntimeWorkflowNodeSummary>,
  occupied: readonly LayoutRect[],
): RuntimeWorkflowCanvasPoint {
  const parents = [...(incoming.get(node.id) ?? [])]
    .map((edge) => edge.from_node_id)
    .filter((id) => nodeById.has(id))
    .sort()
  for (const parentId of parents) {
    const parent = positions.get(parentId)
    if (parent) {
      return nextFreeWorkflowSlot({
        x: parent.x + workflowLayoutNodeSize.width + 80,
        y: parent.y,
      }, occupied, workflowLayoutNodeSize)
    }
  }

  const children = [...(outgoing.get(node.id) ?? [])]
    .map((edge) => edge.to_node_id)
    .filter((id) => nodeById.has(id))
    .sort()
  for (const childId of children) {
    const child = positions.get(childId)
    if (child) {
      return nextFreeWorkflowSlot({
        x: Math.max(70, child.x - workflowLayoutNodeSize.width - 80),
        y: child.y,
      }, occupied, workflowLayoutNodeSize)
    }
  }

  return nextFreeWorkflowSlot({ x: 70, y: 70 }, occupied, workflowLayoutNodeSize)
}

function nextFreeWorkflowSlot(
  origin: RuntimeWorkflowCanvasPoint,
  occupied: readonly LayoutRect[],
  size: { readonly width: number; readonly height: number },
): RuntimeWorkflowCanvasPoint {
  const snappedOrigin = { x: snapWorkflowCoordinate(origin.x), y: snapWorkflowCoordinate(origin.y) }
  for (let ring = 0; ring < 32; ring += 1) {
    const yOffsets = ring === 0 ? [0] : [ring, -ring]
    for (const yOffset of yOffsets) {
      for (let column = 0; column < 10; column += 1) {
        const candidate = {
          x: snapWorkflowCoordinate(snappedOrigin.x + column * (workflowLayoutNodeSize.width + 80)),
          y: snapWorkflowCoordinate(snappedOrigin.y + yOffset * (workflowLayoutNodeSize.height + workflowLayoutGap)),
        }
        if (candidate.y < -140) {
          continue
        }
        const rect = layoutRect("candidate", candidate, size)
        if (!occupied.some((other) => layoutRectsOverlap(rect, other))) {
          return candidate
        }
      }
    }
  }

  return {
    x: snappedOrigin.x,
    y: snapWorkflowCoordinate(snappedOrigin.y + occupied.length * (workflowLayoutNodeSize.height + workflowLayoutGap)),
  }
}

function layoutRect(
  id: string,
  point: RuntimeWorkflowCanvasPoint,
  size: { readonly width: number; readonly height: number },
): LayoutRect {
  return {
    id,
    x: point.x,
    y: point.y,
    width: size.width,
    height: size.height,
  }
}

function workflowExitPosition(point: RuntimeWorkflowCanvasPoint): RuntimeWorkflowCanvasPoint {
  return { x: point.x + 268, y: point.y + 28 }
}

function workflowNodesInLayoutOrder(
  nodes: readonly RuntimeWorkflowNodeSummary[],
  edges: readonly WorkflowLayoutEdge[],
  endpoints: readonly (RuntimeWorkflowEndpointSummary & { readonly entry_node_id: string })[],
): readonly RuntimeWorkflowNodeSummary[] {
  const nodeById = new Map(nodes.map((node) => [node.id, node]))
  const rankByNodeId = new Map<string, number>()
  for (const node of nodes) {
    rankByNodeId.set(node.id, 0)
  }
  for (const endpoint of endpoints) {
    if (nodeById.has(endpoint.entry_node_id)) {
      rankByNodeId.set(endpoint.entry_node_id, 0)
    }
  }
  for (let pass = 0; pass < nodes.length; pass += 1) {
    let changed = false
    for (const edge of edges) {
      if (!nodeById.has(edge.from_node_id) || !nodeById.has(edge.to_node_id)) {
        continue
      }
      const nextRank = (rankByNodeId.get(edge.from_node_id) ?? 0) + 1
      if (nextRank > (rankByNodeId.get(edge.to_node_id) ?? 0)) {
        rankByNodeId.set(edge.to_node_id, nextRank)
        changed = true
      }
    }
    if (!changed) {
      break
    }
  }
  return [...nodes].sort((left, right) => {
    const rankDelta = (rankByNodeId.get(left.id) ?? 0) - (rankByNodeId.get(right.id) ?? 0)
    return rankDelta || left.id.localeCompare(right.id)
  })
}

function layoutRectsOverlap(left: LayoutRect, right: LayoutRect): boolean {
  return left.x < right.x + right.width + workflowLayoutGap
    && left.x + left.width + workflowLayoutGap > right.x
    && left.y < right.y + right.height + workflowLayoutGap
    && left.y + left.height + workflowLayoutGap > right.y
}

function validWorkflowPoint(point: unknown): RuntimeWorkflowCanvasPoint | null {
  if (!point || typeof point !== "object") {
    return null
  }
  const value = point as { readonly x?: unknown; readonly y?: unknown }
  return typeof value.x === "number" && Number.isFinite(value.x) && typeof value.y === "number" && Number.isFinite(value.y)
    ? { x: snapWorkflowCoordinate(value.x), y: snapWorkflowCoordinate(value.y) }
    : null
}

function snapWorkflowCoordinate(value: number): number {
  return Math.round(value / 10) * 10
}
