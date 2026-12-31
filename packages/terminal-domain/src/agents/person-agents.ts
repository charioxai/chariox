// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// TEMPORARY (Landing 18, docs plan A.3/A.4): the person's agents over every machine, put together in the client from each kernel's
// Room list and Inbox. Landing 19 replaces it with the kernel's own query (`ListPersonAgents`), which answers this same shape per
// machine; the client then only adds the answers together, and this module goes.
import type { AgentSummary } from "../navigator/agents-store.js"
import { personAssistantRows, type AssistantsState } from "../navigator/assistants-store.js"
import { kernelConnectivity, kernelPresenceValue, type KernelConnectivity, type KernelsState } from "../navigator/kernels-store.js"
import type { OutlineKernel } from "../navigator/outline.js"
import type { PersonInbox } from "../notification-center/person-inbox.js"
import type { KernelId } from "../platform/kernel-link.js"
import { formatWaitAge, isInternalWaitId, isSubAgentWait, waitTaskDisplayName, type RoomLiveness, type RoomWaitingOn } from "../room/wait-reason.js"

/** Where an agent stands for the person. Working: a turn is active, whatever the agent does in it. Waiting: it ended its turn and is
 * registered for an event the kernel controls (a timer, a wake, a subscription, the person's answer on a card). Blocked: it ended in an
 * error. Done: finished and not yet seen. */
export type PersonAgentStatus = "working" | "waiting" | "blocked" | "done" | "idle"

export interface PersonAgentRow {
  readonly kernel_id: KernelId
  readonly room_id: string
  readonly agent_id: string
  readonly name: string
  readonly status: PersonAgentStatus
  readonly provider: string
  readonly worktree: AgentSummary["location"]
  /** The machine's name. */
  readonly machine: string
  readonly project: { readonly id: string; readonly name: string } | null
  readonly room_name: string
  /** What the agent does now, in one line: the question it waits on, or nothing to add to its status. */
  readonly activity_line: string | null
  /** What the agent waits on when `status === "waiting"`, with start time for elapsed display. */
  readonly waiting_on?: RoomWaitingOn | null
  /** The last thing it said, when this client holds it. */
  readonly last_said: string | null
  readonly last_active_ms: number | null
  /** Out of its Room's panes by the person; its work goes on. */
  readonly hidden: boolean
  /** Its machine cannot be reached (the one connection-status source says so): the row stays, with what was last known. */
  readonly unreachable: boolean
  /** The machine's connectivity from the one `kernelConnectivity` derivation, shared with every machine dot. */
  readonly connectivity?: KernelConnectivity | null
}

/** Start's totals. Hidden agents and agents on an unreachable machine are not counted: nothing known of them now is true. */
export interface PersonAgentTotals {
  readonly working: number
  /** Between turns and registered for a kernel event: timers, processes, sub-agents, the person's answer on a card. */
  readonly waiting: number
  /** Ended in an error. */
  readonly blocked: number
  /** Finished and not yet seen. */
  readonly done: number
  readonly idle: number
}

/** Every place the person has, in the outline's stable order, with agents or not: what the filters offer and the group headers name, so a
 * Room nobody works in yet (a shared Room before its first agent) and a Project with no Room are still reachable from the panel. */
export interface PersonAgentGroups {
  readonly machines: readonly { readonly id: KernelId; readonly name: string }[]
  readonly projects: readonly { readonly kernel_id: KernelId; readonly id: string; readonly name: string }[]
  readonly rooms: readonly { readonly kernel_id: KernelId; readonly room_id: string; readonly name: string; readonly project_id: string | null }[]
}

export interface PersonAgents {
  readonly rows: readonly PersonAgentRow[]
  readonly totals: PersonAgentTotals
  readonly groups: PersonAgentGroups
}

export interface PersonAgentsInput {
  readonly outline: readonly OutlineKernel[]
  readonly kernels: KernelsState
  /** Each machine's Inbox: its open needs-you cards say which agents wait on the person. */
  readonly inboxes: ReadonlyMap<KernelId, PersonInbox>
  /** Assistants hosted in hidden Rooms per machine; counted alongside Room agents under the same rules. */
  readonly assistants?: AssistantsState | undefined
  /** The last thing each agent said, by `kernel/room/agent`, where this client holds the Room's view. */
  readonly said?: ReadonlyMap<string, { readonly text: string; readonly atMs: number }>
}

const WAIT_LABEL_WIDTH = 36

const trimWaitLabel = (text: string): string => {
  const one = text.replace(/\s+/g, " ").trim()
  return one.length > WAIT_LABEL_WIDTH ? `${one.slice(0, WAIT_LABEL_WIDTH - 1)}…` : one
}

const stripWaitPrefix = (text: string, prefixes: readonly string[]): string => {
  for (const prefix of prefixes) if (text.startsWith(`${prefix} `)) return text.slice(prefix.length + 1)
  return text
}

/** Plain-words wait status for the Room sidebar: "Waiting" when waiting only on sub-agents, or "Waiting for <task> · <age>" matching the pane's Waiting row, never leaking internal IDs. */
export function roomAgentWaitText(liveness: RoomLiveness | null | undefined, fallbackWaitingOn: RoomWaitingOn | null | undefined, now: number): string {
  const on = liveness?.waitingOn ?? fallbackWaitingOn ?? null
  if (on && (on.kind === "command_held" || on.kind === "command_paused")) {
    return waitingForText(on, now)
  }
  const events = liveness?.events ?? []
  if (events.length > 0) {
    const taskEvents = events.filter(event => !isSubAgentWait(event))
    if (taskEvents.length > 0) {
      const first = taskEvents[0]!
      return `Waiting for ${trimWaitLabel(waitTaskDisplayName(first))} · ${formatWaitAge(now - first.sinceMs)}`
    }
    return "Waiting"
  }
  return waitingForText(on, now)
}

/** Plain-words wait status with elapsed time for the agents list: "Waiting for <what> · <age>", or "Waiting" when waiting only on sub-agents or no detail is known. */
export function waitingForText(waitingOn: RoomWaitingOn | null | undefined, now: number): string {
  if (!waitingOn || waitingOn.kind === "provider" || waitingOn.kind === "sub_agent") return "Waiting"
  const age = formatWaitAge(now - waitingOn.sinceMs)
  const raw = waitingOn.detail?.trim() ?? ""
  if (isInternalWaitId(raw)) return "Waiting"
  let what: string
  switch (waitingOn.kind) {
    case "background_command":
      what = trimWaitLabel(stripWaitPrefix(raw, ["command", "terminal"])) || "command"
      break
    case "command_held":
      what = `${trimWaitLabel(raw) || "command"} (held for ${waitingOn.resource ?? "room"})`
      break
    case "command_paused":
      what = `${trimWaitLabel(raw) || "command"} (paused for ${waitingOn.resource ?? "room"})`
      break
    case "timer": {
      const cleaned = stripWaitPrefix(raw, ["timer"])
      if (isInternalWaitId(cleaned)) return "Waiting"
      what = trimWaitLabel(cleaned) || "timer"
      break
    }
    case "declared": {
      const cleaned = stripWaitPrefix(raw, ["wait"])
      if (isInternalWaitId(cleaned)) return "Waiting"
      what = trimWaitLabel(cleaned) || "event"
      break
    }
    case "card":
      what = trimWaitLabel(raw) || "approval"
      break
    case "tool":
      what = trimWaitLabel(raw) || "tool"
      break
    case "source": {
      const cleaned = stripWaitPrefix(raw, ["watcher", "watch", "job", "task"])
      if (isInternalWaitId(cleaned)) return "Waiting"
      what = raw.startsWith("agent ") ? `reply from ${trimWaitLabel(raw.slice("agent ".length))}` : (trimWaitLabel(cleaned) || "event")
      break
    }
  }
  return `Waiting for ${what} · ${age}`
}

export const personAgentKey = (row: Pick<PersonAgentRow, "kernel_id" | "room_id" | "agent_id">): string => `${row.kernel_id}/${row.room_id}/${row.agent_id}`

export const noPersonAgents: PersonAgents = { rows: [], totals: { working: 0, waiting: 0, blocked: 0, done: 0, idle: 0 }, groups: { machines: [], projects: [], rooms: [] } }

function statusOf(agent: AgentSummary, card: boolean): PersonAgentStatus {
  // The Room list's status is already `agentStatusState` of what the kernel reports; only the names differ. A card the person has not
  // answered is a kernel event the agent waits on once its turn ended; a turn that is still active is working whatever it asks.
  switch (agent.status) {
    case "error": return "blocked"
    case "working": return "working"
    case "unread": return card ? "waiting" : "done"
    case "waiting": return "waiting"
    default: return card ? "waiting" : "idle"
  }
}

function askingByKernelFromInboxes(inboxes: ReadonlyMap<KernelId, PersonInbox>): Map<KernelId, Map<string, string>> {
  const result = new Map<KernelId, Map<string, string>>()
  for (const [kernelId, inbox] of inboxes) {
    const asking = new Map<string, string>()
    for (const card of inbox.cards ?? []) {
      if (card.kind !== "needs_you") continue
      // Blocked-work question cards (`work-blocked-...`) carry the waiting agent in `related_agent_id`
      // (and `origin.agentId`) while `shownInAgentId` names the pane where the card renders (e.g. a
      // parent Assistant showing a helper's card). Prefer the actual waiting agent before display fallback.
      const askingAgentId =
        card.interaction.agentId
        ?? card.interaction.relatedAgentId
        ?? card.origin?.agentId
        ?? card.interaction.shownInAgentId
      if (askingAgentId && !asking.has(`${card.roomId}/${askingAgentId}`)) asking.set(`${card.roomId}/${askingAgentId}`, card.interaction.title)
    }
    if (asking.size > 0) result.set(kernelId, asking)
  }
  return result
}

function tallyStatus(
  totals: { working: number; waiting: number; blocked: number; done: number; idle: number },
  status: PersonAgentStatus,
  hasCard: boolean,
): void {
  switch (status) {
    case "working": totals.working += 1; break
    case "waiting": totals.waiting += 1; break
    case "blocked": totals.blocked += 1; break
    case "done": if (hasCard) totals.waiting += 1; else totals.done += 1; break
    default: if (hasCard) totals.waiting += 1; else totals.idle += 1; break
  }
}

/**
 * The one agent-count rule shared by desktop and phone (Start button, switcher, top bar, and agents panel).
 * Counts every non-hidden Room agent plus every Assistant (whose thread Room is hidden) on reachable machines.
 */
export function personAgentTotals({
  outline,
  kernels,
  inboxes,
  assistants,
}: Pick<PersonAgentsInput, "outline" | "kernels" | "inboxes" | "assistants">): PersonAgentTotals {
  const hasAssistants = assistants !== undefined && Object.values(assistants).some(list => list.length > 0)
  if (outline.length === 0 && !hasAssistants) return noPersonAgents.totals
  if (!hasAssistants && !outline.some(kernel => kernel.roomList.state !== "loading" || kernel.projects.length > 0)) {
    return noPersonAgents.totals
  }
  const askingByKernel = askingByKernelFromInboxes(inboxes)
  const counted = new Set<string>()
  const totals = { working: 0, waiting: 0, blocked: 0, done: 0, idle: 0 }

  for (const kernel of outline) {
    const item = kernels.byId[kernel.id]
    if (item && kernelPresenceValue(item).state === "offline") continue
    const asking = askingByKernel.get(kernel.id)
    for (const project of kernel.projects) {
      for (const { room, agents } of project.rooms) {
        for (const agent of agents) {
          if (agent.hidden) continue
          counted.add(`${kernel.id}/${room.id}/${agent.id}`)
          const hasCard = asking?.has(`${room.id}/${agent.id}`) ?? false
          tallyStatus(totals, statusOf(agent, hasCard), hasCard)
        }
      }
    }
  }

  if (assistants) {
    for (const row of personAssistantRows(assistants, kernels)) {
      const item = kernels.byId[row.kernel_id]
      if (row.unreachable || (item && kernelPresenceValue(item).state === "offline")) continue
      if (row.session_id && row.agent_id) {
        const key = `${row.kernel_id}/${row.session_id}/${row.agent_id}`
        if (counted.has(key)) continue
        counted.add(key)
      }
      const hasCard = Boolean(row.session_id && row.agent_id && askingByKernel.get(row.kernel_id)?.has(`${row.session_id}/${row.agent_id}`))
      tallyStatus(totals, row.status, hasCard)
    }
  }

  return totals
}

export function personAgents({ outline, kernels, inboxes, assistants, said = new Map() }: PersonAgentsInput): PersonAgents {
  const rows: PersonAgentRow[] = []
  const machines: { id: KernelId; name: string }[] = []
  const projects: { kernel_id: KernelId; id: string; name: string }[] = []
  const rooms: { kernel_id: KernelId; room_id: string; name: string; project_id: string | null }[] = []
  const askingByKernel = askingByKernelFromInboxes(inboxes)
  for (const kernel of outline) {
    const item = kernels.byId[kernel.id]
    const connectivity = item ? kernelConnectivity(item) : kernel.connectivity
    const unreachable = item ? kernelPresenceValue(item).state === "offline" : false
    const asking = askingByKernel.get(kernel.id)
    let listed = false
    for (const project of kernel.projects) {
      if (project.id !== null) { listed = true; projects.push({ kernel_id: kernel.id, id: project.id, name: project.name }) }
      for (const { room, agents } of project.rooms) {
        listed = true
        rooms.push({ kernel_id: kernel.id, room_id: room.id, name: room.title, project_id: project.id })
        for (const agent of agents) {
          const question = asking?.get(`${room.id}/${agent.id}`) ?? null
          const status = statusOf(agent, question !== null)
          const last = said.get(`${kernel.id}/${room.id}/${agent.id}`) ?? null
          rows.push({
            kernel_id: kernel.id, room_id: room.id, agent_id: agent.id, name: agent.name, status, provider: agent.provider ?? "",
            worktree: agent.location, machine: kernel.name, project: project.id === null ? null : { id: project.id, name: project.name }, room_name: room.title,
            activity_line: question, waiting_on: status === "waiting" ? (agent.waitingOn ?? null) : null, last_said: last?.text ?? null,
            last_active_ms: Math.max(last?.atMs ?? 0, agent.lastPromptAtMs ?? 0, agent.createdAtMs ?? 0) || null,
            hidden: agent.hidden, unreachable, connectivity,
          })
        }
      }
    }
    if (listed) machines.push({ id: kernel.id, name: kernel.name })
  }
  return {
    rows,
    totals: personAgentTotals({ outline, kernels, inboxes, assistants }),
    groups: { machines, projects, rooms },
  }
}
