import { randomUUID } from "node:crypto"
import type { SendRequest } from "./kernel-files.js"
import { CommandFailure, parseArguments, usageOf, wantsHelp } from "./agent-command-table.js"
import { resolveAgentTarget } from "./agent-deadline-command.js"
import { reportFailure, withAgentKernel } from "./kernels-command.js"
import {
  attachToSessionRequest,
  detachFromSessionRequest,
  steerActivePromptRequest,
  submitPromptRequest,
} from "./ipc-requests.js"

export const AGENT_MESSAGE_MAX_RECIPIENTS = 64

export type AgentMessageMode = "message" | "steer"
export type AgentMessageScope = "single" | "list" | "descendants" | "room"

export type AgentMessageRecipientResult = {
  target?: string
  agent_id?: string
  alias?: string | null
  room_id?: string
  ok: boolean
  status: string
  prompt_id?: string
  active_prompt_id?: string
  code?: string
  error?: string
}

export type AgentMessageBatchResult = {
  mode: AgentMessageMode
  scope: AgentMessageScope
  room_id?: string
  status: "ok" | "partial" | "failed"
  recipient_count: number
  delivered_count: number
  failed_count: number
  recipients: AgentMessageRecipientResult[]
  note?: string
  error?: string
}

export type RunAgentMessageInput = {
  mode: AgentMessageMode
  agent?: string | undefined
  to?: readonly string[] | undefined
  descendantsOf?: string | undefined
  allRoom?: boolean | undefined
  room?: string | undefined
  message: string
}

type ResolvedRecipient = {
  room: string
  agent: { id: string; alias?: string | null }
  target?: string
}

type PlannedEntry =
  | { kind: "resolved"; recipient: ResolvedRecipient }
  | { kind: "failed"; result: AgentMessageRecipientResult }

function splitTargets(values: readonly string[]): string[] {
  const out: string[] = []
  for (const value of values) {
    for (const part of value.split(",")) {
      const trimmed = part.trim()
      if (trimmed) out.push(trimmed)
    }
  }
  return out
}

function classifyError(error: unknown): { status: "refused" | "failed"; code?: string; message: string } {
  if (error instanceof CommandFailure) {
    const refused =
      error.code === "usage" ||
      error.code === "permission_denied" ||
      /not found|denied|refused|authority|unavailable|ambiguous|forbidden|guest/i.test(error.message)
    return { status: refused ? "refused" : "failed", code: error.code, message: error.message }
  }
  const message = error instanceof Error ? error.message : String(error)
  const refused = /not found|denied|refused|authority|unavailable|ambiguous|forbidden|guest/i.test(message)
  return { status: refused ? "refused" : "failed", message }
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value && typeof value === "object" && !Array.isArray(value))
}

function parseSubmitOutcome(response: unknown): { status: string; prompt_id?: string } {
  const submitted = isPlainRecord(response) && isPlainRecord(response.PromptSubmitted)
    ? response.PromptSubmitted
    : null
  const outcome = submitted && isPlainRecord(submitted.outcome) ? submitted.outcome : null
  if (outcome && Object.hasOwn(outcome, "Started")) {
    const started = isPlainRecord(outcome.Started) ? outcome.Started : null
    const prompt = started && isPlainRecord(started.prompt) ? started.prompt : null
    const promptId = typeof prompt?.id === "string" && prompt.id ? prompt.id : undefined
    return { status: "started", ...(promptId ? { prompt_id: promptId } : {}) }
  }
  if (outcome && Object.hasOwn(outcome, "Queued")) {
    const queued = isPlainRecord(outcome.Queued) ? outcome.Queued : null
    const prompt = queued && isPlainRecord(queued.prompt) ? queued.prompt : null
    const promptId = typeof prompt?.id === "string" && prompt.id ? prompt.id : undefined
    return { status: "queued", ...(promptId ? { prompt_id: promptId } : {}) }
  }
  return { status: "queued" }
}

function parseSteerOutcome(response: unknown): { status: string; prompt_id?: string; active_prompt_id?: string } {
  const steered = isPlainRecord(response) && isPlainRecord(response.ActivePromptSteered)
    ? response.ActivePromptSteered
    : null
  if (steered) {
    const steerId = typeof steered.steer_id === "string" && steered.steer_id ? steered.steer_id : undefined
    const activePromptId = typeof steered.active_prompt_id === "string" && steered.active_prompt_id
      ? steered.active_prompt_id
      : undefined
    return {
      status: "steered",
      ...(steerId ? { prompt_id: steerId } : {}),
      ...(activePromptId ? { active_prompt_id: activePromptId } : {}),
    }
  }
  return parseSubmitOutcome(response)
}

async function resolveRoomId(room: string | undefined, send: SendRequest): Promise<string> {
  if (room?.trim()) return room.trim()
  const listed = (await send({ ListSessions: null })) as { SessionsListed?: { sessions?: { id: string }[] } } | null
  const sessions = listed?.SessionsListed?.sessions ?? []
  if (sessions.length === 1) return sessions[0]!.id
  if (sessions.length === 0) throw new CommandFailure("usage", "no active Room found")
  throw new CommandFailure("usage", "multiple Rooms exist; supply --session ROOM")
}

async function resolveActivePrompts(roomId: string, send: SendRequest): Promise<Map<string, string>> {
  const map = new Map<string, string>()
  try {
    const state = (await send({ GetSessionState: { session_id: roomId } })) as {
      SessionState?: {
        session?: {
          prompt_states?: Record<string, { active_prompt?: { id?: string; status?: string } | null }>
        }
      }
    }
    const states = state.SessionState?.session?.prompt_states ?? {}
    for (const [agentId, promptState] of Object.entries(states)) {
      if (promptState?.active_prompt?.id) map.set(agentId, promptState.active_prompt.id)
    }
  } catch {
    // SteerActivePrompt with require_exact_turn: false handles fallback cleanly when state is unavailable.
  }
  return map
}

export async function runAgentMessage(
  input: RunAgentMessageInput,
  send: SendRequest,
): Promise<AgentMessageBatchResult> {
  const message = input.message.trim()
  if (!message) throw new CommandFailure("usage", "message text must not be empty")
  const hasTo = input.to !== undefined
  const modeCount =
    Number(Boolean(input.agent)) +
    Number(hasTo) +
    Number(Boolean(input.descendantsOf)) +
    Number(Boolean(input.allRoom))
  if (modeCount !== 1) {
    throw new CommandFailure("usage", "provide exactly one of AGENT, --to, --descendants, or --all-room")
  }

  let scope: AgentMessageScope
  let singleRoomId: string | undefined
  const entries: PlannedEntry[] = []

  if (input.agent) {
    scope = "single"
    const resolved = await resolveAgentTarget(input.agent, input.room, send)
    singleRoomId = resolved.room
    entries.push({
      kind: "resolved",
      recipient: { room: resolved.room, agent: { id: resolved.agent.id, alias: resolved.agent.alias ?? null }, target: input.agent },
    })
  } else if (hasTo) {
    scope = "list"
    const rawTargets = splitTargets(input.to ?? [])
    if (rawTargets.length === 0) throw new CommandFailure("usage", "--to must contain at least one recipient")
    if (rawTargets.length > AGENT_MESSAGE_MAX_RECIPIENTS) {
      throw new CommandFailure("usage", `at most ${AGENT_MESSAGE_MAX_RECIPIENTS} recipients per call`)
    }
    const seenAgents = new Set<string>()
    const seenUnresolved = new Set<string>()
    for (const raw of rawTargets) {
      try {
        const resolved = await resolveAgentTarget(raw, input.room, send)
        const key = `${resolved.room}/${resolved.agent.id}`
        if (seenAgents.has(key)) continue
        seenAgents.add(key)
        entries.push({
          kind: "resolved",
          recipient: { room: resolved.room, agent: { id: resolved.agent.id, alias: resolved.agent.alias ?? null }, target: raw },
        })
      } catch (error) {
        const normalized = raw.replace(/^@/, "").toLowerCase()
        if (seenUnresolved.has(normalized)) continue
        seenUnresolved.add(normalized)
        const classified = classifyError(error)
        entries.push({
          kind: "failed",
          result: {
            target: raw,
            ok: false,
            status: classified.status,
            ...(classified.code ? { code: classified.code } : {}),
            error: classified.message,
          },
        })
      }
    }
  } else if (input.descendantsOf) {
    scope = "descendants"
    const root = await resolveAgentTarget(input.descendantsOf, input.room, send)
    singleRoomId = root.room
    const tree = (await send({ ListDescendants: { session_id: root.room, agent_id: root.agent.id } })) as {
      AgentTree?: { tree?: { nodes?: { agent_id: string; alias?: string | null; room_id?: string | null; state?: string }[] } }
    } | null
    const seen = new Set<string>([`${root.room}/${root.agent.id}`])
    for (const node of tree?.AgentTree?.tree?.nodes ?? []) {
      if (node.state === "ended") continue
      const nodeRoom = node.room_id ?? root.room
      const key = `${nodeRoom}/${node.agent_id}`
      if (seen.has(key)) continue
      seen.add(key)
      entries.push({
        kind: "resolved",
        recipient: { room: nodeRoom, agent: { id: node.agent_id, alias: node.alias ?? null } },
      })
    }
    if (entries.length > AGENT_MESSAGE_MAX_RECIPIENTS) {
      throw new CommandFailure(
        "usage",
        `descendants scope matches ${entries.length} recipients, exceeding the limit of ${AGENT_MESSAGE_MAX_RECIPIENTS}`,
      )
    }
  } else {
    scope = "room"
    const roomId = await resolveRoomId(input.room, send)
    singleRoomId = roomId
    const listed = (await send({ ListAgents: { session_id: roomId } })) as {
      AgentsListed?: { agents?: { id: string; alias?: string | null }[] }
    } | null
    const seen = new Set<string>()
    for (const agent of listed?.AgentsListed?.agents ?? []) {
      if (!seen.has(agent.id)) {
        seen.add(agent.id)
        entries.push({
          kind: "resolved",
          recipient: { room: roomId, agent: { id: agent.id, alias: agent.alias ?? null } },
        })
      }
      const tree = (await send({ ListDescendants: { session_id: roomId, agent_id: agent.id } }).catch(() => null)) as {
        AgentTree?: { tree?: { nodes?: { agent_id: string; alias?: string | null; room_id?: string | null; state?: string }[] } }
      } | null
      for (const node of tree?.AgentTree?.tree?.nodes ?? []) {
        if (node.state === "ended") continue
        const nodeRoom = node.room_id ?? roomId
        if (nodeRoom !== roomId || seen.has(node.agent_id)) continue
        seen.add(node.agent_id)
        entries.push({
          kind: "resolved",
          recipient: { room: roomId, agent: { id: node.agent_id, alias: node.alias ?? null } },
        })
      }
    }
    if (entries.length > AGENT_MESSAGE_MAX_RECIPIENTS) {
      throw new CommandFailure(
        "usage",
        `room scope matches ${entries.length} recipients, exceeding the limit of ${AGENT_MESSAGE_MAX_RECIPIENTS}`,
      )
    }
  }

  const roomsNeeded = [...new Set(entries.filter((e): e is { kind: "resolved"; recipient: ResolvedRecipient } => e.kind === "resolved").map(e => e.recipient.room))]
  if (!singleRoomId && roomsNeeded.length === 1) singleRoomId = roomsNeeded[0]

  const attachments = new Map<string, string>()
  const activePromptsByRoom = new Map<string, Map<string, string>>()
  const recipients: AgentMessageRecipientResult[] = []
  let deliveredCount = 0
  let failedCount = 0

  try {
    for (const roomId of roomsNeeded) {
      const attached = (await send(
        attachToSessionRequest(roomId, `cli-agent-${input.mode}-${randomUUID().slice(0, 8)}`),
      )) as { SessionAttached?: { attachment?: { id?: unknown } } } | null
      const attachmentId = attached?.SessionAttached?.attachment?.id
      if (typeof attachmentId !== "string" || !attachmentId) {
        throw new CommandFailure("kernel", "kernel returned an invalid session attachment")
      }
      attachments.set(roomId, attachmentId)
      if (input.mode === "steer") {
        activePromptsByRoom.set(roomId, await resolveActivePrompts(roomId, send))
      }
    }

    for (const entry of entries) {
      if (entry.kind === "failed") {
        failedCount += 1
        recipients.push(entry.result)
        continue
      }
      const { recipient } = entry
      const attachmentId = attachments.get(recipient.room)!
      try {
        const outcome = input.mode === "steer"
          ? parseSteerOutcome(
              await send(
                steerActivePromptRequest(
                  recipient.room,
                  attachmentId,
                  recipient.agent.id,
                  activePromptsByRoom.get(recipient.room)?.get(recipient.agent.id) ?? "",
                  message,
                  [],
                  false,
                ),
              ),
            )
          : parseSubmitOutcome(
              await send(submitPromptRequest(recipient.room, attachmentId, recipient.agent.id, message, [])),
            )
        deliveredCount += 1
        recipients.push({
          ...(recipient.target ? { target: recipient.target } : {}),
          agent_id: recipient.agent.id,
          alias: recipient.agent.alias ?? null,
          room_id: recipient.room,
          ok: true,
          ...outcome,
        })
      } catch (error) {
        failedCount += 1
        const classified = classifyError(error)
        recipients.push({
          ...(recipient.target ? { target: recipient.target } : {}),
          agent_id: recipient.agent.id,
          alias: recipient.agent.alias ?? null,
          room_id: recipient.room,
          ok: false,
          status: classified.status,
          ...(classified.code ? { code: classified.code } : {}),
          error: classified.message,
        })
      }
    }
  } finally {
    for (const attachmentId of attachments.values()) {
      await send(detachFromSessionRequest(attachmentId)).catch(() => {})
    }
  }

  const status = failedCount === 0 ? "ok" : deliveredCount > 0 ? "partial" : "failed"
  return {
    mode: input.mode,
    scope,
    ...(singleRoomId ? { room_id: singleRoomId } : {}),
    status,
    recipient_count: recipients.length,
    delivered_count: deliveredCount,
    failed_count: failedCount,
    recipients,
    ...(recipients.length === 0 ? { note: "no matching recipients" } : {}),
    ...(deliveredCount === 0 && failedCount > 0 ? { error: "no recipients accepted the message" } : {}),
  }
}

export async function runAgentMessageCommand(argv: string[]): Promise<boolean> {
  if (argv[0] !== "agent" || (argv[1] !== "message" && argv[1] !== "steer")) return false
  const mode: AgentMessageMode = argv[1]
  const commandName = `agent ${mode}`
  let kernel: string | undefined
  try {
    if (wantsHelp(argv.slice(2))) { console.log(usageOf(commandName)); return true }
    const { flags, repeated, positionals } = parseArguments(commandName, argv.slice(2))
    const to = repeated.get("--to")
    const descendantsOf = flags.get("--descendants") as string | undefined
    const allRoom = flags.has("--all-room")
    const targetFlagCount = Number(Boolean(to)) + Number(Boolean(descendantsOf)) + Number(allRoom)
    if (targetFlagCount > 1) throw new CommandFailure("usage", usageOf(commandName))
    let agent: string | undefined
    let message: string
    if (targetFlagCount === 1) {
      if (positionals.length !== 1) throw new CommandFailure("usage", usageOf(commandName))
      message = positionals[0]!
    } else {
      if (positionals.length !== 2) throw new CommandFailure("usage", usageOf(commandName))
      agent = positionals[0]!
      message = positionals[1]!
    }
    kernel = flags.get("--kernel") as string | undefined
    const room = flags.get("--session") as string | undefined
    const socket = flags.get("--socket") as string | undefined
    const result = await withAgentKernel({ socket, kernel }, send =>
      runAgentMessage({ mode, agent, to, descendantsOf, allRoom, room, message }, send),
    )
    console.log(JSON.stringify(result))
    if (result.delivered_count === 0 && result.failed_count > 0) process.exitCode = 1
  } catch (error) { reportFailure(error, kernel ?? null) }
  return true
}
