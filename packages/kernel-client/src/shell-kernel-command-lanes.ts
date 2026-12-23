import type {
  DaemonHealthProjection,
} from "./kernel-types.js"

type CommandLaneKind = "session" | "agent" | "workflow" | "provider"

type CommandLaneKindSummary = {
  lanes: number
  queued: number
  saturatedLanes: CommandLaneIssue[]
}

type CommandLaneIssue = {
  kind: CommandLaneKind
  laneId: string
  queued: number
  limit: number
}

export function commandLaneHealthIssueCount(health: DaemonHealthProjection): number {
  return commandLaneHealthSummary(health).saturated
}

export function commandLaneHealthSummary(health: DaemonHealthProjection): {
  session: CommandLaneKindSummary
  agent: CommandLaneKindSummary
  workflow: CommandLaneKindSummary
  provider: CommandLaneKindSummary
  saturated: number
  saturatedLanes: CommandLaneIssue[]
} {
  const session = summarizeCommandLanes("session", health.session_command_lanes)
  const agent = summarizeCommandLanes("agent", health.agent_command_lanes)
  const workflow = summarizeCommandLanes("workflow", health.workflow_command_lanes)
  const provider = summarizeCommandLanes("provider", health.provider_runtime_lanes)
  const saturatedLanes = [
    ...session.saturatedLanes,
    ...agent.saturatedLanes,
    ...workflow.saturatedLanes,
    ...provider.saturatedLanes,
  ]
  return {
    session,
    agent,
    workflow,
    provider,
    saturated: saturatedLanes.length,
    saturatedLanes,
  }
}

export function commandLaneInspectionTargets(lanes: readonly CommandLaneIssue[]): string {
  const targets = lanes.slice(0, 4).map(commandLaneInspectionTarget)
  if (lanes.length > 4) {
    targets.push(`${lanes.length - 4} more lane${lanes.length - 4 === 1 ? "" : "s"}`)
  }
  return targets.length > 0 ? targets.join(", ") : "stuck sessions/agents"
}

function commandLaneInspectionTarget(lane: CommandLaneIssue): string {
  switch (lane.kind) {
    case "session":
      return `session ${lane.laneId}`
    case "agent":
      return `agent ${lane.laneId}`
    case "workflow":
      return `workflow ${lane.laneId}`
    case "provider":
      return `provider run ${lane.laneId}`
  }
}

function nonNegativeFiniteInt(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) && value > 0 ? Math.floor(value) : 0
}

function summarizeCommandLanes(
  kind: CommandLaneKind,
  lanes: readonly { lane_id: string; queue_limit: number; queued_commands: number }[],
): CommandLaneKindSummary {
  if (!Array.isArray(lanes)) {
    return { lanes: 0, queued: 0, saturatedLanes: [] }
  }
  const saturatedLanes: CommandLaneIssue[] = []
  let queuedTotal = 0
  let validLanes = 0
  for (const lane of lanes) {
    if (!lane || typeof lane !== "object") {
      continue
    }
    validLanes += 1
    const limit = nonNegativeFiniteInt(lane.queue_limit)
    const queued = nonNegativeFiniteInt(lane.queued_commands)
    queuedTotal += queued
    if (limit > 0 && queued >= limit) {
      saturatedLanes.push({
        kind,
        laneId: typeof lane.lane_id === "string" ? lane.lane_id : "",
        queued,
        limit,
      })
    }
  }
  return {
    lanes: validLanes,
    queued: queuedTotal,
    saturatedLanes,
  }
}
