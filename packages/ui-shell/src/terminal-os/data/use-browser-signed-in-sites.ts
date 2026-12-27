// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useRef, useState } from "react"
import {
  boundedSend,
  browserSignedInSitesRequest,
  browserSignOutSiteRequest,
  parseBrowserSignedInSitesReply,
  type BrowserSignedInSite,
  type KernelId,
  type KernelLink,
  type KernelRequest,
  type KernelSendOptions,
  type Navigator,
} from "@chariox/terminal-domain"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { pollWhileVisible } from "../visible-poll.js"
import { useKeyedAction } from "./use-action.js"

export type BrowserSitesState =
  | { readonly status: "loading"; readonly sites: readonly BrowserSignedInSite[] }
  | { readonly status: "ready"; readonly sites: readonly BrowserSignedInSite[] }
  | { readonly status: "stopped"; readonly sites: readonly BrowserSignedInSite[] }
  | { readonly status: "error"; readonly sites: readonly BrowserSignedInSite[] }

/** How long a machine may take to say which sites are signed in. */
const readLimitMs = 15_000

const runAfter = (run: () => void, delayMs: number) => {
  const timer = setTimeout(run, delayMs)
  return () => clearTimeout(timer)
}

const sharedSend = (shared: Pick<Navigator, "requestKernel">, id: KernelId): KernelLink["send"] =>
  <T>(request: KernelRequest, options?: KernelSendOptions) => shared.requestKernel(id, request, options) as Promise<T>

const hasKnownSites = (state: BrowserSitesState | undefined): boolean =>
  state?.status === "ready" || state?.status === "stopped"

interface HostSitesCache {
  readonly byKernel: Map<KernelId, BrowserSitesState>
  readonly seq: Map<KernelId, number>
  readonly signOutQueue: Map<KernelId, Promise<void>>
  readonly listeners: Set<(id: KernelId, state: BrowserSitesState) => void>
}

// Strictly in-memory per RoomBrowserHost session (GC'd with the host, never persisted or shared across hosts).
const hostCaches = new WeakMap<RoomBrowserHost, HostSitesCache>()

function cacheForHost(host: RoomBrowserHost): HostSitesCache {
  let cache = hostCaches.get(host)
  if (!cache) {
    cache = { byKernel: new Map(), seq: new Map(), signOutQueue: new Map(), listeners: new Set() }
    hostCaches.set(host, cache)
  }
  return cache
}

function seedFromHostCache(host: RoomBrowserHost | undefined, ids: readonly KernelId[]): Map<KernelId, BrowserSitesState> {
  const seeded = new Map<KernelId, BrowserSitesState>()
  if (!host) return seeded
  const cache = hostCaches.get(host)
  if (!cache) return seeded
  for (const id of ids) {
    const known = cache.byKernel.get(id)
    if (known && hasKnownSites(known)) seeded.set(id, known)
  }
  return seeded
}

/** Row 745: read signed-in sites from each connected kernel browser and sign out one site on demand. */
export function useBrowserSignedInSites(host: RoomBrowserHost | undefined, kernelIds: readonly KernelId[], navigator?: Pick<Navigator, "requestKernel">) {
  const [byKernel, setByKernel] = useState<ReadonlyMap<KernelId, BrowserSitesState>>(() => seedFromHostCache(host, kernelIds))
  const [signingOut, setSigningOut] = useState<ReadonlySet<string>>(new Set())
  const idsKey = kernelIds.join("\0")

  const mountedRef = useRef(true)
  const hostRef = useRef(host)
  const activeIdsRef = useRef<ReadonlySet<KernelId>>(new Set())
  const requestedIdsRef = useRef<Set<KernelId>>(new Set())

  useEffect(() => {
    mountedRef.current = true
    return () => { mountedRef.current = false }
  }, [])

  const updateKernelState = useCallback((id: KernelId, updater: (previous: BrowserSitesState | undefined) => BrowserSitesState) => {
    setByKernel(previous => {
      const current = previous.get(id)
      const next = updater(current)
      if (next === current || (current && next.status === current.status && JSON.stringify(next.sites) === JSON.stringify(current.sites))) return previous
      const updated = new Map(previous)
      updated.set(id, next)
      return updated
    })
  }, [])

  const publishKnownState = useCallback((targetHost: RoomBrowserHost, id: KernelId, next: BrowserSitesState) => {
    const cache = cacheForHost(targetHost)
    if (hasKnownSites(next)) {
      cache.byKernel.set(id, next)
      for (const listener of cache.listeners) listener(id, next)
    }
  }, [])

  useEffect(() => {
    if (!host) return
    const cache = cacheForHost(host)
    const onUpdate = (id: KernelId, next: BrowserSitesState) => {
      if (!mountedRef.current || hostRef.current !== host || !activeIdsRef.current.has(id)) return
      updateKernelState(id, () => next)
    }
    cache.listeners.add(onUpdate)
    return () => { cache.listeners.delete(onUpdate) }
  }, [host, updateKernelState])

  /**
   * Says whether the machine answered. A repeated read goes over the connection that is open anyway (`shared`) and
   * shows nothing until its answer is there.
   */
  const loadOne = useCallback(async (id: KernelId, shared?: Pick<Navigator, "requestKernel">): Promise<boolean> => {
    if (!host) return false
    const cache = cacheForHost(host)
    const seq = (cache.seq.get(id) ?? 0) + 1
    cache.seq.set(id, seq)
    const isCurrent = () => mountedRef.current && hostRef.current === host && activeIdsRef.current.has(id) && cache.seq.get(id) === seq
    // Keep last-known site rows visible during background refreshes instead of flashing empty loading.
    if (!shared) updateKernelState(id, previous => (hasKnownSites(previous) ? previous! : { status: "loading", sites: [] }))
    const link = shared ? undefined : host.open(id)
    try {
      const reply = link
        ? await (await link.client).send(browserSignedInSitesRequest, { timeoutMs: readLimitMs, retryOnTimeout: false })
        : await boundedSend({ send: sharedSend(shared!, id) }, runAfter)(browserSignedInSitesRequest)
      if (cache.seq.get(id) !== seq) return true
      const parsed = parseBrowserSignedInSitesReply(reply)
      const next: BrowserSitesState = { status: parsed.state, sites: parsed.sites }
      publishKnownState(host, id, next)
      if (isCurrent()) updateKernelState(id, () => next)
      return true
    } catch {
      if (!isCurrent()) return false
      // Keep last-known site rows when a background refresh fails; only show error when nothing was loaded yet.
      updateKernelState(id, previous => (hasKnownSites(previous) ? previous! : { status: "error", sites: [] }))
      return false
    } finally {
      await link?.close().catch(() => {})
    }
  }, [host, publishKnownState, updateKernelState])

  useEffect(() => {
    const nextIds = idsKey ? (idsKey.split("\0") as KernelId[]) : []
    const nextSet = new Set<KernelId>(nextIds)
    if (hostRef.current !== host) {
      hostRef.current = host
      requestedIdsRef.current.clear()
      setByKernel(seedFromHostCache(host, nextIds))
    }
    activeIdsRef.current = nextSet
    if (!host || nextIds.length === 0) {
      requestedIdsRef.current.clear()
      setByKernel(previous => (previous.size === 0 ? previous : new Map()))
      return
    }
    for (const id of [...requestedIdsRef.current]) {
      if (!nextSet.has(id)) requestedIdsRef.current.delete(id)
    }
    setByKernel(previous => {
      const cache = hostCaches.get(host)
      let changed = false
      const next = new Map<KernelId, BrowserSitesState>()
      for (const id of nextIds) {
        const existing = previous.get(id)
        if (existing) {
          next.set(id, existing)
        } else {
          const cached = cache?.byKernel.get(id)
          if (cached && hasKnownSites(cached)) {
            next.set(id, cached)
            changed = true
          }
        }
      }
      if (!changed && next.size === previous.size) return previous
      return next
    })
    for (const id of nextIds) {
      if (!requestedIdsRef.current.has(id)) {
        requestedIdsRef.current.add(id)
        void loadOne(id)
      }
    }
  }, [host, idsKey, loadOne])

  // The machine does not tell when its Browser starts or stops: ask again while the person looks at the page.
  useEffect(() => {
    if (!host || !navigator || !idsKey) return
    const ids = idsKey.split("\0") as KernelId[]
    return pollWhileVisible(async () => {
      const answered = await Promise.all(ids.map(id => loadOne(id, navigator)))
      if (!answered.includes(true)) throw Error("no machine answered")
    }, { intervalMs: 5000, immediate: false })
  }, [host, idsKey, loadOne, navigator])

  const markSigningOut = (key: string, active: boolean) => setSigningOut(previous => {
    const next = new Set(previous)
    if (active) next.add(key); else next.delete(key)
    return next
  })

  const signOutAction = useKeyedAction("apps.browser-sign-out", (id: KernelId, site: string) => `${id}:${site}`, async (id: KernelId, site: string) => {
    if (!host) return
    const targetHost = host
    const cache = cacheForHost(targetHost)
    const key = `${id}:${site}`
    markSigningOut(key, true)
    // Serialize per-kernel sign-outs across mounts while preserving both requested actions so an overlapping
    // second sign-out (which may fail) can never discard the first sign-out's authoritative reply.
    const previous = cache.signOutQueue.get(id) ?? Promise.resolve()
    let releaseQueue!: () => void
    const current = new Promise<void>(resolve => { releaseQueue = resolve })
    const tail = previous.then(() => current)
    cache.signOutQueue.set(id, tail)
    try {
      await previous
      cache.seq.set(id, (cache.seq.get(id) ?? 0) + 1)
      const link = targetHost.open(id)
      try {
        const client = await link.client
        const reply = await client.send(browserSignOutSiteRequest(site), { timeoutMs: 30_000, retryOnTimeout: false })
        // Advance sequence on commit so any read started before or during this sign-out cannot overwrite it,
        // and update the shared host cache even if Settings closed while sign-out was in flight.
        cache.seq.set(id, (cache.seq.get(id) ?? 0) + 1)
        const parsed = parseBrowserSignedInSitesReply(reply)
        const nextState: BrowserSitesState = { status: parsed.state, sites: parsed.sites }
        publishKnownState(targetHost, id, nextState)
        if (mountedRef.current && hostRef.current === targetHost && activeIdsRef.current.has(id)) {
          updateKernelState(id, () => nextState)
        }
      } finally {
        await link.close().catch(() => {})
      }
    } finally {
      if (mountedRef.current) markSigningOut(key, false)
      releaseQueue()
      if (cache.signOutQueue.get(id) === tail) cache.signOutQueue.delete(id)
    }
  })

  return {
    byKernel,
    signingOut,
    refresh: async (id: KernelId): Promise<void> => { await loadOne(id) },
    signOut: signOutAction.run,
  }
}
