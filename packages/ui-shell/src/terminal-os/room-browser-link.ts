// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { retryDelayAfter, type KernelId } from "@chariox/terminal-domain"
import { roomLayoutOf, tabsForFrame, type ShellState } from "@chariox/terminal-os-model"
import type { KernelBrowserController } from "../kernel-browser/controller.js"
import type { RoomBrowserClient, RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { registerRoomBrowserAudio } from "./browser-audio.js"
import { featureId } from "./programs/open-program.js"

export type RoomBrowserLinkState = { readonly client: RoomBrowserClient | null; readonly failures: number }

/** From this many failed attempts in a row the failure is logged; the link keeps retrying. */
export const roomBrowserGiveUpAfter = 3

export type RoomBrowserLinkEnvironment = {
  readonly setTimeout: (run: () => void, ms: number) => unknown
  readonly clearTimeout: (timer: unknown) => void
  /** Calls `wake` when the page comes back online or visible; returns the way to stop listening. */
  readonly onWake: (wake: () => void) => () => void
}

const browserEnvironment: RoomBrowserLinkEnvironment = {
  setTimeout: (run, ms) => setTimeout(run, ms),
  clearTimeout: timer => clearTimeout(timer as ReturnType<typeof setTimeout>),
  onWake: wake => {
    const visible = () => { if (document.visibilityState === "visible") wake() }
    window.addEventListener("online", wake); document.addEventListener("visibilitychange", visible)
    return () => { window.removeEventListener("online", wake); document.removeEventListener("visibilitychange", visible) }
  },
}

/**
 * Holds one link to the kernel for the Browser view. A link that fails to connect is closed and replaced by a
 * new one: after a growing pause, at once when the page comes back online or visible, or when the person asks.
 */
export function holdRoomBrowserLink(host: RoomBrowserHost, kernelId: KernelId, onChange: (state: RoomBrowserLinkState) => void, environment: RoomBrowserLinkEnvironment = browserEnvironment) {
  let closed = false, connected = false, connecting = false, failures = 0
  let listener = onChange
  let lastState: RoomBrowserLinkState = { client: null, failures: 0 }
  let timer: unknown = null
  let link: ReturnType<RoomBrowserHost["open"]> | null = null
  const emit = (next: RoomBrowserLinkState) => { lastState = next; listener(next) }
  const attempt = () => {
    timer = null
    if (closed || connected || connecting) return
    connecting = true
    const opened = link = host.open(kernelId)
    opened.client.then(client => {
      if (closed) return
      connecting = false; connected = true; failures = 0
      emit({ client, failures })
    }, () => {
      if (link === opened) {
        link = null
        void opened.close()
      }
      if (closed) return
      connecting = false; failures += 1
      emit({ client: null, failures })
      if (!closed && !connected && !connecting && timer === null) {
        timer = environment.setTimeout(attempt, retryDelayAfter(failures))
      }
    })
  }
  const retryNow = () => {
    if (closed || connected || connecting) return
    if (timer !== null) { environment.clearTimeout(timer); timer = null }
    attempt()
  }
  const stopWake = environment.onWake(retryNow)
  attempt()
  return {
    retryNow,
    setOnChange: (next: (state: RoomBrowserLinkState) => void) => {
      listener = next
      if (!closed) next(lastState)
    },
    close: () => {
      if (closed) return
      closed = true
      if (timer !== null) { environment.clearTimeout(timer); timer = null }
      stopWake()
      const active = link
      link = null
      if (active) void active.close()
    },
  }
}

/** The view leaves the kernel: its shown pages release their streams first, any already-sent initial home-tab open finishes cleanly, then the link goes. */
export const leaveRoomBrowser = (
  controller: { closePages(): Promise<void>; dispose?: () => void; awaitInFlightHomeOpen?: () => Promise<void> },
  held: { close(): void },
): Promise<void> => {
  controller.dispose?.()
  return controller.closePages()
    .then(() => controller.awaitInFlightHomeOpen?.())
    .finally(() => held.close())
}

export type ParkedController = {
  closePages(): Promise<void>
  dispose?: () => void
  awaitInFlightHomeOpen?: () => Promise<void>
  readonly audibleTabs?: readonly unknown[]
  subscribe?: (listener: () => void) => () => void
  refreshWindowAccess?: (soon?: boolean, waitMs?: number) => Promise<void>
  pollDelayMs?: () => number
}

export type ParkedRoomBrowser<C extends ParkedController = ParkedController> = {
  readonly held: { close(): void; setOnChange?(onChange: (state: RoomBrowserLinkState) => void): void }
  readonly controller: C
  readonly client: RoomBrowserClient
}

type StoredParked = ParkedRoomBrowser & {
  readonly timer: ReturnType<typeof setTimeout>
  readonly releaseAudio?: () => void
  readonly stopWatch?: () => void
}

export const MAX_PARKED_ROOM_BROWSERS = 3
export const PARKED_ROOM_BROWSER_IDLE_MS = 120_000

const parkedByHost = new WeakMap<RoomBrowserHost, Map<string, StoredParked>>()
const closingByHost = new WeakMap<RoomBrowserHost, Set<string>>()
const homeOpensByHost = new WeakMap<RoomBrowserHost, Map<string, Promise<void>>>()
const activeHosts = new Set<RoomBrowserHost>()
let pageHideAttached = false

const parkKey = (kernelId: string, roomId: string) => `${kernelId}\0${roomId}`

/** Serializes cold initial home-tab opens for the same `(host, kernelId, roomId)` so closing and reopening Browser within a second waits on the in-flight open instead of opening a second home tab. Returns `true` when it waited on an earlier open. */
export async function coordinateRoomBrowserHomeOpen(
  host: RoomBrowserHost,
  kernelId: string,
  roomId: string,
  run: () => Promise<void>,
): Promise<boolean> {
  const key = parkKey(kernelId, roomId)
  let map = homeOpensByHost.get(host)
  const existing = map?.get(key)
  if (existing) {
    await existing.catch(() => {})
    return true
  }
  if (!map) {
    map = new Map()
    homeOpensByHost.set(host, map)
  }
  const active = map
  const pending = Promise.resolve().then(run).finally(() => {
    if (active.get(key) === pending) active.delete(key)
    if (active.size === 0 && homeOpensByHost.get(host) === active) homeOpensByHost.delete(host)
  })
  active.set(key, pending)
  await pending
  return false
}

function onPageHide() {
  for (const host of [...activeHosts]) evictAllRoomBrowsers(host)
}

function syncPageHide() {
  if (typeof window === "undefined") return
  if (activeHosts.size > 0 && !pageHideAttached) {
    window.addEventListener("pagehide", onPageHide)
    pageHideAttached = true
  } else if (activeHosts.size === 0 && pageHideAttached) {
    window.removeEventListener("pagehide", onPageHide)
    pageHideAttached = false
  }
}

function dropParked(host: RoomBrowserHost, map: Map<string, StoredParked>, key: string): StoredParked | null {
  const entry = map.get(key)
  if (!entry) return null
  map.delete(key)
  clearTimeout(entry.timer)
  entry.stopWatch?.()
  entry.releaseAudio?.()
  if (map.size === 0) {
    parkedByHost.delete(host)
    activeHosts.delete(host)
    syncPageHide()
  }
  return entry
}

/** Reads a parked controller without claiming it (used by initial render state to avoid a LoadingMark flash). */
export function peekParkedRoomBrowser<C extends ParkedController>(host: RoomBrowserHost, kernelId: string, roomId: string): ParkedRoomBrowser<C> | null {
  const entry = parkedByHost.get(host)?.get(parkKey(kernelId, roomId))
  return entry ? { held: entry.held, controller: entry.controller as C, client: entry.client } : null
}

/** Claims a parked controller for `(host, kernelId, roomId)` and clears any stale explicit-close marker. */
export function takeParkedRoomBrowser<C extends ParkedController>(host: RoomBrowserHost, kernelId: string, roomId: string): ParkedRoomBrowser<C> | null {
  const key = parkKey(kernelId, roomId)
  closingByHost.get(host)?.delete(key)
  const map = parkedByHost.get(host)
  if (!map) return null
  const entry = dropParked(host, map, key)
  return entry ? { held: entry.held, controller: entry.controller as C, client: entry.client } : null
}

/** Parks a controller across a transient unmount, or closes it immediately if an explicit close was requested. */
export function parkRoomBrowser<C extends ParkedController>(
  host: RoomBrowserHost,
  kernelId: string,
  roomId: string,
  entry: ParkedRoomBrowser<C>,
  options: { readonly idleMs?: number; readonly maxParked?: number } = {},
): boolean {
  const key = parkKey(kernelId, roomId)
  if (closingByHost.get(host)?.delete(key)) {
    void leaveRoomBrowser(entry.controller, entry.held).catch(() => {})
    return false
  }
  let map = parkedByHost.get(host)
  if (!map) {
    map = new Map()
    parkedByHost.set(host, map)
    activeHosts.add(host)
    syncPageHide()
  }
  const previous = dropParked(host, map, key)
  if (previous) void leaveRoomBrowser(previous.controller, previous.held).catch(() => {})
  if (!parkedByHost.has(host)) {
    parkedByHost.set(host, map)
    activeHosts.add(host)
    syncPageHide()
  }
  const releaseAudio = typeof entry.controller.subscribe === "function" && Array.isArray(entry.controller.audibleTabs)
    ? registerRoomBrowserAudio(kernelId as KernelId, roomId, entry.controller as unknown as KernelBrowserController)
    : undefined
  const stopWatch = (() => {
    if (typeof entry.controller.refreshWindowAccess !== "function") return undefined
    let stopped = false
    let timer: ReturnType<typeof setTimeout> | null = null
    const read = async () => {
      if (stopped) return
      if (typeof document === "undefined" || document.visibilityState !== "hidden") {
        await entry.controller.refreshWindowAccess!(false, 25_000).catch(() => {})
      }
      if (stopped) return
      const delay = entry.controller.pollDelayMs ? entry.controller.pollDelayMs() : 1000
      timer = setTimeout(() => { void read() }, delay)
      ;(timer as { unref?: () => void }).unref?.()
    }
    const onVisible = () => {
      if (!stopped && typeof document !== "undefined" && document.visibilityState === "visible") {
        if (timer !== null) { clearTimeout(timer); timer = null }
        void read()
      }
    }
    if (typeof document !== "undefined") document.addEventListener("visibilitychange", onVisible)
    void read()
    return () => {
      stopped = true
      if (timer !== null) { clearTimeout(timer); timer = null }
      if (typeof document !== "undefined") document.removeEventListener("visibilitychange", onVisible)
    }
  })()
  const idleMs = options.idleMs ?? PARKED_ROOM_BROWSER_IDLE_MS
  const scheduleEvict = () => {
    const t = setTimeout(() => {
      const current = map?.get(key)
      if (!current) return
      // Row 1264: keep a parked Room Browser alive while any of its tabs is actively outputting audio.
      if (current.controller.audibleTabs && current.controller.audibleTabs.length > 0) {
        map!.set(key, { ...current, timer: scheduleEvict() })
        return
      }
      const expired = dropParked(host, map!, key)
      if (expired) void leaveRoomBrowser(expired.controller, expired.held).catch(() => {})
    }, idleMs)
    ;(t as { unref?: () => void }).unref?.()
    return t
  }
  const timer = scheduleEvict()
  map.set(key, { ...entry, timer, releaseAudio, stopWatch })
  const maxParked = options.maxParked ?? MAX_PARKED_ROOM_BROWSERS
  while (map.size > maxParked) {
    const oldestKey = map.keys().next().value
    if (oldestKey === undefined) break
    const evicted = dropParked(host, map, oldestKey)
    if (evicted) void leaveRoomBrowser(evicted.controller, evicted.held).catch(() => {})
  }
  return true
}

/** Evicts a parked controller immediately, or marks a mounted view as explicitly closing so its unmount releases the link at once. */
export function evictRoomBrowser(host: RoomBrowserHost, kernelId: string, roomId: string): void {
  const key = parkKey(kernelId, roomId)
  const map = parkedByHost.get(host)
  const parked = map ? dropParked(host, map, key) : null
  if (parked) {
    void leaveRoomBrowser(parked.controller, parked.held).catch(() => {})
    return
  }
  let closing = closingByHost.get(host)
  if (!closing) {
    closing = new Set()
    closingByHost.set(host, closing)
  }
  closing.add(key)
}

/** Closes every parked controller belonging to `host` (called on logout / host teardown / pagehide). */
export function evictAllRoomBrowsers(host: RoomBrowserHost): void {
  closingByHost.delete(host)
  const map = parkedByHost.get(host)
  if (!map) return
  const entries = [...map.values()]
  map.clear()
  parkedByHost.delete(host)
  activeHosts.delete(host)
  syncPageHide()
  for (const entry of entries) {
    clearTimeout(entry.timer)
    entry.stopWatch?.()
    entry.releaseAudio?.()
    void leaveRoomBrowser(entry.controller, entry.held).catch(() => {})
  }
}

/** Reconciles parked browser controllers against the shell's open views (or evicts all on teardown). */
export function syncParkedRoomBrowsers(host: RoomBrowserHost | undefined, state?: ShellState): void {
  if (!host) return
  if (!state) { evictAllRoomBrowsers(host); return }
  const map = parkedByHost.get(host)
  if (!map || map.size === 0) return
  const open = new Set<string>()
  const openBrowserKernels = new Set<string>()
  let hasUnscopedBrowser = false
  for (const desk of state.desks) {
    for (const frame of desk.windows) {
      for (const tab of tabsForFrame(frame)) {
        if (typeof tab.kernel === "string" && typeof tab.roomId === "string" && roomLayoutOf(tab).groups.some(group => group.ids.includes("browser"))) {
          open.add(parkKey(tab.kernel, tab.roomId))
        } else if (featureId(tab) === "browser" || tab.kind === "browser") {
          if (typeof tab.kernel === "string") openBrowserKernels.add(tab.kernel)
          else hasUnscopedBrowser = true
        }
      }
    }
  }
  for (const key of [...map.keys()]) {
    const kernelId = key.split("\0")[0] ?? ""
    if (!open.has(key) && !hasUnscopedBrowser && !openBrowserKernels.has(kernelId)) {
      const evicted = dropParked(host, map, key)
      if (evicted) void leaveRoomBrowser(evicted.controller, evicted.held).catch(() => {})
    }
  }
}
