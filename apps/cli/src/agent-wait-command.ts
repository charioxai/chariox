import type { SendRequest } from "./kernel-files.js"
import { CommandFailure, parseArguments, usageOf, wantsHelp } from "./agent-command-table.js"
import { resolveAgentTarget } from "./agent-deadline-command.js"
import { reportFailure, withKernel } from "./kernels-command.js"
import { defaultKernelEndpoint } from "./cli-options.js"
import { LocalIpcClient } from "./ipc.js"

interface WaitEventRecord {
  readonly id: string
  readonly kind?: string
  readonly label?: string
  readonly since_ms?: number
  readonly due_at_ms?: number | null
  readonly work_id: string
  readonly wait_started_at_ms: number
  readonly cancel_wake_id?: string | null
}

type SessionStateReply = {
  SessionState?: {
    agent_activity?: Record<string, { liveness?: { waiting_events?: WaitEventRecord[] } }>
  }
}

async function listAgentWaitEvents(room: string, agentId: string, send: SendRequest): Promise<WaitEventRecord[]> {
  const reply = (await send({ GetSessionState: { session_id: room } })) as SessionStateReply
  return reply.SessionState?.agent_activity?.[agentId]?.liveness?.waiting_events ?? []
}

export async function runAgentWaitList(reference: string, room: string | undefined, send: SendRequest): Promise<unknown> {
  const target = await resolveAgentTarget(reference, room, send)
  const events = await listAgentWaitEvents(target.room, target.agent.id, send)
  return { session_id: target.room, agent_id: target.agent.id, events }
}

export async function runAgentWaitCancelOne(reference: string, wakeId: string, room: string | undefined, send: SendRequest): Promise<unknown> {
  const target = await resolveAgentTarget(reference, room, send)
  return send({ CancelAgentWake: { session_id: target.room, attachment_id: "", wake_id: wakeId } })
}

export async function runAgentWaitCancelAll(reference: string, room: string | undefined, send: SendRequest): Promise<unknown> {
  const target = await resolveAgentTarget(reference, room, send)
  const events = await listAgentWaitEvents(target.room, target.agent.id, send)
  const distinct = new Map<string, { workId: string; startedAtMs: number }>()
  for (const event of events) {
    if (!event.work_id || typeof event.wait_started_at_ms !== "number") continue
    distinct.set(`${event.work_id}@${event.wait_started_at_ms}`, {
      workId: event.work_id,
      startedAtMs: event.wait_started_at_ms,
    })
  }
  const cancelled: { work_id: string; started_at_ms: number }[] = []
  for (const wait of distinct.values()) {
    await send({
      CancelAgentWait: {
        session_id: target.room,
        attachment_id: "",
        work_id: wait.workId,
        started_at_ms: wait.startedAtMs,
      },
    })
    cancelled.push({ work_id: wait.workId, started_at_ms: wait.startedAtMs })
  }
  return { session_id: target.room, agent_id: target.agent.id, cancelled }
}

export async function runAgentSubAgentsVisibility(reference: string, hidden: boolean, room: string | undefined, send: SendRequest): Promise<unknown> {
  const target = await resolveAgentTarget(reference, room, send)
  return send({ HideSubAgents: { session_id: target.room, agent_id: target.agent.id, hidden } })
}

async function runWithEndpoint(flags: Map<string, string | boolean>, fn: (send: SendRequest) => Promise<unknown>): Promise<unknown> {
  const socket = flags.get("--socket") as string | undefined
  const kernel = flags.get("--kernel") as string | undefined
  if (socket || kernel) return withKernel({ socket, kernel, timeoutSeconds: 30 }, fn)
  const client = new LocalIpcClient(defaultKernelEndpoint(), { controlRequestRetryDeadlineMs: 0, controlResponseStallMs: 30000 })
  try { return await fn(body => client.send(body)) } finally { await client.close() }
}

export async function runAgentWaitCommand(argv: string[]): Promise<boolean> {
  if (argv[0] !== "agent") return false
  if (argv[1] === "wait") {
    let kernel: string | undefined
    try {
      const sub = argv[2]
      const rest = argv.slice(3)
      if (!sub || wantsHelp([sub])) {
        console.log([usageOf("agent wait list"), usageOf("agent wait cancel"), usageOf("agent wait cancel-all")].join("\n"))
        return true
      }
      if (sub === "list") {
        if (wantsHelp(rest)) { console.log(usageOf("agent wait list")); return true }
        const { flags, positionals } = parseArguments("agent wait list", rest)
        kernel = flags.get("--kernel") as string | undefined
        const result = await runWithEndpoint(flags, send => runAgentWaitList(positionals[0]!, flags.get("--session") as string | undefined, send))
        console.log(JSON.stringify(result))
        return true
      }
      if (sub === "cancel") {
        if (wantsHelp(rest)) { console.log(usageOf("agent wait cancel")); return true }
        const { flags, positionals } = parseArguments("agent wait cancel", rest)
        kernel = flags.get("--kernel") as string | undefined
        const result = await runWithEndpoint(flags, send => runAgentWaitCancelOne(positionals[0]!, positionals[1]!, flags.get("--session") as string | undefined, send))
        console.log(JSON.stringify(result))
        return true
      }
      if (sub === "cancel-all") {
        if (wantsHelp(rest)) { console.log(usageOf("agent wait cancel-all")); return true }
        const { flags, positionals } = parseArguments("agent wait cancel-all", rest)
        kernel = flags.get("--kernel") as string | undefined
        const result = await runWithEndpoint(flags, send => runAgentWaitCancelAll(positionals[0]!, flags.get("--session") as string | undefined, send))
        console.log(JSON.stringify(result))
        return true
      }
      throw new CommandFailure("usage", `unknown agent wait subcommand '${sub}' (expected list, cancel, or cancel-all)`)
    } catch (error) { reportFailure(error, kernel ?? null) }
    return true
  }
  if (argv[1] === "sub-agents") {
    let kernel: string | undefined
    try {
      const sub = argv[2]
      const rest = argv.slice(3)
      if (!sub || wantsHelp([sub])) {
        console.log([usageOf("agent sub-agents hide"), usageOf("agent sub-agents show")].join("\n"))
        return true
      }
      if (sub === "hide" || sub === "show") {
        const commandName = sub === "hide" ? "agent sub-agents hide" : "agent sub-agents show"
        if (wantsHelp(rest)) { console.log(usageOf(commandName)); return true }
        const { flags, positionals } = parseArguments(commandName, rest)
        kernel = flags.get("--kernel") as string | undefined
        const result = await runWithEndpoint(flags, send => runAgentSubAgentsVisibility(positionals[0]!, sub === "hide", flags.get("--session") as string | undefined, send))
        console.log(JSON.stringify(result))
        return true
      }
      throw new CommandFailure("usage", `unknown agent sub-agents subcommand '${sub}' (expected hide or show)`)
    } catch (error) { reportFailure(error, kernel ?? null) }
    return true
  }
  return false
}
