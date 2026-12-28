// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// One link per kernel for a page. The Navigator, the Prompt bar, every Room view,
// workflow view, audit and extensions hold a lease on it, so opening a view costs
// requests on a connected link instead of a relay token grant, two new relay
// sockets and a client handshake. Each holder hears only the Room subscriptions it
// watches, so one view's events and lost subscriptions never reach another view.
// Terminal bytes have one additional attachment per Room: the page fans that stream out
// locally while each view keeps its own metadata subscription and attachment lifecycle.
//
// The link also keeps one honest connection state for all its holders. A socket that
// closes says so at once; a cut that closes nothing is found by listening. The kernel's own
// heartbeats (one every 5 s on the Room-list subscription) and every answer prove the link is
// alive, so an idle link asks nothing. A link that has said nothing for `quietMs` (three
// missed heartbeats) is asked a cheap question, and one that does not answer within `answerMs`
// is reconnecting, from the last time it was heard until the first frame that arrives again.
// A hidden page asks nothing and checks the moment it is shown again.
//
// While a device's own screen is locked, its kernel refuses most questions of the page on it and stops most of
// its subscriptions. The unlock is therefore announced to every holder like the end of a gap in the events: each
// reader asks again on the one route it already has (`announcesMissedEvents`), and none keeps a second one.
import { isKernelTargetAwayMessage } from "@chariox/kernel-transport/kernel-target-away"
import { announcesMissedEvents, deviceLockedIn, kernelResourcesSentinel, withheldByDeviceLock, type KernelEventRecord } from "./kernel-link.js"
import { holdRoomAttachment, type RoomAttachment } from "./room-attachment.js"
import { connectionOfflineMs } from "./kernel-health-policy.js"
import { refusedByKernel, type KernelId, type KernelLink, type KernelLinkStatus, type KernelRequest, type KernelSendOptions } from "./kernel-link.js"

// A link that could not connect, or whose access ended, never recovers by itself.
export const linkFinished = (status: KernelLinkStatus) => status.state === "unreachable" || status.state === "access-expired"

// Reads that every view of a Room may ask for at once. Views asking in the moment a read starts
// (one event reaches every view in the same task) share that read, so a burst of views costs one
// request. A read asked for later is its own: the answer in flight may predate what the asker
// needs, and holding the asker for it only delays the newest answer.
const sharedReads = new Set(["GetSessionState", "GetSessionHistoryOutline", "ListHomeExtensionAudit", "GetRoomListSnapshot", "GetUserConfig"])

interface ReadSlot {
  /** Still in the task that started it: a view that asks now needs nothing newer. */
  fresh: boolean
  running: Promise<unknown>
}

function firstOwnKey(request: KernelRequest): string | undefined {
  for (const key in request) {
    if (Object.hasOwn(request, key)) return key
  }
  return undefined
}

function sharedSend(link: KernelLink, reads: Map<string, ReadSlot>): KernelLink["send"] {
  const send = (request: KernelRequest, options?: KernelSendOptions): Promise<unknown> => {
    const method = firstOwnKey(request)
    if (method === undefined || !sharedReads.has(method)) return link.send(request, options)
    const key = JSON.stringify(request)
    const slot = reads.get(key)
    if (slot?.fresh) return slot.running
    const running = link.send(request, options)
    const started: ReadSlot = { fresh: true, running }
    reads.set(key, started)
    queueMicrotask(() => { started.fresh = false })
    const finish = () => { if (reads.get(key) === started) reads.delete(key) }
    running.then(finish, finish)
    return running
  }
  return send as KernelLink["send"]
}

/** Whether the person can see the page, and when that changes. */
export interface LinkVisibility {
  visible(): boolean
  onChange(listener: () => void): () => void
}

/** The browser page this code runs in, when there is one. */
export function pageVisibility(): LinkVisibility | undefined {
  const doc = (globalThis as { document?: { visibilityState?: string; addEventListener(type: string, listener: () => void): void; removeEventListener(type: string, listener: () => void): void } }).document
  if (!doc || typeof doc.addEventListener !== "function") return undefined
  return { visible: () => doc.visibilityState !== "hidden", onChange: listener => { doc.addEventListener("visibilitychange", listener); return () => doc.removeEventListener("visibilitychange", listener) } }
}

/** How the link checks that it is alive. The defaults find a silent cut after three missed kernel heartbeats. */
export interface LinkLiveness {
  readonly quietMs: number
  readonly answerMs: number
  readonly tickMs: number
  /** Defaults to the browser page; a hidden page is not probed. */
  readonly visibility?: LinkVisibility
  readonly now: () => number
  /** Runs `run` every `everyMs`; returns what stops it. */
  readonly every: (run: () => void, everyMs: number) => () => void
  /** Optional one-shot scheduler so a healthy idle link sleeps until `quietMs` instead of waking every `tickMs`. */
  readonly after?: (run: () => void, delayMs: number) => () => void
}

const defaultAfter = (run: () => void, delayMs: number) => {
  const timer = setTimeout(run, delayMs)
  ;(timer as { unref?: () => void }).unref?.()
  return () => clearTimeout(timer)
}

export const defaultLinkLiveness: LinkLiveness = {
  quietMs: 16_000,
  answerMs: 1_250,
  tickMs: 250,
  now: Date.now,
  every: (run, everyMs) => { const timer = setInterval(run, everyMs); (timer as { unref?: () => void }).unref?.(); return () => clearInterval(timer) },
}

/** The kernel's cheapest read; any answer, or any event, proves the link is alive. A refusal is an answer: a kernel whose request
 * queue for this page is full (target_backpressure) is busy, not silent. */
const aliveQuestion = { GetDaemonHealth: null }

interface Shared {
  readonly link: KernelLink
  readonly terminals: Map<string, { holders: number; watchedCount: number; readonly onReattached: Set<() => void>; attachment: RoomAttachment }>
  /** The link's status, with silence counted as reconnecting. */
  readonly status: () => KernelLinkStatus
  readonly send: KernelLink["send"]
  readonly watchRoomList: KernelLink["watchRoomList"]
  readonly watchResources: KernelLink["watchResources"]
  /** The holders' own event handlers, for what the link itself has to say to all of them. */
  readonly eventHandlers: Set<(event: KernelEventRecord) => void>
  readonly listeners: Set<(status: KernelLinkStatus) => void>
  readonly stop: () => void
  readonly retire: () => void
  /** The link looks silent; set until it is heard again. */
  silentSince: number | null
  leases: number
}

/**
 * Opens a lease on the page's link to a kernel. Closing a lease removes only its own
 * handlers; the link closes with its last lease. A finished link stays with the holders
 * that have it, and the next lease opens a new one.
 */
export interface SharedKernelLinks {
  (kernelId: KernelId): KernelLink
  /** Stops a settled transport even while views still hold leases on it. */
  retire(kernelId: KernelId): void
}

export function shareKernelLinks(open: (kernelId: KernelId) => KernelLink, liveness: LinkLiveness = defaultLinkLiveness, observe?: (kernelId: KernelId, status: KernelLinkStatus | null) => void, heartbeat?: (kernelId: KernelId) => void): SharedKernelLinks {
  const shared = new Map<KernelId, Shared>()
  const share = (kernelId: KernelId): Shared => {
    const link = open(kernelId)
    const listeners = new Set<(status: KernelLinkStatus) => void>()
    let heard = liveness.now()
    // Counts every proof of life, so a question that fails after newer traffic arrived is stale.
    let proofs = 0
    let asking = false
    let failedProbes = 0
    let streamInterrupted = false
    let targetAwayReason: string | null = null
    let retiredStatus: KernelLinkStatus | null = null
    let reported = false
    const report = (changed: KernelLinkStatus) => { reported = true; observe?.(kernelId, changed) }
    const status = (): KernelLinkStatus => {
      if (retiredStatus) return retiredStatus
      const underlying = link.status()
      if (underlying.state === "ready" && failedProbes >= 3 && liveness.now() - heard >= connectionOfflineMs) return { state: "unreachable", reason: "The machine did not answer repeated health checks." }
      return underlying.state === "ready" && entry.silentSince !== null ? { state: "reconnecting", reason: targetAwayReason ?? "The machine is not answering.", since: entry.silentSince, transportReady: true } : underlying
    }
    const announce = () => {
      const now = status()
      const waiting = listeners.size > 0 ? [...listeners] : null
      report(now)
      if (waiting) for (const listener of waiting) listener(now)
    }
    const errorMessage = (error: unknown) => error instanceof Error ? error.message : typeof error === "string" ? error : ""
    // The relay itself reported this kernel disconnected: stop advertising ready at once so dots and errors agree.
    const noteTargetAway = (error: unknown, askedProofs: number) => {
      if (retiredStatus || proofs !== askedProofs || link.status().state !== "ready") return
      const message = errorMessage(error)
      if (!isKernelTargetAwayMessage(message)) return
      const changed = targetAwayReason === null || entry.silentSince === null
      targetAwayReason = message
      entry.silentSince ??= liveness.now()
      if (changed) { announce(); arm() }
    }
    const hear = () => {
      if (retiredStatus) return
      heard = liveness.now(); proofs++; failedProbes = 0
      if (entry.silentSince === null && targetAwayReason === null && !streamInterrupted) return
      streamInterrupted = false
      targetAwayReason = null
      entry.silentSince = null
      announce()
      arm()
    }
    const eventHandlers = new Set<(event: KernelEventRecord) => void>()
    // Something was refused or stopped because this device's screen is locked, and nobody asked for it again yet.
    let withheld = false
    let unlocks = 0
    let announcing = false
    const announceUnlock = () => {
      withheld = false
      if (announcing) return
      announcing = true
      // After the handlers have heard the lock itself.
      queueMicrotask(() => {
        announcing = false
        for (const handler of [...eventHandlers]) handler({ event: "transport_resumed", session_id: kernelResourcesSentinel, resumed_from_event_id: null, source: "device_unlocked" } as KernelEventRecord)
      })
    }
    const hearLock = (locked: boolean) => {
      if (locked) { withheld = true; return }
      unlocks++
      if (withheld) announceUnlock()
    }
    // The unlock can overtake the refusal of a question sent before it.
    const refusedWhileLocked = (unlocksWhenAsked: number) => {
      if (unlocks === unlocksWhenAsked) withheld = true
      else announceUnlock()
    }
    const sent = sharedSend(link, new Map())
    const stopEvents = link.onEvent((event, source) => {
      const locked = deviceLockedIn(event)
      if (locked === true) {
        // Locking stops private subscriptions while `kernel_resources` stays open; the lock event proves the link is alive
        // without broadcasting a `ready` status recovery that would trigger locked RPCs.
        heard = liveness.now(); proofs++; failedProbes = 0
        streamInterrupted = false
        hearLock(true)
        return
      }
      // A Room stream can drop while control stays ready. Its next real reply must wake the waiting views too.
      if (event.event === "transport_closed") {
        // Ending a single subscription on an open lane (e.g. device lock) is not a link interruption and recovers on its own subscription.
        if (source && (event as { readonly closeReason?: unknown }).closeReason !== "kernel subscription ended") streamInterrupted = true
        const message = (event as { readonly message?: unknown }).message
        if (typeof message === "string") noteTargetAway(message, proofs)
      }
      // Transport notifications originate in the client and cannot prove the kernel is alive.
      if (!event.event.startsWith("transport_") && event.event !== "display_transport_lost") hear()
      // The kernel's own heartbeat is the presence evidence Cloud itself counts: whoever remembers presence refreshes it here.
      if (event.event === "heartbeat") heartbeat?.(kernelId)
      if (locked !== null) hearLock(locked)
    })
    const stopStatus = link.onStatus(changed => {
      if (retiredStatus) return
      // A real change of the transport replaces any suspicion; a link that is ready again was just heard.
      entry.silentSince = null
      targetAwayReason = null
      streamInterrupted = false
      heard = liveness.now(); proofs++; failedProbes = 0
      const waiting = listeners.size > 0 ? [...listeners] : null
      report(changed)
      arm()
      if (retiredStatus || !waiting) return
      for (const listener of waiting) listener(changed)
    })
    const visibility = liveness.visibility ?? pageVisibility()
    const scheduleAfter = liveness.after ?? (liveness.every === defaultLinkLiveness.every ? defaultAfter : undefined)
    let cancelTimer: (() => void) | null = null
    const disarm = () => { cancelTimer?.(); cancelTimer = null }
    const nextDelayMs = (): number | null => {
      if (retiredStatus) return null
      if (visibility && !visibility.visible()) return null
      if (link.status().state !== "ready") return null
      if (asking || failedProbes > 0 || (entry.silentSince !== null && liveness.now() - heard >= liveness.quietMs)) return liveness.tickMs
      return Math.max(liveness.tickMs, liveness.quietMs - (liveness.now() - heard))
    }
    const arm = () => {
      if (!scheduleAfter) return
      disarm()
      const delay = nextDelayMs()
      if (delay !== null) cancelTimer = scheduleAfter(runScheduled, delay)
    }
    const check = () => {
      if (retiredStatus) return
      if (visibility && !visibility.visible()) return
      // The clock must announce retirement even if all probes failed before the deadline.
      if (link.status().state === "ready" && failedProbes >= 3 && liveness.now() - heard >= connectionOfflineMs) {
        retiredStatus = status()
        disarm()
        announce()
        return
      }
      // A link already found silent is asked at every tick: a question sent into the cut is lost, and waiting for it to time out
      // would delay the end of the state by up to `answerMs` after the network returns.
      if ((asking && entry.silentSince === null) || link.status().state !== "ready" || liveness.now() - heard < liveness.quietMs) return
      asking = true
      const asked = proofs
      link.send(aliveQuestion, { timeoutMs: liveness.answerMs }).then(hear, error => {
        if (refusedByKernel(error)) { hear(); return }
        if (!retiredStatus && proofs === asked && link.status().state === "ready") {
          failedProbes++
          entry.silentSince ??= heard
          const message = errorMessage(error)
          if (isKernelTargetAwayMessage(message)) targetAwayReason = message
          announce()
        }
      }).finally(() => { asking = false; arm() })
    }
    const runScheduled = () => {
      cancelTimer = null
      check()
      arm()
    }
    const stopTicking = scheduleAfter ? disarm : liveness.every(check, liveness.tickMs)
    const stopWatchingPage = visibility?.onChange(() => {
      if (visibility.visible()) { check(); arm() }
      else disarm()
    })
    const entry: Shared = {
      link, status, listeners, eventHandlers, terminals: new Map(), silentSince: null, leases: 0,
      send: (async (request: KernelRequest, options?: KernelSendOptions) => {
        const asked = unlocks
        const askedProofs = proofs
        let answer: unknown
        try { answer = await sent(request, options) } catch (error) {
          if (withheldByDeviceLock(error)) {
            heard = liveness.now(); proofs++; failedProbes = 0
            refusedWhileLocked(asked)
          } else if (refusedByKernel(error)) hear()
          else noteTargetAway(error, askedProofs)
          throw error
        }
        hear()
        return answer
      }) as KernelLink["send"],
      watchRoomList: () => {
        const asked = unlocks
        return link.watchRoomList().catch(error => {
          if (withheldByDeviceLock(error)) refusedWhileLocked(asked)
          throw error
        })
      },
      watchResources: async watches => {
        const asked = unlocks
        const askedProofs = proofs
        try {
          const refused = await link.watchResources(watches)
          if (refused.some(withheldByDeviceLock)) refusedWhileLocked(asked)
          return refused
        } catch (error) {
          noteTargetAway(error, askedProofs)
          if (withheldByDeviceLock(error)) refusedWhileLocked(asked)
          throw error
        }
      },
      stop: () => {
        retiredStatus = status(); stopEvents(); stopStatus(); stopTicking(); stopWatchingPage?.()
        for (const terminal of entry.terminals.values()) void terminal.attachment.release()
        entry.terminals.clear()
      },
      retire: () => {
        const current = status()
        retiredStatus = current.state === "needs-update" || current.state === "access-expired"
          ? current
          : { state: "unreachable", reason: "The machine did not answer repeated connection attempts." }
        entry.stop()
        announce()
        void link.close()
      },
    }
    arm()
    // Observe the initial state after the caller has installed the shared entry.
    queueMicrotask(() => { if (!reported && !retiredStatus) report(status()) })
    return entry
  }
  const lease = (kernelId: KernelId): KernelLink => {
    let held = shared.get(kernelId)
    if (!held || linkFinished(held.status())) {
      held?.stop()
      if (held) void held.link.close()
      held = share(kernelId)
      shared.set(kernelId, held)
    }
    const entry = held
    entry.leases++
    const stops = new Set<() => void>()
    const watched = new Map<string, string>()
    const terminalWatches = new Set<string>()
    const leaseHandlers = new Set<Parameters<KernelLink["onEvent"]>[0]>()
    const terminalReattachListeners = new Map<string, () => void>()
    let released = false
    const own = (stop: () => void) => {
      if (released) { stop(); return () => {} }
      stops.add(stop)
      return () => { stops.delete(stop); stop() }
    }
    const live = () => {
      if (released) throw new Error("This machine connection is closed. Reopen the view.")
      return entry.link
    }
    const notifyTerminalReattached = (roomId: string) => {
      const local = [...watched].find(([id, room]) => room === roomId && terminalWatches.has(id))
      if (!local) return
      const resumed = { event: "transport_resumed", session_id: roomId, resumed_from_event_id: null, source: "client_reconnect" } as const
      for (const handler of [...leaseHandlers]) handler(resumed, { attachmentId: local[0] })
    }
    const detachTerminalHolder = async (roomId: string) => {
      const terminal = entry.terminals.get(roomId)
      const stillWatchingRoom = [...watched].some(([id, room]) => room === roomId && terminalWatches.has(id))
      const listener = !stillWatchingRoom ? terminalReattachListeners.get(roomId) : undefined
      if (listener) { terminal?.onReattached.delete(listener); terminalReattachListeners.delete(roomId) }
      if (terminal && --terminal.holders === 0) { entry.terminals.delete(roomId); await terminal.attachment.release() }
    }
    return {
      kernelId,
      send: async (request, options) => { live(); return await entry.send(request, options) },
      onEvent: handler => {
        leaseHandlers.add(handler)
        const tell = (event: KernelEventRecord) => handler(event)
        entry.eventHandlers.add(tell)
        const stop = own(entry.link.onEvent((event, source) => {
          if (source) {
            for (const [roomId, terminal] of entry.terminals) if (terminal.attachment.attachmentId === source.attachmentId) {
              if (event.event === "terminal_output" || announcesMissedEvents(event)) {
                for (const [id, room] of watched) {
                  if (room === roomId && terminalWatches.has(id)) {
                    handler(event, { ...source, attachmentId: id })
                    break
                  }
                }
              }
              return
            }
          }
          if (!source || watched.has(source.attachmentId)) handler(event, source)
        }))
        const stopTelling = own(() => { entry.eventHandlers.delete(tell) })
        return () => { leaseHandlers.delete(handler); stop(); stopTelling() }
      },
      watchRoomList: () => {
        try { live() } catch (error) { return Promise.reject(error) }
        return entry.watchRoomList()
      },
      watchResources: async watches => { live(); return await entry.watchResources(watches) },
      async watchSession(roomId, attachmentId, options) {
        const link = live()
        watched.set(attachmentId, roomId)
        if (options?.terminalOutput !== false && !terminalWatches.has(attachmentId)) {
          terminalWatches.add(attachmentId)
          let terminal = entry.terminals.get(roomId)
          if (!terminal) {
            const created = { holders: 0, watchedCount: 0, onReattached: new Set<() => void>(), attachment: null as unknown as RoomAttachment }
            created.attachment = holdRoomAttachment(link, roomId, {
              client: "page-terminal",
              terminalOutput: true,
              processSamples: false,
              watched: () => {
                if (++created.watchedCount > 1) for (const notify of [...created.onReattached]) notify()
              },
            })
            terminal = created
            entry.terminals.set(roomId, terminal)
          }
          if (!terminalReattachListeners.has(roomId)) {
            const listener = () => notifyTerminalReattached(roomId)
            terminalReattachListeners.set(roomId, listener)
            terminal.onReattached.add(listener)
          }
          terminal.holders++
        } else if (options?.terminalOutput === false && terminalWatches.delete(attachmentId)) {
          await detachTerminalHolder(roomId)
        }
        await link.watchSession(roomId, attachmentId, { terminalOutput: false, processSamples: options?.processSamples === true })
      },
      async unwatchSession(roomId, attachmentId) {
        const link = live()
        watched.delete(attachmentId)
        if (terminalWatches.delete(attachmentId)) {
          await detachTerminalHolder(roomId)
        }
        await link.unwatchSession(roomId, attachmentId)
      },
      relayPublicKey: async () => await live().relayPublicKey?.() ?? null,
      async openUiSurface() {
        const link = live()
        if (!link.openUiSurface) throw Object.assign(new Error("This machine link cannot carry a UI surface."), { code: "ui_surface_unsupported" })
        return await link.openUiSurface()
      },
      status: entry.status,
      onStatus: listener => { entry.listeners.add(listener); return own(() => { entry.listeners.delete(listener) }) },
      async close() {
        if (released) return
        released = true
        leaseHandlers.clear()
        for (const stop of stops) stop()
        stops.clear()
        for (const [attachmentId, roomId] of watched) {
          await entry.link.unwatchSession(roomId, attachmentId).catch(() => {})
          if (terminalWatches.has(attachmentId)) await detachTerminalHolder(roomId)
        }
        watched.clear(); terminalWatches.clear(); terminalReattachListeners.clear()
        if (--entry.leases > 0) return
        if (shared.get(kernelId) === entry) { shared.delete(kernelId); observe?.(kernelId, null) }
        entry.stop()
        await entry.link.close()
      },
    }
  }
  return Object.assign(lease, { retire(kernelId: KernelId) {
    const entry = shared.get(kernelId)
    if (!entry) return
    shared.delete(kernelId)
    entry.retire()
  } })
}
