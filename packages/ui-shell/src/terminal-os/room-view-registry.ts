// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelId, Navigator, RoomSession } from "@chariox/terminal-domain"
import { deferredWorkflowSession } from "./data/deferred-workflow-session.js"
import { prefetchRoomSurfaces } from "./lazy-surfaces.js"
import type { WorkflowSession } from "./data/workflow-session.js"

export interface RoomViews { readonly room: RoomSession; readonly workflows: WorkflowSession; readonly stop: () => void }

export const roomReadyForFirstPaint = (room: RoomSession): boolean => {
  const phase = room.state.get().phase
  return phase === "ready" || phase === "archived" || phase === "failed"
}

export function waitForRoomReady(room: RoomSession, maxMs = 160): Promise<void> {
  if (roomReadyForFirstPaint(room)) return Promise.resolve()
  return new Promise<void>(resolve => {
    let done = false
    const finish = () => { if (done) return; done = true; clearTimeout(timer); stop(); resolve() }
    const stop = room.state.subscribe(() => { if (roomReadyForFirstPaint(room)) finish() })
    const timer = setTimeout(finish, maxMs)
  })
}

/** At most this many speculative hover/pointerdown Room warms stay open simultaneously, each for `warmRoomTtlMs`. */
const maxWarmedRooms = 2
const warmRoomTtlMs = 15_000

/** The Rooms the shell holds open. A Room opened here is the one its window then uses, so a request made before the window exists (a new workflow) travels on the same kernel link. */
export class RoomViewRegistry {
  readonly entries = new Map<string, RoomViews>()
  private readonly holds = new Map<string, number>()
  private readonly visibleHolds = new Map<string, number>()
  private readonly deskWanted = new Set<string>()
  private readonly warmHolds = new Map<string, ReturnType<typeof setTimeout>>()
  private readonly listeners = new Set<() => void>()
  private readonly holdListeners = new Set<() => void>()
  subscribe(listener: () => void) { this.listeners.add(listener); return () => { this.listeners.delete(listener) } }
  subscribeHolds(listener: () => void) { this.holdListeners.add(listener); return () => { this.holdListeners.delete(listener) } }
  private attach(key: string, navigator: Navigator, kernel: KernelId, roomId: string, agentId?: string): RoomViews {
    const room = navigator.openRoom(kernel, roomId, agentId)
    const workflows = deferredWorkflowSession(navigator, kernel, roomId, room)
    const update = () => { for (const listener of this.listeners) listener() }
    const stops = [room.state.subscribe(update), workflows.state.subscribe(update)]
    const entry = { room, workflows, stop: () => { stops.forEach(stop => stop()); void room.close(); void workflows.close() } }
    this.entries.set(key, entry)
    update()
    return entry
  }
  /** `agentId`: the agent the window shows; the kernel's attach brings that agent's history group (a Room of more than six agents). */
  open(navigator: Navigator, kernel: KernelId, roomId: string, agentId?: string): RoomViews {
    prefetchRoomSurfaces()
    const key = JSON.stringify([kernel, roomId])
    const existing = this.entries.get(key)
    if (existing) {
      // Once opened by a window, the Desk owns its lifetime; cancel the speculative warm timer without closing the live entry.
      this.clearWarmTimer(key)
      return existing
    }
    return this.attach(key, navigator, kernel, roomId, agentId)
  }
  syncDeskWanted(needed: ReadonlySet<string>): void {
    this.deskWanted.clear()
    for (const key of needed) this.deskWanted.add(key)
    for (const [key, entry] of this.entries) {
      if (!needed.has(key) && !this.held(key)) {
        entry.stop()
        this.entries.delete(key)
        this.visibleHolds.delete(key)
      }
    }
  }
  syncVisibility(kernel: KernelId, roomId: string): void {
    const key = JSON.stringify([kernel, roomId])
    const entry = this.entries.get(key)
    if (!entry) return
    entry.room.showing?.((this.visibleHolds.get(key) ?? 0) > 0)
  }
  acquireVisible(kernel: KernelId, roomId: string): () => void {
    const key = JSON.stringify([kernel, roomId])
    this.visibleHolds.set(key, (this.visibleHolds.get(key) ?? 0) + 1)
    this.entries.get(key)?.room.showing?.(true)
    let released = false
    return () => {
      if (released) return
      released = true
      const left = (this.visibleHolds.get(key) ?? 1) - 1
      if (left > 0) this.visibleHolds.set(key, left)
      else {
        this.visibleHolds.delete(key)
        this.entries.get(key)?.room.showing?.(false)
      }
    }
  }
  close(key: string) {
    this.clearWarmTimer(key)
    this.entries.get(key)?.stop()
    this.entries.delete(key)
    this.visibleHolds.delete(key)
    this.holds.delete(key)
  }
  /** Pre-attaches a Room on hover or pointerdown so opening it hits an already-attaching or ready session. Bounded to `maxWarmedRooms` unshown entries. */
  warm(navigator: Navigator, kernel: KernelId, roomId: string, agentId?: string): void {
    prefetchRoomSurfaces()
    const key = JSON.stringify([kernel, roomId])
    if (this.entries.has(key)) return
    while (this.warmHolds.size >= maxWarmedRooms) {
      const oldest = this.warmHolds.keys().next().value as string | undefined
      if (oldest === undefined) break
      this.evictWarm(oldest)
    }
    this.attach(key, navigator, kernel, roomId, agentId)
    this.warmHolds.set(key, setTimeout(() => this.evictWarm(key), warmRoomTtlMs))
  }
  private clearWarmTimer(key: string): void {
    const timer = this.warmHolds.get(key)
    if (timer === undefined) return
    clearTimeout(timer)
    this.warmHolds.delete(key)
  }
  private evictWarm(key: string): void {
    this.clearWarmTimer(key)
    if (!this.held(key) && !this.deskWanted.has(key)) this.close(key)
  }
  /** Ends every Room the shell holds, including one opened by a render React never showed. */
  closeAll() {
    for (const key of [...this.entries.keys()]) this.close(key)
    this.deskWanted.clear()
  }
  /** Keeps a Room open for work whose window does not exist yet (a new workflow) or a standalone surface (App Agent Pane), until the returned release is called. */
  hold(navigator: Navigator, kernel: KernelId, roomId: string, options?: { readonly visible?: boolean; readonly agentId?: string }): { readonly views: RoomViews; readonly release: () => void } {
    const key = JSON.stringify([kernel, roomId])
    const views = this.open(navigator, kernel, roomId, options?.agentId)
    this.holds.set(key, (this.holds.get(key) ?? 0) + 1)
    const releaseVisible = options?.visible ? this.acquireVisible(kernel, roomId) : null
    let released = false
    return { views, release: () => {
      if (released) return
      released = true
      releaseVisible?.()
      const left = (this.holds.get(key) ?? 1) - 1
      if (left > 0) this.holds.set(key, left); else this.holds.delete(key)
      if (this.holdListeners.size > 0) {
        for (const listener of this.holdListeners) listener()
      } else if (!this.held(key) && !this.deskWanted.has(key)) {
        this.close(key)
      }
      for (const listener of this.listeners) listener()
    } }
  }
  held(key: string) { return this.holds.has(key) || this.warmHolds.has(key) }
}
