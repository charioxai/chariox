// Row 524: what a waiting agent waits on, in plain words and its age. One wording for the agent tree node, the agent
// pane and the CLI listing, read from the kernel's `liveness`: nothing here guesses a reason the kernel did not give.
import type { AgentLiveness, AgentTreeNode, AgentWaitEvent, AgentWaitingOn } from "./kernel-types-runtime.js"
import { clockTime } from "./local-clock.js"

export interface WaitReasonOptions {
  /** The zone a timer's due time is shown in; the runtime's own by default. */
  readonly timeZone?: string
}

const COMMAND_WIDTH = 48
/** How long a running tool may stay silent before its wait line flags no output. */
export const TOOL_SILENT_AFTER_MS = 30_000

/** "30 s", "12 min", "1 h 30 min", "2 h", "1 d 3 h". */
export function formatWaitAge(ms: number): string {
  if (!Number.isFinite(ms)) return "0 s"
  const seconds = Math.max(0, Math.floor(ms / 1000))
  if (seconds < 60) return `${seconds} s`
  const minutes = Math.floor(seconds / 60)
  if (minutes < 60) return `${minutes} min`
  const hours = Math.floor(minutes / 60)
  if (hours < 24) return minutes % 60 === 0 ? `${hours} h` : `${hours} h ${minutes % 60} min`
  const days = Math.floor(hours / 24)
  return hours % 24 === 0 ? `${days} d` : `${days} d ${hours % 24} h`
}

const short = (command: string): string => {
  const one = command.replace(/\s+/g, " ").trim()
  return one.length > COMMAND_WIDTH ? `${one.slice(0, COMMAND_WIDTH - 1)}…` : one
}

const clock = (at: number, options: WaitReasonOptions): string | null => {
  const formatted = clockTime(at, options.timeZone)
  return formatted || null
}

/** The first thing the agent waits on: the oldest listed event, else the oldest `waiting_on`. */
type Wait = Pick<AgentWaitEvent, "kind" | "since_ms"> & { readonly text: string; readonly due_at_ms?: number | undefined; readonly resource?: AgentWaitingOn["resource"] }

const withoutNoun = (label: string, nouns: readonly string[]): string => {
  for (const noun of nouns) if (label.startsWith(`${noun} `)) return label.slice(noun.length + 1)
  return label
}

function waitOf(liveness: AgentLiveness): { readonly first: Wait; readonly more: number } | undefined {
  const events = liveness.waiting_events ?? []
  const on = liveness.waiting_on
  // A command held or paused for room is the reason the person needs. The kernel gives no identity that ties it to one
  // of the listed events, so no count of other waits is claimed beside it: the pane's wait line lists them.
  if (on && (on.kind === "command_held" || on.kind === "command_paused")) {
    return { first: { kind: on.kind, since_ms: on.since_ms, text: on.detail ?? "", due_at_ms: on.due_at_ms, resource: on.resource }, more: 0 }
  }
  if (events.length > 0) {
    const [first, ...rest] = events as [AgentWaitEvent, ...AgentWaitEvent[]]
    return { first: { kind: first.kind, since_ms: first.since_ms, text: first.label, due_at_ms: first.due_at_ms }, more: rest.length }
  }
  if (!on || on.kind === "provider") return undefined
  const noun = on.kind === "timer" ? "timer " : ""
  return { first: { kind: on.kind, since_ms: on.since_ms, text: `${noun}${on.detail ?? ""}`.trim(), due_at_ms: on.due_at_ms, resource: on.resource }, more: 0 }
}

const INTERNAL_PEER_ID = /^(?:(?:task|source|reg|wake|agent)\s+)?(?:[^/\s]+\/[^/\s]+\/(?:agent|subscription)[-_][A-Za-z0-9_-]{4,}|[^/\s]+\/[0-9a-f]{8,}\/[^/\s]+|[0-9a-f]{8,}\/(?:agent|subscription)[-_][A-Za-z0-9_-]{4,}|agent-[0-9a-f]{8,})$/i
const INTERNAL_WAIT_ID = /^(?:(?:task|source|reg|wake|agent)\s+)?(?:(?:spawn-prompt|prompt|work|task|reg|wake|agent-event|sub-reg|registration|subscription|kernel|machine)[-_][A-Za-z0-9_-]{4,}|agent-[0-9a-f]{8,}|[^/\s]+\/[^/\s]+\/(?:agent|subscription)[-_][A-Za-z0-9_-]{4,}|[^/\s]+\/[0-9a-f]{8,}\/[^/\s]+|[0-9a-f]{8,}\/(?:agent|subscription)[-_][A-Za-z0-9_-]{4,})$/i

function sourceWaitText(label: string): string {
  const raw = label.replace(/\s+/g, " ").trim()
  if (!raw) return "an event"
  if (raw.startsWith("agent ")) {
    const who = raw.slice("agent ".length).trim()
    return who && !INTERNAL_WAIT_ID.test(who) ? `reply from ${who}` : "a reply"
  }
  if (INTERNAL_WAIT_ID.test(raw)) return INTERNAL_PEER_ID.test(raw) ? "another agent" : "an event"
  const stripped = withoutNoun(raw, ["watcher", "watch", "job", "task"])
  if (!stripped || INTERNAL_WAIT_ID.test(stripped)) return INTERNAL_PEER_ID.test(stripped) ? "another agent" : "an event"
  return stripped
}

function sentence(wait: Wait, now: number, options: WaitReasonOptions): string {
  const age = formatWaitAge(now - wait.since_ms)
  switch (wait.kind) {
    // A command or process the agent yielded on runs beside it, not in its turn: the person reads it as a wait in the
    // background, never as the agent's own foreground command stuck for this long (row 1282).
    case "background_command": return `${short(withoutNoun(wait.text, ["command", "terminal"]))}, in background (${age})`
    case "command_held": return `${short(wait.text)} held for ${wait.resource ?? "room"} (${age})`
    case "command_paused": return `${short(wait.text)} paused for ${wait.resource ?? "room"} (${age})`
    case "timer": {
      const label = withoutNoun(wait.text, ["timer"])
      const due = wait.due_at_ms === undefined ? null : clock(wait.due_at_ms, options)
      const when = due === null ? age : `due ${due}`
      return label ? `timer '${label}' (${when})` : `timer (${when})`
    }
    case "declared": {
      const label = short(withoutNoun(wait.text, ["wait"]))
      const due = wait.due_at_ms === undefined ? null : clock(wait.due_at_ms, options)
      return due === null ? `${label} (${age})` : `${label} (expected ${due})`
    }
    case "card": return `${wait.text} (${age})`
    case "tool": {
      const since = clock(wait.since_ms, options)
      return since === null ? `${wait.text} (${age})` : `${wait.text} since ${since} (${age})`
    }
    case "source": return `${sourceWaitText(wait.text)} (${age})`
    case "sub_agent": return `${wait.text} (${age})`
    case "provider": return age
  }
}

/**
 * "Waiting on: <reason> (<age>)", or "stalled: no provider activity for <age>" when the provider turn is silent.
 * `undefined` when the liveness names nothing: an idle agent, or a provider turn that is only running.
 */
export function waitReasonText(liveness: AgentLiveness | undefined, now: number, options: WaitReasonOptions = {}): string | undefined {
  if (!liveness) return undefined
  if (liveness.stalled === true) {
    return liveness.last_activity_at_ms === undefined || !Number.isFinite(liveness.last_activity_at_ms) || !Number.isFinite(now)
      ? "stalled: no provider activity"
      : `stalled: no provider activity for ${formatWaitAge(now - liveness.last_activity_at_ms)}`
  }
  const wait = waitOf(liveness)
  if (!wait) return undefined
  // A tool the provider runs is work, not a wait: stay quiet for brief calls, flag long silent ones, and otherwise read "running Bash since 09:41 (20 min)".
  if (wait.first.kind === "tool" && wait.more === 0) {
    const runMs = now - wait.first.since_ms
    if (!Number.isFinite(runMs) || runMs < TOOL_SILENT_AFTER_MS) return undefined
    const quietMs = liveness.last_activity_at_ms !== undefined && Number.isFinite(liveness.last_activity_at_ms)
      ? now - Math.max(liveness.last_activity_at_ms, wait.first.since_ms)
      : undefined
    if (quietMs !== undefined && Number.isFinite(quietMs) && quietMs >= TOOL_SILENT_AFTER_MS) {
      return `Running ${short(wait.first.text || "tool")} · ${formatWaitAge(runMs)}, no output for ${formatWaitAge(quietMs)}`
    }
    return `running ${sentence(wait.first, now, options)}`
  }
  return `Waiting on: ${sentence(wait.first, now, options)}${wait.more > 0 ? `, and ${wait.more} more` : ""}`
}

/**
 * One line for a tree node: its stall or wait reason, else its state in a word. A node that is idle, ended or in
 * error says so and never claims a wait.
 */
export function agentStatusLine(node: Pick<AgentTreeNode, "state" | "liveness">, now: number, options: WaitReasonOptions = {}): string {
  if (node.state === "time_limit_ended") return "Time limit ended"
  if (node.state === "idle" || node.state === "ended" || node.state === "error") return node.state
  return waitReasonText(node.liveness, now, options) ?? node.state
}
