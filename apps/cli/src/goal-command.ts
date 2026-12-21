import { randomUUID } from "node:crypto"
import type { SendRequest } from "./kernel-files.js"
import { CommandFailure, familyUsageOf, parseArguments, usageOf, wantsHelp } from "./agent-command-table.js"
import { resolveAgentTarget } from "./agent-deadline-command.js"
import { reportFailure, withAgentKernel } from "./kernels-command.js"
import {
  attachToSessionRequest,
  detachFromSessionRequest,
  getSessionStateRequest,
  submitPromptRequest,
} from "./ipc-requests.js"

export const GOAL_VERBS = ["status", "resume", "edit", "cancel", "pause", "interval"] as const
export type GoalVerb = typeof GOAL_VERBS[number]

type SessionAgent = { id: string; agent_ref?: string; alias?: string | null }
type SessionWorkTask = {
  work_id?: string
  task_id?: string
  agent_id: string
  revision: number
  state: string
  reason?: string
  goal?: {
    id: string
    objective: string
    paused?: boolean
    check_in_minutes?: number
    final_answer?: string | null
    evidence?: readonly string[]
  } | null
}
type SessionStateBody = {
  SessionState?: {
    session?: {
      id: string
      agents?: readonly SessionAgent[]
      agent_work?: readonly SessionWorkTask[]
    }
  }
}

export type GoalSummary = {
  goal_id: string
  work_id: string
  agent_id: string
  alias: string | null
  revision: number
  state: string
  paused: boolean
  reason: string
  objective: string
  check_in_minutes: number | null
  final_answer: string | null
  evidence: readonly string[]
}

function summarizeGoal(task: SessionWorkTask, agents: readonly SessionAgent[]): GoalSummary | null {
  if (!task.goal?.id) return null
  const agent = agents.find(entry => entry.id === task.agent_id)
  return {
    goal_id: task.goal.id,
    work_id: task.work_id ?? task.task_id ?? "",
    agent_id: task.agent_id,
    alias: agent?.alias ?? null,
    revision: task.revision,
    state: task.state,
    paused: task.goal.paused === true,
    reason: task.reason ?? "",
    objective: task.goal.objective,
    check_in_minutes: typeof task.goal.check_in_minutes === "number" ? task.goal.check_in_minutes : null,
    final_answer: task.goal.final_answer ?? null,
    evidence: task.goal.evidence ?? [],
  }
}

async function resolveRoomId(room: string | undefined, send: SendRequest): Promise<string> {
  if (room?.trim()) return room.trim()
  const listed = (await send({ ListSessions: null })) as { SessionsListed: { sessions: { id: string }[] } }
  const sessions = listed.SessionsListed.sessions
  if (sessions.length === 1) return sessions[0]!.id
  if (sessions.length === 0) throw new CommandFailure("usage", "no active Room found")
  throw new CommandFailure("usage", "multiple Rooms are active; supply --session ROOM")
}

async function loadSessionState(roomId: string, send: SendRequest): Promise<{
  agents: readonly SessionAgent[]
  work: readonly SessionWorkTask[]
}> {
  const response = (await send(getSessionStateRequest(roomId))) as SessionStateBody
  const session = response.SessionState?.session
  if (!session) throw new CommandFailure("invalid_response", `Room '${roomId}' returned no state`)
  return {
    agents: session.agents ?? [],
    work: session.agent_work ?? [],
  }
}

function isUnfinishedGoal(task: SessionWorkTask): boolean {
  return Boolean(task.goal?.id) && task.state !== "completed" && task.state !== "cancelled"
}

async function tryResolveOptionalAgent(
  reference: string,
  room: string | undefined,
  send: SendRequest,
): Promise<boolean> {
  try {
    await resolveAgentTarget(reference, room, send)
    return true
  } catch (error) {
    if (error instanceof CommandFailure && /^agent '.*' not found$/.test(error.message)) {
      return false
    }
    throw error
  }
}

export async function runGoalStatus(
  reference: string | undefined,
  room: string | undefined,
  send: SendRequest,
): Promise<{ session_id: string; agent_id?: string; goals: GoalSummary[] }> {
  if (reference) {
    const target = await resolveAgentTarget(reference, room, send)
    const { agents, work } = await loadSessionState(target.room, send)
    const goals = work
      .filter(task => task.agent_id === target.agent.id)
      .map(task => summarizeGoal(task, agents))
      .filter((entry): entry is GoalSummary => entry !== null)
    return { session_id: target.room, agent_id: target.agent.id, goals }
  }
  const roomId = await resolveRoomId(room, send)
  const { agents, work } = await loadSessionState(roomId, send)
  const goals = work
    .map(task => summarizeGoal(task, agents))
    .filter((entry): entry is GoalSummary => entry !== null)
  return { session_id: roomId, goals }
}

export async function runGoalControl(
  verb: Exclude<GoalVerb, "status">,
  reference: string | undefined,
  value: string | undefined,
  room: string | undefined,
  send: SendRequest,
): Promise<{ session_id: string; agent_id: string; goal_id: string; action: string; work: unknown }> {
  let roomId: string
  let agentId: string
  let work: readonly SessionWorkTask[]
  if (reference) {
    const target = await resolveAgentTarget(reference, room, send)
    roomId = target.room
    agentId = target.agent.id
    work = (await loadSessionState(roomId, send)).work
  } else {
    roomId = await resolveRoomId(room, send)
    const state = await loadSessionState(roomId, send)
    work = state.work
    const active = work.filter(isUnfinishedGoal)
    if (active.length === 0) throw new CommandFailure("usage", "no unfinished goal in this Room")
    if (active.length > 1) throw new CommandFailure("usage", "multiple agents have unfinished goals; name AGENT")
    agentId = active[0]!.agent_id
  }
  const task = work.find(entry => entry.agent_id === agentId && isUnfinishedGoal(entry))
  if (!task?.goal?.id) throw new CommandFailure("usage", `agent '${reference ?? agentId}' has no unfinished goal`)
  if (verb === "edit" && (!value || !value.trim())) {
    throw new CommandFailure("usage", usageOf("goal"))
  }
  if (verb === "interval") {
    const minutes = Number(value)
    if (!Number.isInteger(minutes) || minutes < 1 || minutes > 60) {
      throw new CommandFailure("usage", "goal interval must be an integer between 1 and 60 minutes")
    }
  }
  const prompt = `/goal ${verb} ${task.goal.id} ${task.revision}${value !== undefined && value.trim() ? ` ${value.trim()}` : ""}`
  const attached = (await send(
    attachToSessionRequest(roomId, `chariox-goal-${randomUUID()}`),
  )) as { SessionAttached?: { attachment?: { id: string } } }
  const attachmentId = attached.SessionAttached?.attachment?.id
  if (!attachmentId) throw new CommandFailure("invalid_response", "kernel did not return a session attachment for goal control")
  try {
    const response = (await send(
      submitPromptRequest(roomId, attachmentId, agentId, prompt, []),
    )) as { AgentWorkUpdated?: { work?: unknown; task?: unknown }; AgentTaskUpdated?: { task?: unknown } }
    return {
      session_id: roomId,
      agent_id: agentId,
      goal_id: task.goal.id,
      action: verb,
      work: response.AgentWorkUpdated?.work ?? response.AgentWorkUpdated?.task ?? response.AgentTaskUpdated?.task ?? response,
    }
  } finally {
    await send(detachFromSessionRequest(attachmentId)).catch(() => {})
  }
}

export async function runGoalCommand(argv: readonly string[]): Promise<boolean> {
  if (argv[0] !== "goal") return false
  let kernel: string | undefined
  try {
    const rest = argv.slice(1)
    if (wantsHelp(rest)) {
      console.log(usageOf("goal"))
      return true
    }
    const verb = GOAL_VERBS.find(candidate => candidate === rest[0])
    if (!verb) throw new CommandFailure("usage", familyUsageOf("goal", GOAL_VERBS))
    const { flags, positionals } = parseArguments("goal", rest)
    const args = positionals.slice(1)
    kernel = flags.get("--kernel") as string | undefined
    const room = flags.get("--session") as string | undefined
    const socket = flags.get("--socket") as string | undefined
    const result = await withAgentKernel<unknown>({ socket, kernel }, async send => {
      if (verb === "status") {
        if (args.length > 1) throw new CommandFailure("usage", usageOf("goal"))
        return runGoalStatus(args[0], room, send)
      }
      if (verb === "edit") {
        const flagObjective = flags.get("--objective") as string | undefined
        if (flagObjective !== undefined) {
          if (args.length > 1) throw new CommandFailure("usage", usageOf("goal"))
          return runGoalControl("edit", args[0], flagObjective, room, send)
        }
        if (args.length === 0) throw new CommandFailure("usage", usageOf("goal"))
        if (args.length === 1) return runGoalControl("edit", undefined, args[0], room, send)
        const matchedAgent = await tryResolveOptionalAgent(args[0]!, room, send)
        return matchedAgent
          ? runGoalControl("edit", args[0], args.slice(1).join(" "), room, send)
          : runGoalControl("edit", undefined, args.join(" "), room, send)
      }
      if (verb === "interval") {
        if (args.length === 1) return runGoalControl("interval", undefined, args[0], room, send)
        if (args.length === 2) return runGoalControl("interval", args[0], args[1], room, send)
        throw new CommandFailure("usage", usageOf("goal"))
      }
      if (args.length > 1) throw new CommandFailure("usage", usageOf("goal"))
      return runGoalControl(verb, args[0], undefined, room, send)
    })
    console.log(JSON.stringify(result))
  } catch (error) {
    reportFailure(error, kernel ?? null)
  }
  return true
}
