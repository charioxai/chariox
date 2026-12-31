// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The sub-agent trees of one Room, read from the kernel's `ListDescendants` projection for every Room agent and
// published to the store the stripe, the list card and the Sub-agents view read. The kernel announces a changed tree
// to the Room's subscriptions as `agent_tree_changed {session_id, root, rev}`: that is the signal to read the root again.
// The page's shared link hands a Room's events only to the lease that watches the attachment they came on, so the feed
// holds an attachment of its own, watched while the link is up and given back with the last window.
// An open Room also reads on what else it can see: its agents becoming known, an agent's status, the tool calls of its
// latest turn, its pending decisions and the link coming back, so an announcement that never arrived costs no more
// than waiting for the next one of these. A read per agent runs at a time; an agent asked again meanwhile is read once
// more when it ends. The kernel being unreachable changes nothing on screen: the last tree stays, and the next signal
// reads again.
import { kernelRetryPolicy, refusedByKernel, type KernelId, type KernelLink, type Navigator } from "@chariox/terminal-domain"

import { holdRoomAttachment, type RoomAttachment } from "../room-attachment.js"
import { reportBackgroundReadError } from "../ui-error.js"

export interface SubAgentFeedTimers {
  /** Runs `run` once after `ms` (0: at the end of the task, so views that ask in one task share the link's reads); returns what cancels it. */
  readonly after: (run: () => void, ms: number) => () => void
}
export const realTimers: SubAgentFeedTimers = {
  after: (run, ms) => {
    if (ms === 0) { let live = true; queueMicrotask(() => { if (live) run() }); return () => { live = false } }
    const timer = setTimeout(run, ms)
    // A kept Room must not hold a process (tests, the SSR check) open.
    ;(timer as { unref?: () => void }).unref?.()
    return () => clearTimeout(timer)
  },
}

/** The trees of a Room nobody shows stay this long, so going back to a Desk shows its sub-agents at once and reads nothing. */
export const keptMs = 5 * 60_000
import { readAgentTree } from "../sub-agent-tree-reader.js"
import { clearSubAgentTrees, markSubAgentTreesRead, publishSubAgentTree, readSubAgentTrees } from "../sub-agent-trees.js"

/** The first local protocol that answers `ListDescendants`. */
export const subAgentTreeProtocol = 1000
/** A read that failed is asked again after these pauses, then waits for the next signal. */
const retryPauses = [1_000, 4_000, 15_000]

/** What of a Room agent can mean its sub-agents changed; `tools` counts the tool calls of its latest turn. */
export interface WatchedRoomAgent { readonly id: string; readonly status: string; readonly tools: number; readonly decisions: number }
export interface SubAgentFeed {
  /** The Room's agents as the window shows them now; reads only the agents whose signal changed. */
  observe(agents: readonly WatchedRoomAgent[]): void
  release(): void
}

interface Shared {
  readonly observe: SubAgentFeed["observe"]
  readonly stop: () => void
  holders: number
}

const feeds = new WeakMap<Navigator, Map<string, Shared>>()
/** The trees of a Room nobody shows stay for a while, so going back to it shows its sub-agents at once; each entry cancels their end. */
const keptTrees = new Map<string, () => void>()

const readable = (link: KernelLink) => {
  const status = link.status()
  return status.state === "ready" && (status.protocol === null || status.protocol >= subAgentTreeProtocol)
}

function openShared(navigator: Navigator, kernelId: KernelId, roomId: string, timers: SubAgentFeedTimers, forget: () => void): Shared {
  const retryPolicy = kernelRetryPolicy(navigator.kernels, kernelId)
  let link = navigator.openViewLink(kernelId)
  let watched = new Map<string, WatchedRoomAgent>()
  const answered = new Set<string>()
  const reading = new Set<string>()
  const again = new Set<string>()
  const due = new Set<string>()
  const failures = new Map<string, number>()
  const retrying = new Map<string, () => void>()
  let closed = false
  /** Set once the feed's subscription watches the Room: its first read covers every change before it, so no read runs ahead of it. */
  let subscribed = false
  let linkWasReady = link.status().state === "ready"
  let cancelFlush: (() => void) | null = null
  let cancelRecover: (() => void) | null = null
  let stopStatus: (() => void) | null = null
  let stopEvents: (() => void) | null = null
  let recoveries = 0
  /** The trees kept from the last time a window showed the Room may name agents that left meanwhile. */
  let kept = readSubAgentTrees(kernelId, roomId).map(tree => tree.root)

  const drop = (root: string) => {
    due.delete(root); again.delete(root); failures.delete(root)
    retrying.get(root)?.(); retrying.delete(root)
  }
  /** Reads asked for in one task are one read each. */
  const ask = (root: string) => {
    if (closed || !watched.has(root) || !subscribed) return
    due.add(root)
    cancelFlush ??= timers.after(flush, 0)
  }
  const askAll = () => { for (const root of watched.keys()) ask(root) }
  const flush = () => {
    cancelFlush = null
    if (closed) return
    // Roots wait for the link to come back: its return asks for all of them.
    if (!readable(link)) { due.clear(); return }
    for (const root of [...due]) {
      due.delete(root)
      if (reading.has(root)) again.add(root)
      else void read(root)
    }
  }
  const read = async (root: string) => {
    reading.add(root)
    const readingLink = link
    try {
      const tree = readAgentTree(await readingLink.send({ ListDescendants: { session_id: roomId, agent_id: root } }), root)
      if (closed || readingLink !== link || !watched.has(root)) return
      failures.delete(root)
      publishSubAgentTree(kernelId, roomId, root, tree.nodes.length > 0 ? tree : null)
      answered.add(root)
      if ([...watched.keys()].every(agent => answered.has(agent))) markSubAgentTreesRead(kernelId, roomId)
    } catch (error) {
      reportBackgroundReadError("sub-agent-tree.read", error)
      const failed = failures.get(root) ?? 0
      // A kernel that refuses will refuse again; anything else may pass.
      if (!closed && !refusedByKernel(error) && failed < retryPauses.length && !retrying.has(root)) {
        failures.set(root, failed + 1)
        retrying.set(root, timers.after(() => { retrying.delete(root); ask(root) }, retryPauses[failed]!))
      }
    } finally {
      reading.delete(root)
      if (again.delete(root)) ask(root)
    }
  }

  /** The feed's subscription to the Room on a link; what changed before it was watched is read once. */
  const subscribe = (target: KernelLink) => holdRoomAttachment(target, roomId, { client: "sub-agents", usable: status => status.state === "ready" && (status.protocol === null || status.protocol >= subAgentTreeProtocol), watched: () => { subscribed = true; askAll() }, timers })
  let subscription: RoomAttachment = subscribe(link)

  /** The kernel says this Room's tree below `root` changed: read it again. */
  const listen = () => {
    stopEvents?.()
    stopEvents = link.onEvent(event => {
      const { session_id: session, root } = event as { readonly event: string; readonly session_id?: unknown; readonly root?: unknown }
      if (session === roomId && event.event === "agent_tree_changed" && typeof root === "string") ask(root)
    })
  }

  const finished = () => ["unreachable", "access-expired"].includes(link.status().state)
  const recover = () => {
    const minimum = retryPolicy.delay()
    if (closed || cancelRecover || !finished() || minimum === null) return
    const delay = Math.max(minimum, [250, 1_000, 3_000, 10_000][Math.min(recoveries++, 3)]!)
    cancelRecover = timers.after(() => {
      cancelRecover = null
      const current = retryPolicy.delay()
      if (current === null) return
      if (current > delay) { recover(); return }
      replaceLink()
    }, delay)
  }
  const statusChanged = () => {
    if (closed) return
    const status = link.status()
    const ready = status.state === "ready"
    if (ready && !linkWasReady) { recoveries = 0; askAll() }
    linkWasReady = ready
    if (finished()) recover()
  }
  const replaceLink = () => {
    stopStatus?.(); cancelRecover?.(); cancelRecover = null
    void subscription.release()
    void link.close()
    link = navigator.openViewLink(kernelId)
    subscribed = false
    subscription = subscribe(link)
    linkWasReady = false
    listen()
    stopStatus = link.onStatus(statusChanged)
    statusChanged()
  }
  const stopRetryPolicy = retryPolicy.subscribe(() => {
    if (retryPolicy.delay() === null) { cancelRecover?.(); cancelRecover = null }
    else recover()
  })
  listen()
  stopStatus = link.onStatus(statusChanged)
  if (finished()) recover()

  return {
    holders: 0,
    observe: agents => {
      if (closed) return
      const before = watched
      watched = new Map(agents.map(agent => [agent.id, agent]))
      for (const root of [...before.keys(), ...kept]) {
        if (watched.has(root)) continue
        drop(root)
        publishSubAgentTree(kernelId, roomId, root, null)
      }
      kept = []
      for (const agent of agents) {
        const known = before.get(agent.id)
        if (!known || known.status !== agent.status || known.tools !== agent.tools || known.decisions !== agent.decisions) ask(agent.id)
      }
    },
    stop: () => {
      closed = true
      for (const root of [...retrying.keys()]) drop(root)
      cancelFlush?.(); cancelRecover?.(); stopStatus?.(); stopEvents?.(); stopRetryPolicy()
      const key = `${kernelId}\u0000${roomId}`
      keptTrees.set(key, timers.after(() => { keptTrees.delete(key); clearSubAgentTrees(kernelId, roomId) }, keptMs))
      forget()
      const closing = link
      void subscription.release().finally(() => closing.close())
    },
  }
}

/** One feed per Room for every window of it; the last window leaving closes the link, and the Room's trees stay for a while. */
export function openSubAgentFeed(navigator: Navigator, kernelId: KernelId, roomId: string, timers: SubAgentFeedTimers = realTimers): SubAgentFeed {
  const key = `${kernelId}\u0000${roomId}`
  let rooms = feeds.get(navigator)
  if (!rooms) { rooms = new Map(); feeds.set(navigator, rooms) }
  const known = rooms
  let shared = known.get(key)
  keptTrees.get(key)?.(); keptTrees.delete(key)
  if (!shared) { shared = openShared(navigator, kernelId, roomId, timers, () => { known.delete(key) }); known.set(key, shared) }
  const held = shared
  held.holders++
  let released = false
  return {
    observe: agents => { if (!released) held.observe(agents) },
    release: () => { if (released) return; released = true; if (--held.holders === 0) held.stop() },
  }
}
