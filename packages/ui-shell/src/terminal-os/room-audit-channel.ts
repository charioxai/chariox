// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// One read of a Room's extension audit per Room per page link, shared by every window of that Room.
// The kernel sends no event when an audit entry is appended, and an audit entry comes from a tool call
// or a grant. So the read follows what shows one: the Room's agents becoming known, a tool call appearing
// in an agent's latest turn, a turn that used tools ending, and the Extensions view changing a grant.
// A turn of text alone never reads it.
import { agentsOfRoom, createStore, kernelRetryPolicy, type KernelId, type Navigator, type Store } from "@chariox/terminal-domain"

import { readRoomAudit, type RoomAuditReading } from "./room-audit-reader.js"

export interface RoomAuditTimers {
  /** Runs `run` once after `ms` (0: at the end of the task, so views that ask in one task share the link's reads); returns what cancels it. */
  readonly after: (run: () => void, ms: number) => () => void
}
export const realTimers: RoomAuditTimers = {
  after: (run, ms) => {
    if (ms === 0) { let live = true; queueMicrotask(() => { if (live) run() }); return () => { live = false } }
    const timer = setTimeout(run, ms)
    // A kept Room must not hold a process (tests, the SSR check) open.
    ;(timer as { unref?: () => void }).unref?.()
    return () => clearTimeout(timer)
  },
}

/** The channel of a Room nobody shows stays this long, so going back to a Desk shows its stripes at once and reads nothing. */
export const keptMs = 5 * 60_000

/** `tools`: how many tool calls, thoughts and other non-text blobs the agent's latest turn holds. */
/** `ref` is the kernel's short reference to the agent, when the Room's state has named it. */
export interface WatchedAgent { readonly id: string; readonly ref?: string; readonly status: string; readonly tools: number }
export interface RoomAuditChannel {
  readonly view: Pick<Store<RoomAuditReading>, "get" | "subscribe">
  /** The Room's agents as the window shows them now; reads only when that changes what the audit can hold. */
  observe(agents: readonly WatchedAgent[]): void
  /** Something changed the audit (for example a grant): read it again. */
  refresh(): void
  release(): void
}

interface Shared {
  readonly view: Store<RoomAuditReading>
  readonly observe: RoomAuditChannel["observe"]
  readonly refresh: () => void
  readonly show: () => void
  readonly hide: () => void
  readonly stop: () => void
  holders: number
}

const channels = new WeakMap<Navigator, Map<string, Shared>>()
const RETRY_DELAYS = [250, 1_000, 3_000, 10_000] as const

function openShared(navigator: Navigator, kernelId: KernelId, roomId: string, timers: RoomAuditTimers, forget: () => void): Shared {
  const retryPolicy = kernelRetryPolicy(navigator.kernels, kernelId)
  let link = navigator.openViewLink(kernelId)
  const refs = new Map<string, string>()
  const view = createStore<RoomAuditReading>({ entries: {}, problems: {} })
  /** Each agent's status and tool count when last shown. */
  let shown = new Map<string, { readonly status: string; readonly tools: number }>()
  /** Set while no window shows the Room: what happened meanwhile is found by comparing statuses when one does. */
  let unseen = false
  let closed = false
  let reading = false
  let again = false
  let cancelRead: (() => void) | null = null
  let cancelKeep: (() => void) | null = null
  let cancelRetry: (() => void) | null = null
  let stopStatus: (() => void) | null = null
  let retries = 0
  const finished = () => {
    const state = link.status().state
    return state === "unreachable" || state === "access-expired"
  }
  const recover = () => {
    const minimum = retryPolicy.delay()
    if (closed || cancelRetry || !finished() || minimum === null) return
    const delay = Math.max(minimum, RETRY_DELAYS[Math.min(retries++, 3)]!)
    cancelRetry = timers.after(() => {
      cancelRetry = null
      const currentMinimum = retryPolicy.delay()
      if (currentMinimum === null) return
      if (currentMinimum > delay) { recover(); return }
      replaceLink()
    }, delay)
  }
  const statusChanged = () => {
    if (closed) return
    if (finished()) { cancelRead?.(); cancelRead = null; recover() }
    else if (link.status().state === "ready") { retries = 0; ask() }
  }
  const replaceLink = () => {
    stopStatus?.(); cancelRetry?.(); cancelRetry = null
    void link.close()
    link = navigator.openViewLink(kernelId)
    stopStatus = link.onStatus(statusChanged)
    statusChanged()
  }

  const read = async () => {
    cancelRead = null
    if (link.status().state !== "ready") { recover(); return }
    reading = true
    const readingLink = link
    try {
      // The Navigator already follows these refs; opening a Desk needs no second inventory read.
      for (const agent of agentsOfRoom(navigator.agents.get(), kernelId, roomId)) refs.set(agent.id, agent.agentRef)
      const result = await readRoomAudit(readingLink, roomId, [...shown.keys()], refs)
      if (!closed && readingLink === link) view.update(previous => ({ entries: { ...previous.entries, ...result.entries }, problems: result.problems }))
    } catch (error) {
      if (!closed && readingLink === link) view.update(previous => ({ ...previous, problems: { ...previous.problems, "": error instanceof Error ? error.message : String(error) } }))
    } finally {
      reading = false
      if (again && !closed) { again = false; ask() }
    }
  }
  /** Reads asked for in one task, or while a read runs, are one read. */
  const ask = () => {
    if (closed) return
    if (link.status().state !== "ready") { recover(); return }
    if (reading) { again = true; return }
    if (!cancelRead) cancelRead = timers.after(() => { void read() }, 0)
  }
  const shared: Shared = {
    view, holders: 0,
    observe: agents => {
      const before = shown
      const nextShown = new Map<string, { readonly status: string; readonly tools: number }>()
      let allInBefore = true
      let newTool = false
      let toolTurnEnded = false
      let changedWhileHidden = false
      // The Room's own state names the refs before the Navigator's Room list may have arrived: the audit needs no read of that list.
      for (let i = 0; i < agents.length; i++) {
        const agent = agents[i]!
        if (agent.ref) refs.set(agent.id, agent.ref)
        nextShown.set(agent.id, { status: agent.status, tools: agent.tools })
        const prev = before.get(agent.id)
        if (!prev) allInBefore = false
        if (agent.tools > (prev?.tools ?? 0)) newTool = true
        if (agent.tools > 0 && prev?.status === "working" && agent.status !== "working") toolTurnEnded = true
        if (unseen && (prev?.status !== agent.status || prev?.tools !== agent.tools)) changedWhileHidden = true
      }
      shown = nextShown
      const sameAgents = before.size === nextShown.size && allInBefore
      unseen = false
      if ((!sameAgents && nextShown.size > 0) || newTool || toolTurnEnded || changedWhileHidden) ask()
    },
    refresh: () => ask(),
    show: () => { cancelKeep?.(); cancelKeep = null; if (finished()) replaceLink() },
    hide: () => {
      unseen = true
      cancelKeep = timers.after(() => shared.stop(), keptMs)
    },
    stop: () => {
      closed = true
      cancelRead?.(); cancelKeep?.(); cancelRetry?.(); stopStatus?.(); stopRetryPolicy()
      forget()
      void link.close()
    },
  }
  const stopRetryPolicy = retryPolicy.subscribe(() => {
    if (retryPolicy.delay() === null) { cancelRetry?.(); cancelRetry = null }
    else recover()
  })
  stopStatus = link.onStatus(statusChanged)
  if (finished()) recover()
  return shared
}

export function openRoomAudit(navigator: Navigator, kernelId: KernelId, roomId: string, timers: RoomAuditTimers = realTimers): RoomAuditChannel {
  const key = `${kernelId}\u0000${roomId}`
  let rooms = channels.get(navigator)
  if (!rooms) { rooms = new Map(); channels.set(navigator, rooms) }
  const known = rooms
  let shared = known.get(key)
  if (!shared) { shared = openShared(navigator, kernelId, roomId, timers, () => { known.delete(key) }); known.set(key, shared) }
  const held = shared
  held.holders++
  held.show()
  let released = false
  return {
    view: held.view,
    observe: agents => { if (!released) held.observe(agents) },
    refresh: () => { if (!released) held.refresh() },
    release: () => { if (released) return; released = true; if (--held.holders === 0) held.hide() },
  }
}
