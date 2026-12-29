// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { SendRequest } from "./kernel-files.js"
import { CommandFailure, parseArguments, usageOf, wantsHelp } from "./agent-command-table.js"
import { resolveAgentTarget } from "./agent-deadline-command.js"
import { reportFailure, withAgentKernel } from "./kernels-command.js"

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

const isSubAgentWaitEvent = (event: WaitEventRecord): boolean => event.kind === "sub_agent"

export async function runAgentWaitList(reference: string, room: string | undefined, send: SendRequest): Promise<unknown> {
  const target = await resolveAgentTarget(reference, room, send)
  const events = (await listAgentWaitEvents(target.room, target.agent.id, send)).filter(event => !isSubAgentWaitEvent(event))
  return { session_id: target.room, agent_id: target.agent.id, events }
}

export async function runAgentWaitCancelOne(reference: string, wakeId: string, room: string | undefined, send: SendRequest): Promise<unknown> {
  const target = await resolveAgentTarget(reference, room, send)
  return send({ CancelAgentWake: { session_id: target.room, attachment_id: "", wake_id: wakeId } })
}

export async function runAgentWaitCancelAll(reference: string, room: string | undefined, send: SendRequest): Promise<unknown> {
  const target = await resolveAgentTarget(reference, room, send)
  const allEvents = await listAgentWaitEvents(target.room, target.agent.id, send)
  // Row 2725: never cancel sub-agent waits; when a task shares a work_id with a sub_agent wait, cancel only the task wakes.
  const sharedSubAgentKeys = new Set(
    allEvents
      .filter(event => isSubAgentWaitEvent(event) && event.work_id && typeof event.wait_started_at_ms === "number")
      .map(event => `${event.work_id}@${event.wait_started_at_ms}`),
  )
  const taskEvents = allEvents.filter(event => !isSubAgentWaitEvent(event))
  const distinctWaits = new Map<string, { workId: string; startedAtMs: number }>()
  const wakeIds = new Set<string>()
  const skipped: { id: string; label?: string; work_id: string; reason: string }[] = []
  for (const event of taskEvents) {
    const key = event.work_id && typeof event.wait_started_at_ms === "number"
      ? `${event.work_id}@${event.wait_started_at_ms}`
      : null
    if (key && sharedSubAgentKeys.has(key)) {
      if (event.cancel_wake_id) {
        wakeIds.add(event.cancel_wake_id)
      } else {
        skipped.push({
          id: event.id,
          ...(event.label ? { label: event.label } : {}),
          work_id: event.work_id,
          reason: "shared_with_sub_agent_no_wake_id",
        })
      }
      continue
    }
    if (!key) continue
    distinctWaits.set(key, {
      workId: event.work_id,
      startedAtMs: event.wait_started_at_ms,
    })
  }
  const cancelled: { work_id?: string; started_at_ms?: number; wake_id?: string }[] = []
  for (const wait of distinctWaits.values()) {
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
  for (const wakeId of wakeIds) {
    await send({
      CancelAgentWake: {
        session_id: target.room,
        attachment_id: "",
        wake_id: wakeId,
      },
    })
    cancelled.push({ wake_id: wakeId })
  }
  return {
    session_id: target.room,
    agent_id: target.agent.id,
    cancelled,
    ...(skipped.length > 0 ? { skipped } : {}),
  }
}

export async function runAgentSubAgentsVisibility(reference: string, hidden: boolean, room: string | undefined, send: SendRequest): Promise<unknown> {
  const target = await resolveAgentTarget(reference, room, send)
  return send({ HideSubAgents: { session_id: target.room, agent_id: target.agent.id, hidden } })
}

async function runWithEndpoint(flags: Map<string, string | boolean>, fn: (send: SendRequest) => Promise<unknown>): Promise<unknown> {
  const socket = flags.get("--socket") as string | undefined
  const kernel = flags.get("--kernel") as string | undefined
  return withAgentKernel({ socket, kernel, timeoutSeconds: 30 }, fn)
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
