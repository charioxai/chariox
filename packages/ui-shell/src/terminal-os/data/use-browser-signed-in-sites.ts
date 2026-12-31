// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useMemo, useRef, useState } from "react"
import {
  boundedSend,
  deviceLockResource,
  type BrowserSignedInSite,
  type DataStore,
  type KernelId,
  type KernelLink,
  type KernelRequest,
  type KernelSendOptions,
  type Navigator,
} from "@chariox/terminal-domain"
import { browserSignedInSitesRequest, browserSignOutSiteRequest, parseBrowserSignedInSitesReply } from "@chariox/terminal-domain/settings-actions"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { pollWhileVisible } from "../visible-poll.js"
import { useOptionalDataStore } from "./data-context.js"
import { isOfflineReadError } from "./offline-read-error.js"
import { watchWindowPointerRelease } from "./pointer-reorder-hold.js"
import { useKeyedAction } from "./use-action.js"

export type BrowserSitesState =
  | { readonly status: "loading"; readonly sites: readonly BrowserSignedInSite[]; readonly stale?: boolean }
  | { readonly status: "ready"; readonly sites: readonly BrowserSignedInSite[]; readonly stale?: boolean }
  | { readonly status: "stopped"; readonly sites: readonly BrowserSignedInSite[]; readonly stale?: boolean }
  | { readonly status: "error"; readonly sites: readonly BrowserSignedInSite[]; readonly stale?: boolean }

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

function sameSites(a: readonly BrowserSignedInSite[], b: readonly BrowserSignedInSite[]): boolean {
  if (a === b) return true
  if (a.length !== b.length) return false
  for (let i = 0; i < a.length; i++) {
    if (a[i]!.site !== b[i]!.site) return false
  }
  return true
}

function alreadySignedOutError(error: unknown): boolean {
  const message = error instanceof Error ? error.message : String(error)
  return /\b((site|origin|domain|signed-in site|session cookie)[_\s]+(was\s+)?(not found|does not exist|no longer exists)|already signed out|not signed in|no saved (data|session|cookies) for)\b/i.test(message)
}

interface HostSitesCache {
  readonly byKernel: Map<KernelId, BrowserSitesState>
  readonly seq: Map<KernelId, number>
  readonly signOutQueue: Map<KernelId, Promise<void>>
  readonly listeners: Set<(id: KernelId, state: BrowserSitesState) => void>
}

interface SitesStoreBucket {
  epoch: number
  retired: boolean
  byHost: WeakMap<RoomBrowserHost, HostSitesCache>
  readonly retireListeners: Set<() => void>
  readonly settleListeners: Set<() => void>
}

// Strictly in-memory cache:
// - When a DataStore is present (every real Chariox session), entries are scoped to the store and
//   cleared synchronously on DataStore.onRetired (sign-out / principal switch) with an epoch fence.
// - Standalone tests without DataProvider fall back to a per-host WeakMap.
const storeBuckets = new WeakMap<DataStore, SitesStoreBucket>()
const standaloneHostCaches = new WeakMap<RoomBrowserHost, HostSitesCache>()

function bucketForStore(store: DataStore): SitesStoreBucket {
  let bucket = storeBuckets.get(store)
  if (!bucket) {
    bucket = { epoch: 0, retired: false, byHost: new WeakMap(), retireListeners: new Set(), settleListeners: new Set() }
    storeBuckets.set(store, bucket)
    store.onRetired(() => {
      const signedOut = typeof store.principal === "function" ? store.principal() === null : true
      bucket!.epoch += 1
      bucket!.retired = signedOut
      bucket!.byHost = new WeakMap()
      for (const onRetire of [...bucket!.retireListeners]) onRetire()
      if (!signedOut) {
        for (const onSettle of [...bucket!.settleListeners]) onSettle()
      }
    })
    store.onSettledAfterRetirement(() => {
      bucket!.retired = false
      for (const onSettle of [...bucket!.settleListeners]) onSettle()
    })
  }
  return bucket
}

function hostMapFor(store: DataStore | null): WeakMap<RoomBrowserHost, HostSitesCache> {
  return store ? bucketForStore(store).byHost : standaloneHostCaches
}

function epochFor(store: DataStore | null): number {
  return store ? bucketForStore(store).epoch : 0
}

function isRetiredStore(store: DataStore | null): boolean {
  return store ? bucketForStore(store).retired : false
}

function resolveStore(contextStore: DataStore | null, navigator?: Pick<Navigator, "requestKernel">): DataStore | null {
  if (contextStore) return contextStore
  const candidate = (navigator as { readonly data?: DataStore } | undefined)?.data
  return candidate && typeof candidate.onRetired === "function" ? candidate : null
}

function cacheForHost(store: DataStore | null, host: RoomBrowserHost): HostSitesCache {
  const map = hostMapFor(store)
  let cache = map.get(host)
  if (!cache) {
    cache = { byKernel: new Map(), seq: new Map(), signOutQueue: new Map(), listeners: new Set() }
    map.set(host, cache)
  }
  return cache
}

function seedFromHostCache(store: DataStore | null, host: RoomBrowserHost | undefined, ids: readonly KernelId[]): Map<KernelId, BrowserSitesState> {
  const seeded = new Map<KernelId, BrowserSitesState>()
  if (!host || isRetiredStore(store)) return seeded
  const cache = hostMapFor(store).get(host)
  if (!cache) return seeded
  for (const id of ids) {
    const known = cache.byKernel.get(id)
    if (known && hasKnownSites(known)) seeded.set(id, known)
  }
  return seeded
}

/** Row 745: read signed-in sites from each connected kernel browser and sign out one site on demand. */
export function useBrowserSignedInSites(host: RoomBrowserHost | undefined, kernelIds: readonly KernelId[], navigator?: Pick<Navigator, "requestKernel">) {
  const store = resolveStore(useOptionalDataStore(), navigator)
  const [byKernel, setByKernel] = useState<ReadonlyMap<KernelId, BrowserSitesState>>(() => seedFromHostCache(store, host, kernelIds))
  const [signingOut, setSigningOut] = useState<ReadonlySet<string>>(new Set())
  const [retired, setRetired] = useState(() => isRetiredStore(store))
  const [retireEpoch, setRetireEpoch] = useState(() => epochFor(store))
  const [storeVersion, setStoreVersion] = useState(0)
  const idsKey = kernelIds.join("\0")

  const mountedRef = useRef(true)
  const hostRef = useRef(host)
  const storeRef = useRef(store)
  const activeIdsRef = useRef<ReadonlySet<KernelId>>(new Set())
  const requestedIdsRef = useRef<Set<KernelId>>(new Set())
  const pointerHoldingRef = useRef(false)
  const pendingUpdatesRef = useRef<Map<KernelId, BrowserSitesState>>(new Map())

  useEffect(() => {
    mountedRef.current = true
    return () => { mountedRef.current = false }
  }, [])

  useEffect(() => {
    setRetired(isRetiredStore(store))
    if (!store) return
    const bucket = bucketForStore(store)
    const onRetire = () => {
      setRetired(isRetiredStore(store))
      setRetireEpoch(epochFor(store))
      requestedIdsRef.current.clear()
      pendingUpdatesRef.current.clear()
      setByKernel(new Map())
    }
    const onSettle = () => {
      setRetired(false)
    }
    bucket.retireListeners.add(onRetire)
    bucket.settleListeners.add(onSettle)
    const stopSub = store.subscribe(() => setStoreVersion(n => n + 1))
    return () => {
      bucket.retireListeners.delete(onRetire)
      bucket.settleListeners.delete(onSettle)
      stopSub()
    }
  }, [store])

  const commitKernelState = useCallback((id: KernelId, updater: (previous: BrowserSitesState | undefined) => BrowserSitesState) => {
    setByKernel(previous => {
      const current = previous.get(id)
      const next = updater(current)
      if (next === current || (current && next.status === current.status && Boolean(next.stale) === Boolean(current.stale) && sameSites(next.sites, current.sites))) return previous
      const updated = new Map(previous)
      updated.set(id, next)
      return updated
    })
  }, [])

  const updateKernelState = useCallback((id: KernelId, updater: (previous: BrowserSitesState | undefined) => BrowserSitesState, quiet = false) => {
    if (quiet && pointerHoldingRef.current) {
      setByKernel(previous => {
        const current = previous.get(id)
        const next = updater(current)
        if (current && hasKnownSites(current) && hasKnownSites(next) && !sameSites(current.sites, next.sites)) {
          pendingUpdatesRef.current.set(id, next)
          return previous
        }
        if (next === current || (current && next.status === current.status && Boolean(next.stale) === Boolean(current.stale) && sameSites(next.sites, current.sites))) return previous
        const updated = new Map(previous)
        updated.set(id, next)
        return updated
      })
      return
    }
    pendingUpdatesRef.current.delete(id)
    commitKernelState(id, updater)
  }, [commitKernelState])

  const stopPointerHoldRef = useRef<(() => void) | null>(null)
  useEffect(() => () => { stopPointerHoldRef.current?.(); stopPointerHoldRef.current = null }, [])

  const holdReorder = useCallback((holding: boolean) => {
    stopPointerHoldRef.current?.()
    stopPointerHoldRef.current = null
    pointerHoldingRef.current = holding
    if (holding) {
      stopPointerHoldRef.current = watchWindowPointerRelease(() => {
        stopPointerHoldRef.current = null
        pointerHoldingRef.current = false
        if (mountedRef.current && pendingUpdatesRef.current.size > 0) {
          const entries = [...pendingUpdatesRef.current.entries()]
          pendingUpdatesRef.current.clear()
          for (const [id, next] of entries) {
            if (activeIdsRef.current.has(id)) commitKernelState(id, () => next)
          }
        }
      })
    } else if (pendingUpdatesRef.current.size > 0) {
      const entries = [...pendingUpdatesRef.current.entries()]
      pendingUpdatesRef.current.clear()
      for (const [id, next] of entries) {
        if (activeIdsRef.current.has(id)) commitKernelState(id, () => next)
      }
    }
  }, [commitKernelState])

  const publishKnownState = useCallback((targetStore: DataStore | null, expectedEpoch: number, targetHost: RoomBrowserHost, id: KernelId, next: BrowserSitesState) => {
    if (epochFor(targetStore) !== expectedEpoch || isRetiredStore(targetStore)) return
    const cache = cacheForHost(targetStore, targetHost)
    if (hasKnownSites(next)) {
      cache.byKernel.set(id, next)
      for (const listener of cache.listeners) listener(id, next)
    }
  }, [])

  useEffect(() => {
    if (!host || retired) return
    const cache = cacheForHost(store, host)
    const onUpdate = (id: KernelId, next: BrowserSitesState) => {
      if (!mountedRef.current || hostRef.current !== host || storeRef.current !== store || !activeIdsRef.current.has(id)) return
      updateKernelState(id, () => next, true)
    }
    cache.listeners.add(onUpdate)
    return () => { cache.listeners.delete(onUpdate) }
  }, [store, host, retired, updateKernelState])

  /**
   * Says whether the machine answered. A repeated read goes over the connection that is open anyway (`shared`) and
   * shows nothing until its answer is there.
   */
  const loadOne = useCallback(async (id: KernelId, shared?: Pick<Navigator, "requestKernel">): Promise<{ readonly answered: boolean; readonly status?: BrowserSitesState["status"] }> => {
    if (!host || isRetiredStore(store)) return { answered: false }
    const startEpoch = epochFor(store)
    const cache = cacheForHost(store, host)
    const seq = (cache.seq.get(id) ?? 0) + 1
    cache.seq.set(id, seq)
    const isCurrent = () => mountedRef.current && hostRef.current === host && storeRef.current === store && epochFor(store) === startEpoch && !isRetiredStore(store) && activeIdsRef.current.has(id) && cache.seq.get(id) === seq
    // Keep last-known site rows visible during background refreshes instead of flashing empty loading.
    if (!shared) updateKernelState(id, previous => (hasKnownSites(previous) ? previous! : { status: "loading", sites: [] }))
    const link = shared ? undefined : host.open(id)
    try {
      const reply = link
        ? await (await link.client).send(browserSignedInSitesRequest, { timeoutMs: readLimitMs, retryOnTimeout: false })
        : await boundedSend({ send: sharedSend(shared!, id) }, runAfter)(browserSignedInSitesRequest)
      if (epochFor(store) !== startEpoch || isRetiredStore(store) || cache.seq.get(id) !== seq) return { answered: true }
      const parsed = parseBrowserSignedInSitesReply(reply)
      const next: BrowserSitesState = { status: parsed.state, sites: parsed.sites, stale: false }
      publishKnownState(store, startEpoch, host, id, next)
      if (isCurrent()) updateKernelState(id, () => next, Boolean(shared))
      return { answered: true, status: parsed.state }
    } catch (error) {
      if (!isCurrent()) return { answered: false }
      // Only keep last-known site rows when the machine cannot be reached; an explicit refusal clears the cache and shows the error.
      if (isOfflineReadError(error)) {
        updateKernelState(id, previous => (hasKnownSites(previous) ? { ...previous!, stale: true } : { status: "error", sites: [] }))
      } else {
        cache.byKernel.delete(id)
        const errorState: BrowserSitesState = { status: "error", sites: [], stale: false }
        for (const listener of cache.listeners) listener(id, errorState)
        commitKernelState(id, () => errorState)
      }
      return { answered: false }
    } finally {
      await link?.close().catch(() => {})
    }
  }, [store, host, publishKnownState, updateKernelState, commitKernelState])

  useEffect(() => {
    const nextIds = idsKey ? (idsKey.split("\0") as KernelId[]) : []
    const nextSet = new Set<KernelId>(nextIds)
    if (hostRef.current !== host || storeRef.current !== store) {
      hostRef.current = host
      storeRef.current = store
      requestedIdsRef.current.clear()
      pendingUpdatesRef.current.clear()
      setByKernel(seedFromHostCache(store, host, nextIds))
    }
    activeIdsRef.current = nextSet
    if (!host || retired || nextIds.length === 0) {
      requestedIdsRef.current.clear()
      pendingUpdatesRef.current.clear()
      setByKernel(previous => (previous.size === 0 ? previous : new Map()))
      return
    }
    for (const id of [...requestedIdsRef.current]) {
      if (!nextSet.has(id)) requestedIdsRef.current.delete(id)
    }
    setByKernel(previous => {
      const cache = hostMapFor(store).get(host)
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
  }, [store, host, retired, retireEpoch, idsKey, loadOne])

  // The machine does not tell when its Browser starts or stops: ask again while the person looks at the page.
  useEffect(() => {
    if (!host || !navigator || !idsKey || retired) return
    const ids = idsKey.split("\0") as KernelId[]
    return pollWhileVisible(async () => {
      const answered = await Promise.all(ids.map(id => loadOne(id, navigator)))
      if (!answered.some(entry => entry.answered)) throw Error("no machine answered")
    }, { intervalMs: 5000, immediate: false })
  }, [host, idsKey, retired, retireEpoch, loadOne, navigator])

  const markSigningOut = (key: string, active: boolean) => setSigningOut(previous => {
    const next = new Set(previous)
    if (active) next.add(key); else next.delete(key)
    return next
  })

  const signOutAction = useKeyedAction("apps.browser-sign-out", (id: KernelId, site: string) => `${id}:${site}`, async (id: KernelId, site: string) => {
    if (!host || isRetiredStore(store)) return
    const targetHost = host
    const targetStore = store
    const startEpoch = epochFor(targetStore)
    const cache = cacheForHost(targetStore, targetHost)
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
      if (epochFor(targetStore) !== startEpoch || isRetiredStore(targetStore)) return
      cache.seq.set(id, (cache.seq.get(id) ?? 0) + 1)
      const link = targetHost.open(id)
      try {
        const client = await link.client
        const reply = await client.send(browserSignOutSiteRequest(site), { timeoutMs: 30_000, retryOnTimeout: false })
        if (epochFor(targetStore) !== startEpoch || isRetiredStore(targetStore)) return
        // Advance sequence on commit so any read started before or during this sign-out cannot overwrite it,
        // and update the shared host cache even if Settings closed while sign-out was in flight.
        cache.seq.set(id, (cache.seq.get(id) ?? 0) + 1)
        const parsed = parseBrowserSignedInSitesReply(reply)
        const nextState: BrowserSitesState = { status: parsed.state, sites: parsed.sites, stale: false }
        publishKnownState(targetStore, startEpoch, targetHost, id, nextState)
        if (mountedRef.current && hostRef.current === targetHost && storeRef.current === targetStore && activeIdsRef.current.has(id)) {
          commitKernelState(id, () => nextState)
        }
      } catch (err) {
        if (epochFor(targetStore) !== startEpoch || isRetiredStore(targetStore)) return
        // If the site was already signed out elsewhere, quietly drop it without throwing an error in the person's face.
        if (alreadySignedOutError(err)) {
          cache.seq.set(id, (cache.seq.get(id) ?? 0) + 1)
          const existing = cache.byKernel.get(id)
          const nextSites = (existing?.sites ?? []).filter(entry => entry.site !== site)
          const nextState: BrowserSitesState = { status: existing?.status === "stopped" ? "stopped" : "ready", sites: nextSites, stale: false }
          publishKnownState(targetStore, startEpoch, targetHost, id, nextState)
          if (mountedRef.current && hostRef.current === targetHost && storeRef.current === targetStore && activeIdsRef.current.has(id)) {
            commitKernelState(id, () => nextState)
          }
          return
        }
        throw err
      } finally {
        await link.close().catch(() => {})
      }
    } finally {
      if (mountedRef.current) markSigningOut(key, false)
      releaseQueue()
      if (cache.signOutQueue.get(id) === tail) cache.signOutQueue.delete(id)
    }
  })

  // Hide any kernel whose screen is currently locked (and hide everything when store is retired).
  const visibleByKernel = useMemo(() => {
    void storeVersion
    if (retired) return new Map<KernelId, BrowserSitesState>()
    if (!store) return byKernel
    let lockedAny = false
    for (const id of byKernel.keys()) {
      const lock = store.view(deviceLockResource, id, undefined)
      if (lock.state === "data" && lock.data.enforced_for_client && (lock.data.locked || lock.data.chariox_locked)) {
        lockedAny = true
        break
      }
    }
    if (!lockedAny) return byKernel
    const filtered = new Map<KernelId, BrowserSitesState>()
    for (const [id, state] of byKernel) {
      const lock = store.view(deviceLockResource, id, undefined)
      if (lock.state === "data" && lock.data.enforced_for_client && (lock.data.locked || lock.data.chariox_locked)) continue
      filtered.set(id, state)
    }
    return filtered
  }, [byKernel, retired, store, storeVersion])

  return {
    byKernel: visibleByKernel,
    signingOut,
    holdReorder,
    refresh: async (id: KernelId): Promise<BrowserSitesState["status"] | undefined> => (await loadOne(id)).status,
    signOut: signOutAction.run,
  }
}
