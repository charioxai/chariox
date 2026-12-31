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

/** Row 745: read signed-in sites from each connected kernel browser and sign out one site on demand. */
export function useBrowserSignedInSites(host: RoomBrowserHost | undefined, kernelIds: readonly KernelId[], navigator?: Pick<Navigator, "requestKernel">) {
  const [byKernel, setByKernel] = useState<ReadonlyMap<KernelId, BrowserSitesState>>(new Map())
  const [signingOut, setSigningOut] = useState<ReadonlySet<string>>(new Set())
  const idsKey = kernelIds.join("\0")

  const mountedRef = useRef(true)
  const hostRef = useRef(host)
  const activeIdsRef = useRef<ReadonlySet<KernelId>>(new Set())
  const requestedIdsRef = useRef<Set<KernelId>>(new Set())
  const seqRef = useRef<Map<KernelId, number>>(new Map())
  const signOutQueueRef = useRef<Map<KernelId, Promise<void>>>(new Map())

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

  /**
   * Says whether the machine answered. A repeated read goes over the connection that is open anyway (`shared`) and
   * shows nothing until its answer is there.
   */
  const loadOne = useCallback(async (id: KernelId, shared?: Pick<Navigator, "requestKernel">): Promise<{ readonly answered: boolean; readonly status?: BrowserSitesState["status"] }> => {
    if (!host) return { answered: false }
    const seq = (seqRef.current.get(id) ?? 0) + 1
    seqRef.current.set(id, seq)
    const isCurrent = () => mountedRef.current && hostRef.current === host && activeIdsRef.current.has(id) && seqRef.current.get(id) === seq
    // Keep last-known site rows visible during background refreshes instead of flashing empty loading.
    if (!shared) updateKernelState(id, previous => (hasKnownSites(previous) ? previous! : { status: "loading", sites: [] }))
    const link = shared ? undefined : host.open(id)
    try {
      const reply = link
        ? await (await link.client).send(browserSignedInSitesRequest, { timeoutMs: readLimitMs, retryOnTimeout: false })
        : await boundedSend({ send: sharedSend(shared!, id) }, runAfter)(browserSignedInSitesRequest)
      if (!isCurrent()) return { answered: true }
      const parsed = parseBrowserSignedInSitesReply(reply)
      updateKernelState(id, () => ({ status: parsed.state, sites: parsed.sites }))
      return { answered: true, status: parsed.state }
    } catch {
      if (!isCurrent()) return { answered: false }
      // Keep last-known site rows when a background refresh fails; only show error when nothing was loaded yet.
      updateKernelState(id, previous => (hasKnownSites(previous) ? previous! : { status: "error", sites: [] }))
      return { answered: false }
    } finally {
      await link?.close().catch(() => {})
    }
  }, [host, updateKernelState])

  useEffect(() => {
    if (hostRef.current !== host) {
      hostRef.current = host
      requestedIdsRef.current.clear()
      seqRef.current.clear()
      setByKernel(new Map())
    }
    const nextIds = idsKey ? (idsKey.split("\0") as KernelId[]) : []
    const nextSet = new Set<KernelId>(nextIds)
    activeIdsRef.current = nextSet
    if (!host || nextIds.length === 0) {
      requestedIdsRef.current.clear()
      seqRef.current.clear()
      setByKernel(previous => (previous.size === 0 ? previous : new Map()))
      return
    }
    for (const id of [...requestedIdsRef.current]) {
      if (!nextSet.has(id)) {
        requestedIdsRef.current.delete(id)
        seqRef.current.delete(id)
      }
    }
    setByKernel(previous => {
      let changed = false
      for (const id of previous.keys()) {
        if (!nextSet.has(id)) { changed = true; break }
      }
      if (!changed) return previous
      const pruned = new Map<KernelId, BrowserSitesState>()
      for (const [id, state] of previous) {
        if (nextSet.has(id)) pruned.set(id, state)
      }
      return pruned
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
      if (!answered.some(entry => entry.answered)) throw Error("no machine answered")
    }, { intervalMs: 5000, immediate: false })
  }, [host, idsKey, loadOne, navigator])

  const markSigningOut = (key: string, active: boolean) => setSigningOut(previous => {
    const next = new Set(previous)
    if (active) next.add(key); else next.delete(key)
    return next
  })

  const signOutAction = useKeyedAction("apps.browser-sign-out", (id: KernelId, site: string) => `${id}:${site}`, async (id: KernelId, site: string) => {
    if (!host) return
    const key = `${id}:${site}`
    markSigningOut(key, true)
    // Serialize per-kernel sign-outs while preserving both requested actions so an overlapping
    // second sign-out (which may fail) can never discard the first sign-out's authoritative reply.
    const previous = signOutQueueRef.current.get(id) ?? Promise.resolve()
    let releaseQueue!: () => void
    const current = new Promise<void>(resolve => { releaseQueue = resolve })
    const tail = previous.then(() => current)
    signOutQueueRef.current.set(id, tail)
    try {
      await previous
      if (!mountedRef.current || hostRef.current !== host || !activeIdsRef.current.has(id)) return
      seqRef.current.set(id, (seqRef.current.get(id) ?? 0) + 1)
      const link = host.open(id)
      try {
        const client = await link.client
        const reply = await client.send(browserSignOutSiteRequest(site), { timeoutMs: 30_000, retryOnTimeout: false })
        if (!mountedRef.current || hostRef.current !== host || !activeIdsRef.current.has(id)) return
        // Advance sequence on commit so any read started before or during this sign-out cannot overwrite it.
        seqRef.current.set(id, (seqRef.current.get(id) ?? 0) + 1)
        const parsed = parseBrowserSignedInSitesReply(reply)
        updateKernelState(id, () => ({ status: parsed.state, sites: parsed.sites }))
      } finally {
        await link.close().catch(() => {})
      }
    } finally {
      markSigningOut(key, false)
      releaseQueue()
      if (signOutQueueRef.current.get(id) === tail) signOutQueueRef.current.delete(id)
    }
  })

  return {
    byKernel,
    signingOut,
    refresh: async (id: KernelId): Promise<BrowserSitesState["status"] | undefined> => (await loadOne(id)).status,
    signOut: signOutAction.run,
  }
}
