// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 524: what a waiting agent waits on, in plain words and its age, read from the kernel's `liveness`. The wording
// is the OSS client's (kernel-client wait-reason.ts), cell for cell: the tree node, the pane and the CLI say the same.

export type RoomWaitKind = "provider" | "background_command" | "timer" | "declared" | "source" | "sub_agent" | "command_paused" | "command_held" | "card" | "tool"

/** What the kernel says the agent waits on, the oldest of its events. */
export interface RoomWaitingOn {
  readonly kind: RoomWaitKind
  readonly detail?: string
  readonly resource?: "memory" | "disk"
  readonly sinceMs: number
  readonly dueAtMs?: number
}

/** One event a waiting agent's task would wake on, as the wait line and the wait reason read it. */
export interface RoomWaitEventReason {
  readonly id?: string
  readonly kind: RoomWaitKind
  readonly label: string
  readonly sinceMs: number
  readonly dueAtMs?: number
}

/** One thing a person's Stop of the agent ends besides its turn; a sub-agent's label reads "sub-agent <name>". */
export interface RoomStopTarget {
  readonly kind: "sub_agent" | "command" | "terminal" | "job" | "timer" | "declared" | "source"
  readonly label: string
}

export interface RoomLiveness {
  readonly lastActivityAtMs?: number
  readonly stalled: boolean
  readonly waitingOn?: RoomWaitingOn
  readonly events: readonly RoomWaitEventReason[]
  /** What the kernel says a Stop of the agent ends besides its turn; absent when nothing. */
  readonly stopEnds?: readonly RoomStopTarget[]
}

const record = (value: unknown): Record<string, unknown> | null => typeof value === "object" && value !== null && !Array.isArray(value) ? value as Record<string, unknown> : null
export const roomWaitKinds: readonly RoomWaitKind[] = ["provider", "background_command", "timer", "declared", "source", "sub_agent", "command_paused", "command_held", "card", "tool"]
const roomWaitKindSet = new Set<string>(roomWaitKinds)
const kindOf = (value: unknown): RoomWaitKind | null => typeof value === "string" && roomWaitKindSet.has(value) ? value as RoomWaitKind : null
const instant = (value: unknown): number | undefined => typeof value === "number" && Number.isFinite(value) ? value : undefined
const stopKinds: readonly RoomStopTarget["kind"][] = ["sub_agent", "command", "terminal", "job", "timer", "declared", "source"]
const stopKindSet = new Set<string>(stopKinds)
const stopTargets = (raw: unknown): RoomStopTarget[] => (Array.isArray(raw) ? raw : []).flatMap((item): RoomStopTarget[] => {
  const target = record(item)
  return target && typeof target.kind === "string" && stopKindSet.has(target.kind) && typeof target.label === "string" ? [{ kind: target.kind as RoomStopTarget["kind"], label: target.label }] : []
})

/** The kernel's `liveness` of an agent or tree node; undefined while it names nothing. */
export function readLiveness(raw: unknown): RoomLiveness | undefined {
  const liveness = record(raw)
  if (!liveness) return undefined
  const on = record(liveness.waiting_on)
  const onKind = kindOf(on?.kind), onSince = instant(on?.since_ms)
  const detail = typeof on?.detail === "string" ? on.detail : undefined
  const due = instant(on?.due_at_ms)
  const resource = on?.resource === "memory" || on?.resource === "disk" ? on.resource : undefined
  const waitingOn: RoomWaitingOn | undefined = on && onKind && onSince !== undefined
    ? { kind: onKind, sinceMs: onSince, ...(detail ? { detail } : {}), ...(resource ? { resource } : {}), ...(due !== undefined ? { dueAtMs: due } : {}) }
    : undefined
  const events = (Array.isArray(liveness.waiting_events) ? liveness.waiting_events : []).flatMap((item): RoomWaitEventReason[] => {
    const event = record(item), kind = kindOf(event?.kind), since = instant(event?.since_ms)
    if (!event || !kind || since === undefined || typeof event.label !== "string") return []
    const eventDue = instant(event.due_at_ms)
    const id = typeof event.id === "string" && event.id ? event.id : undefined
    return [{ ...(id ? { id } : {}), kind, label: event.label, sinceMs: since, ...(eventDue !== undefined ? { dueAtMs: eventDue } : {}) }]
  })
  const last = instant(liveness.last_activity_at_ms)
  const stalled = liveness.stalled === true
  const stopEnds = stopTargets(liveness.stop_ends)
  if (!waitingOn && events.length === 0 && !stalled && stopEnds.length === 0 && last === undefined) return undefined
  return { stalled, events, ...(waitingOn ? { waitingOn } : {}), ...(last !== undefined ? { lastActivityAtMs: last } : {}), ...(stopEnds.length ? { stopEnds } : {}) }
}

export interface WaitReasonOptions {
  /** The zone a timer's due time is shown in; the runtime's own by default. */
  readonly timeZone?: string
}

const COMMAND_WIDTH = 48
/** How long a running tool may stay silent before its wait line and step row flag no output. */
export const TOOL_SILENT_AFTER_MS = 30_000

/** "30 s", "12 min", "1 h 30 min", "2 h", "1 d 3 h". */
export function formatWaitAge(ms: number): string {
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

const clockFormatters = new Map<string, Intl.DateTimeFormat>()
const MAX_CLOCK_FORMATTERS = 16

const clock = (at: number, options: WaitReasonOptions): string => {
  const key = options.timeZone ?? ""
  let formatter = clockFormatters.get(key)
  if (!formatter) {
    formatter = new Intl.DateTimeFormat("en-GB", { hour: "2-digit", minute: "2-digit", hourCycle: "h23", ...(options.timeZone ? { timeZone: options.timeZone } : {}) })
    if (clockFormatters.size >= MAX_CLOCK_FORMATTERS) clockFormatters.delete(clockFormatters.keys().next().value!)
    clockFormatters.set(key, formatter)
  }
  return formatter.format(at)
}

interface Wait { readonly kind: RoomWaitKind; readonly sinceMs: number; readonly text: string; readonly dueAtMs?: number | undefined; readonly resource?: "memory" | "disk" | undefined }

const withoutNoun = (label: string, nouns: readonly string[]): string => {
  for (const noun of nouns) if (label.startsWith(`${noun} `)) return label.slice(noun.length + 1)
  return label
}

function waitOf(liveness: RoomLiveness): { readonly first: Wait; readonly more: number } | undefined {
  const on = liveness.waitingOn
  // A command held or paused for room is the reason the person needs. The kernel gives no identity that ties it to one
  // of the listed events, so no count of other waits is claimed beside it: the pane's wait line lists them.
  if (on && (on.kind === "command_held" || on.kind === "command_paused")) {
    return { first: { kind: on.kind, sinceMs: on.sinceMs, text: on.detail ?? "", dueAtMs: on.dueAtMs, resource: on.resource }, more: 0 }
  }
  const first = liveness.events[0]
  if (first) return { first: { kind: first.kind, sinceMs: first.sinceMs, text: first.label, dueAtMs: first.dueAtMs }, more: liveness.events.length - 1 }
  if (!on || on.kind === "provider") return undefined
  const noun = on.kind === "timer" ? "timer " : ""
  return { first: { kind: on.kind, sinceMs: on.sinceMs, text: `${noun}${on.detail ?? ""}`.trim(), dueAtMs: on.dueAtMs, resource: on.resource }, more: 0 }
}

function sentence(wait: Wait, now: number, options: WaitReasonOptions): string {
  const age = formatWaitAge(now - wait.sinceMs)
  switch (wait.kind) {
    // A command or process the agent yielded on runs beside it, not in its turn: the person reads it as a wait in the
    // background, never as the agent's own foreground command stuck for this long (row 1282).
    case "background_command": return `${short(withoutNoun(wait.text, ["command", "terminal"]))}, in background (${age})`
    case "command_held": return `${short(wait.text)} held for ${wait.resource ?? "room"} (${age})`
    case "command_paused": return `${short(wait.text)} paused for ${wait.resource ?? "room"} (${age})`
    case "timer": {
      const label = withoutNoun(wait.text, ["timer"])
      const when = wait.dueAtMs === undefined ? age : `due ${clock(wait.dueAtMs, options)}`
      return label ? `timer '${label}' (${when})` : `timer (${when})`
    }
    case "declared": {
      const label = short(withoutNoun(wait.text, ["wait"]))
      return wait.dueAtMs === undefined ? `${label} (${age})` : `${label} (expected ${clock(wait.dueAtMs, options)})`
    }
    case "card": return `${wait.text} (${age})`
    case "tool": return `${short(wait.text) || "step"} since ${clock(wait.sinceMs, options)} (${age})`
    case "source": return wait.text.startsWith("agent ") ? `reply from ${wait.text.slice("agent ".length)} (${age})` : `${wait.text} (${age})`
    case "sub_agent": return `${wait.text} (${age})`
    case "provider": return age
  }
}

function toolQuietMs(liveness: RoomLiveness, sinceMs: number, now: number): number | undefined {
  if (liveness.lastActivityAtMs === undefined) return undefined
  const quietMs = now - Math.max(liveness.lastActivityAtMs, sinceMs)
  return quietMs >= TOOL_SILENT_AFTER_MS ? quietMs : undefined
}

/**
 * "Waiting on: <reason> (<age>)", "Running <tool> · <age>, no output for <quiet>", or "stalled: no provider activity for <age>".
 * `undefined` when the liveness names nothing: an idle agent, a brief tool call, or a provider turn that is only running.
 */
export function waitReasonText(liveness: RoomLiveness | undefined, now: number, options: WaitReasonOptions = {}): string | undefined {
  if (!liveness) return undefined
  if (liveness.stalled) {
    return liveness.lastActivityAtMs === undefined
      ? "stalled: no provider activity"
      : `stalled: no provider activity for ${formatWaitAge(now - liveness.lastActivityAtMs)}`
  }
  const wait = waitOf(liveness)
  if (!wait) return undefined
  if (wait.first.kind === "tool" && wait.more === 0) {
    const runMs = now - wait.first.sinceMs
    if (runMs < TOOL_SILENT_AFTER_MS) return undefined
    const quietMs = toolQuietMs(liveness, wait.first.sinceMs, now)
    if (quietMs !== undefined) {
      return `Running ${short(wait.first.text) || "step"} · ${formatWaitAge(runMs)}, no output for ${formatWaitAge(quietMs)}`
    }
    return `running ${sentence(wait.first, now, options)}`
  }
  return `Waiting on: ${sentence(wait.first, now, options)}${wait.more > 0 ? `, and ${wait.more} more` : ""}`
}

/** Concise live wait/silence hint shown beside the active running step row in the agent pane. */
export function runningStepWaitNote(liveness: RoomLiveness | undefined, now: number): string | undefined {
  if (!liveness) return undefined
  if (liveness.stalled) {
    return liveness.lastActivityAtMs === undefined
      ? "no provider activity"
      : `no output for ${formatWaitAge(now - liveness.lastActivityAtMs)}`
  }
  const on = liveness.waitingOn
  if (!on) return undefined
  if (on.kind === "command_held") return `held for ${on.resource ?? "room"} · ${formatWaitAge(now - on.sinceMs)}`
  if (on.kind === "command_paused") return `paused for ${on.resource ?? "room"} · ${formatWaitAge(now - on.sinceMs)}`
  if (on.kind === "card" && on.detail) return `waiting on ${short(on.detail)} · ${formatWaitAge(now - on.sinceMs)}`
  if (on.kind === "tool") {
    const quietMs = toolQuietMs(liveness, on.sinceMs, now)
    if (quietMs !== undefined) return `no output for ${formatWaitAge(quietMs)}`
  }
  return undefined
}

const INTERNAL_WAIT_ID = /^(?:(?:task|source|reg|wake)\s+)?(?:spawn-prompt|prompt|work|task|reg|wake|agent-event|sub-reg|registration)[-_][A-Za-z0-9_-]{4,}$/i

/** True when a wait label is an internal kernel identifier (e.g. `spawn-prompt-agent-...`, `reg-...`) rather than a person-facing name. */
export function isInternalWaitId(text: string): boolean {
  return INTERNAL_WAIT_ID.test(text.trim())
}

const fallbackWaitNoun = (kind: RoomWaitKind): string => {
  switch (kind) {
    case "timer": return "a timer"
    case "background_command":
    case "command_held":
    case "command_paused": return "a command"
    case "card": return "your answer"
    case "tool": return "a tool"
    case "sub_agent": return "a sub-agent"
    case "declared":
    case "source":
    case "provider": return "an event"
  }
}

/** Single person-facing task/event name shared across the pane Waiting row, its open list, and the Room list.
 *  Strips redundant kind prefixes ("timer ", "command ", "watcher ", "job ") and never leaks internal kernel IDs. */
export function waitTaskDisplayName(event: Pick<RoomWaitEventReason, "kind" | "label">): string {
  const raw = event.label.replace(/\s+/g, " ").trim()
  if (!raw || INTERNAL_WAIT_ID.test(raw)) return fallbackWaitNoun(event.kind)
  if (event.kind === "source" && raw.startsWith("agent ")) {
    const who = raw.slice("agent ".length).trim()
    return who && !INTERNAL_WAIT_ID.test(who) ? `reply from ${who}` : "a reply"
  }
  const prefixes: readonly string[] = event.kind === "timer" ? ["timer"]
    : event.kind === "background_command" ? ["command", "terminal"]
    : event.kind === "declared" ? ["wait"]
    : event.kind === "source" ? ["watcher", "watch", "job", "task"]
    : []
  let stripped = raw
  for (const prefix of prefixes) {
    const lower = stripped.toLowerCase()
    if (lower === prefix) return prefix === "watch" || prefix === "watcher" ? "a watch" : prefix === "job" ? "a job" : fallbackWaitNoun(event.kind)
    if (lower.startsWith(`${prefix} `)) {
      stripped = stripped.slice(prefix.length + 1).trim()
      break
    }
  }
  if ((stripped.startsWith("'") && stripped.endsWith("'")) || (stripped.startsWith('"') && stripped.endsWith('"'))) {
    stripped = stripped.slice(1, -1).trim()
  }
  if (!stripped || INTERNAL_WAIT_ID.test(stripped)) return fallbackWaitNoun(event.kind)
  return stripped
}

/** Row 2725: whether a wait event represents a sub-agent wait (filtered strictly by kind, never by label prefix). */
export function isSubAgentWait(event: { readonly kind?: RoomWaitKind | undefined }): boolean {
  return event.kind === "sub_agent"
}

/** Row 2725: liveness with sub-agent waits omitted, so the agent pane's Waiting row holds only tasks and disappears when an agent waits only on sub-agents. */
export function livenessWithoutSubAgents(liveness: RoomLiveness | undefined): RoomLiveness | undefined {
  if (!liveness) return undefined
  const events = liveness.events.filter(event => !isSubAgentWait(event))
  const waitingOn = liveness.waitingOn && isSubAgentWait(liveness.waitingOn) ? undefined : liveness.waitingOn
  if (events.length === liveness.events.length && waitingOn === liveness.waitingOn) return liveness
  if (!liveness.stalled && events.length === 0 && !waitingOn && !liveness.stopEnds?.length && liveness.lastActivityAtMs === undefined) return undefined
  return {
    stalled: liveness.stalled,
    events,
    ...(waitingOn ? { waitingOn } : {}),
    ...(liveness.lastActivityAtMs !== undefined ? { lastActivityAtMs: liveness.lastActivityAtMs } : {}),
    ...(liveness.stopEnds?.length ? { stopEnds: liveness.stopEnds } : {}),
  }
}

/** Liveness with cards already displayed in the same pane omitted, so a pending card does not repeat as a Waiting row below itself. */
export function livenessWithoutShownCards(liveness: RoomLiveness | undefined, shownInteractionIds: ReadonlySet<string>): RoomLiveness | undefined {
  if (!liveness || shownInteractionIds.size === 0) return liveness
  const events = liveness.events.filter(event => event.kind !== "card" || (event.id !== undefined && !shownInteractionIds.has(event.id)))
  const waitingOn = liveness.waitingOn?.kind === "card" && !events.some(event => event.kind === "card") ? undefined : liveness.waitingOn
  if (!liveness.stalled && events.length === 0 && !waitingOn && !liveness.stopEnds?.length && liveness.lastActivityAtMs === undefined) return undefined
  return {
    stalled: liveness.stalled,
    events,
    ...(waitingOn ? { waitingOn } : {}),
    ...(liveness.lastActivityAtMs !== undefined ? { lastActivityAtMs: liveness.lastActivityAtMs } : {}),
    ...(liveness.stopEnds?.length ? { stopEnds: liveness.stopEnds } : {}),
  }
}

/** Concise current activity for the running turn's clock: names a running tool, wait, or stall in plain words instead of bare "Working". Sub-agent waits belong in the Agents stripe, never the turn clock. */
export function liveActivityStep(liveness: RoomLiveness | undefined): string | undefined {
  const tasksOnly = livenessWithoutSubAgents(liveness)
  if (!tasksOnly) return undefined
  if (tasksOnly.stalled) return "Stalled"
  const wait = waitOf(tasksOnly)?.first
  if (!wait) return undefined
  switch (wait.kind) {
    case "tool": {
      const label = short(wait.text)
      return label ? `Running ${label}` : "Running step"
    }
    case "background_command": {
      const label = short(withoutNoun(wait.text, ["command", "terminal"]))
      return label ? `Waiting on ${label}` : "Waiting on background command"
    }
    case "command_held": {
      const label = short(wait.text)
      return label ? `${label} held for ${wait.resource ?? "room"}` : `Command held for ${wait.resource ?? "room"}`
    }
    case "command_paused": {
      const label = short(wait.text)
      return label ? `${label} paused for ${wait.resource ?? "room"}` : `Command paused for ${wait.resource ?? "room"}`
    }
    case "timer": {
      const label = short(withoutNoun(wait.text, ["timer"]))
      return label ? `Waiting on timer '${label}'` : "Waiting on timer"
    }
    case "declared": {
      const label = short(withoutNoun(wait.text, ["wait"]))
      return label ? `Waiting on ${label}` : "Waiting"
    }
    case "source": {
      if (wait.text.startsWith("agent ")) {
        const who = short(wait.text.slice("agent ".length))
        return who ? `Waiting on reply from ${who}` : "Waiting on reply"
      }
      const label = short(wait.text)
      return label ? `Waiting on ${label}` : "Waiting"
    }
    case "sub_agent":
      return undefined
    case "card": {
      const label = short(wait.text)
      return label || "Waiting for your answer"
    }
    case "provider": return undefined
  }
}

/** How long a working agent has been quiet: "last activity 3 min ago", once a minute has passed; `undefined` before, or when the kernel gave no time. */
export function lastActivityText(liveness: RoomLiveness | undefined, now: number): string | undefined {
  const at = liveness?.lastActivityAtMs
  if (at === undefined || now - at < 60_000) return undefined
  return `last activity ${formatWaitAge(now - at)} ago`
}

/** One line for a tree node: its stall or wait reason, else its state in a word; an idle, ended or failed node never claims a wait. */
export function agentStatusLine(node: { readonly state: string; readonly liveness?: RoomLiveness | undefined }, now: number, options: WaitReasonOptions = {}): string {
  if (node.state === "time_limit_ended") return "Time limit ended"
  if (node.state === "idle" || node.state === "ended" || node.state === "error") return node.state
  return waitReasonText(node.liveness, now, options) ?? node.state
}
