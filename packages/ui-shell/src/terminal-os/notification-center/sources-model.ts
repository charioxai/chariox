// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// NC-13 / NC-16 / NC-18: the Sources tab as data. One row per watcher, read from the kernel it runs on;
// the person sees what it watches and how it is doing, never its script or an error text.
import { formatElapsed } from "@chariox/terminal-domain"
import type { KernelId, OutlineKernel, OutlineRoom } from "@chariox/terminal-domain"
import { type WatcherHealth, type WatcherMode, type WatcherSummary, type WorkflowNotificationSubscription } from "@chariox/kernel-client/notifications"

export type SourceAction = "fix" | "check" | "pause" | "resume" | "change" | "remove"
export const sourceActionLabels: Record<SourceAction, string> = { fix: "Fix", check: "Check now", pause: "Pause", resume: "Resume", change: "Change", remove: "Remove" }

export interface SourceRow {
  readonly id: string
  readonly kernelId: KernelId
  readonly watcher: WatcherSummary
  readonly name: string
  readonly sentence: string
  readonly runsOn: string
  readonly checked: string
  readonly lastFired: string
  readonly subscribers: string
  readonly madeBy: string
  readonly health: string
  readonly problem: boolean
  readonly actions: readonly SourceAction[]
}

/** "every 30 min", "every hour": how often a poll runs, in words. */
export function everyText(mode: WatcherMode): string {
  if (mode === "stream") return "live"
  const seconds = mode.poll.every_s
  if (seconds % 3600 === 0) return seconds === 3600 ? "every hour" : `every ${seconds / 3600} hours`
  if (seconds % 60 === 0) return seconds === 60 ? "every minute" : `every ${seconds / 60} min`
  return `every ${seconds} s`
}

const capital = (text: string) => text.charAt(0).toUpperCase() + text.slice(1)

export function checkedText(watcher: WatcherSummary, now: number): string {
  if (watcher.state === "draft") return "Not turned on"
  if (watcher.state === "paused") return "Paused"
  const every = capital(everyText(watcher.manifest.mode))
  if (watcher.manifest.mode === "stream") return every
  return `${every} · ${watcher.last_check_ms === null ? "not yet" : `${formatElapsed(watcher.last_check_ms, now)} ago`}`
}

/** What went wrong in the person's words; the error output stays with the agent that repairs it. */
export function healthText(health: WatcherHealth): string {
  switch (health.state) {
    case "ok": return "OK"
    case "failing": return health.reason === "No reading reported" ? "Stopped working · Couldn’t read the source" : "Stopped working"
    case "gap": return "Missed its checks"
    case "noisy": return "Noisy: slowed to 1 a minute"
  }
}

/** The machine a kernel runs on, as the sidebar names it. */
export function kernelName(outline: readonly OutlineKernel[], kernelId: string): string {
  const kernel = outline.find(entry => entry.id === kernelId)
  return kernel?.machineName ?? kernel?.name ?? "Unknown machine"
}

function indexOutline(outline: readonly OutlineKernel[]): { readonly kernelNames: ReadonlyMap<string, string>; readonly roomsById: ReadonlyMap<string, OutlineRoom> } {
  const kernelNames = new Map<string, string>()
  const roomsById = new Map<string, OutlineRoom>()
  for (const kernel of outline) {
    if (!kernelNames.has(kernel.id)) kernelNames.set(kernel.id, kernel.machineName ?? kernel.name)
    for (const project of kernel.projects) {
      for (const entry of project.rooms) {
        if (!roomsById.has(entry.room.id)) roomsById.set(entry.room.id, entry)
      }
    }
  }
  return { kernelNames, roomsById }
}

function formatSubscriberNames(roomsById: ReadonlyMap<string, OutlineRoom>, matched: readonly WorkflowNotificationSubscription[]): string {
  if (matched.length === 0) return "None"
  const names = new Set<string>()
  for (const row of matched) {
    const room = roomsById.get(row.session_id)
    if (row.target_kind === "workflow_endpoint") names.add(room?.workflows.find(workflow => workflow.id === row.workflow_id)?.name ?? "A workflow")
    else names.add(room?.agents.find(agent => agent.id === row.agent_id)?.name ?? "An agent")
  }
  return [...names].join(", ") || "None"
}

function formatCreatorName(roomsById: ReadonlyMap<string, OutlineRoom>, watcher: WatcherSummary): string {
  if (watcher.creator_agent_id === null) return "You"
  const room = roomsById.get(watcher.session_id)
  return room?.agents.find(agent => agent.id === watcher.creator_agent_id)?.name ?? "An agent"
}

/** Who follows a source: the names of the agents and workflows subscribed to it. */
export function subscriberNames(outline: readonly OutlineKernel[], subscriptions: readonly WorkflowNotificationSubscription[], watcher: WatcherSummary): string {
  const matched = subscriptions.filter(row => row.source_kernel_id === watcher.kernel_id && row.source_id === watcher.source_id)
  if (matched.length === 0) return "None"
  return formatSubscriberNames(indexOutline(outline).roomsById, matched)
}

/** Who made a source: the agent that wrote it with the watcher tools, or You when no agent did. */
export function creatorName(outline: readonly OutlineKernel[], watcher: WatcherSummary): string {
  if (watcher.creator_agent_id === null) return "You"
  for (const kernel of outline) {
    for (const project of kernel.projects) {
      for (const entry of project.rooms) {
        if (entry.room.id === watcher.session_id) {
          return entry.agents.find(agent => agent.id === watcher.creator_agent_id)?.name ?? "An agent"
        }
      }
    }
  }
  return "An agent"
}

const sourceSubscriptionKey = (kernelId: string, sourceId: string) => `${kernelId}\0${sourceId}`

export function sourceRows(outline: readonly OutlineKernel[], watchers: readonly { readonly kernelId: KernelId; readonly watcher: WatcherSummary }[], subscriptions: readonly WorkflowNotificationSubscription[], now: number): SourceRow[] {
  if (watchers.length === 0) return []
  const { kernelNames, roomsById } = indexOutline(outline)
  const subsBySource = new Map<string, WorkflowNotificationSubscription[]>()
  for (const row of subscriptions) {
    const key = sourceSubscriptionKey(row.source_kernel_id, row.source_id)
    let list = subsBySource.get(key)
    if (!list) { list = []; subsBySource.set(key, list) }
    list.push(row)
  }
  return watchers.map(({ kernelId, watcher }) => ({
    id: `${kernelId}/${watcher.watcher_id}`,
    kernelId,
    watcher,
    name: watcher.manifest.name,
    sentence: watcher.manifest.sentence,
    runsOn: kernelNames.get(kernelId) ?? "Unknown machine",
    checked: checkedText(watcher, now),
    lastFired: watcher.last_fired_ms === null ? "Never" : formatElapsed(watcher.last_fired_ms, now),
    subscribers: formatSubscriberNames(roomsById, subsBySource.get(sourceSubscriptionKey(watcher.kernel_id, watcher.source_id)) ?? []),
    madeBy: formatCreatorName(roomsById, watcher),
    health: healthText(watcher.health),
    problem: watcher.health.state !== "ok",
    actions: [
      ...watcher.health.state === "ok" ? [] : ["fix" as const],
      // The kernel checks now only a watcher that is on and polls.
      ...watcher.state === "active" && watcher.manifest.mode !== "stream" ? ["check" as const] : [],
      ...watcher.state === "draft" ? [] : [watcher.state === "paused" ? "resume" as const : "pause" as const],
      "change", "remove",
    ],
  }))
}

/** The preview's one sentence: "Tells you when … · every 30 min · on MacBook". */
export function previewSentence(watcher: WatcherSummary, machine: string): string {
  return `${watcher.manifest.sentence.replace(/\.$/, "")} · ${everyText(watcher.manifest.mode)} · on ${machine}`
}

/** The name of the Room a source is built in: its first words as the kernel takes a Room name (lowercase letters,
 * digits, `-` and `_`), numbered when a Room on that machine already has it, because the kernel refuses a name in use. */
export function builderAlias(kernel: OutlineKernel, request: string): string {
  const kept: string[] = []
  for (const word of request.toLowerCase().split(/[^a-z0-9_]+/).filter(Boolean)) {
    if ([...kept, word].join("-").length > 40) break
    kept.push(word)
  }
  const base = ["source", ...kept].join("-")
  const taken = new Set(kernel.projects.flatMap(project => project.rooms.map(entry => entry.room.title)))
  let alias = base
  for (let number = 2; taken.has(alias); number++) alias = `${base}-${number}`
  return alias
}

/** What Fix asks the agent that built the source; the failure output is the agent's to read with chariox.watcher.status. */
export function fixPrompt(watcher: WatcherSummary): string {
  return `${watcher.manifest.name} says “${healthText(watcher.health)}”. Read its status with chariox.watcher.status for watcher_id ${watcher.watcher_id}. Repair that watcher and run a new dry run. Leave it as a draft. I’ll turn it on after reviewing the preview. Tell me in one or two plain sentences what was wrong.`
}
