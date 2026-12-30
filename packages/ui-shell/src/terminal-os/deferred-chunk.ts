// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useSyncExternalStore } from "react"
import { reportUiError } from "./ui-error.js"

/** Code a cold page does not load: its module once it is in, "loading" until then, "failed" when its load failed. */
export type DeferredChunkState<M> = M | "loading" | "failed"
export type DeferredChunk<M> = {
  /** Starts the load once; every later call answers with the same load, and a call after a failed load starts it again. */
  readonly load: () => Promise<M>
  readonly state: () => DeferredChunkState<M>
  readonly subscribe: (wake: () => void) => () => void
}

const CHUNK_FETCH_FAILURE = /Failed to fetch dynamically imported module|Importing a module script failed|error loading dynamically imported module/i
const CHUNK_RETRY_DELAYS_MS = [300, 700] as const

const chunkFailureListeners = new Set<() => void>()
const trackedForegroundLoads = new WeakSet<Promise<unknown>>()
let activeForegroundChunks = 0
const foregroundIdleWaiters: (() => void)[] = []

function trackForegroundLoad(loading: Promise<unknown>): void {
  if (trackedForegroundLoads.has(loading)) return
  trackedForegroundLoads.add(loading)
  activeForegroundChunks += 1
  const done = () => {
    activeForegroundChunks = Math.max(0, activeForegroundChunks - 1)
    if (activeForegroundChunks === 0) {
      for (const wake of foregroundIdleWaiters.splice(0)) wake()
    }
  }
  void loading.then(done, done)
}

/** Resolves at once when no mounted surface is waiting on a chunk, else once all active user-triggered chunk loads settle. */
export function waitForForegroundChunks(): Promise<void> {
  if (activeForegroundChunks === 0) return Promise.resolve()
  return new Promise(resolve => { foregroundIdleWaiters.push(resolve) })
}

/** Subscribes to failed dynamic chunk fetches (e.g. HTTP 404 after a deploy) for on-demand build checks. */
export function subscribeChunkLoadFailure(listener: () => void): () => void {
  chunkFailureListeners.add(listener)
  return () => { chunkFailureListeners.delete(listener) }
}

/** Notifies subscribers that a dynamic chunk fetch failed after retries. */
export function notifyChunkLoadFailure(): void {
  for (const listener of [...chunkFailureListeners]) {
    try { listener() } catch { /* isolate watcher errors from chunk callers */ }
  }
}

function isChunkFetchFailure(error: unknown): error is TypeError {
  return error instanceof TypeError && CHUNK_FETCH_FAILURE.test(error.message)
}

function sameOriginFailedChunkUrl(error: TypeError, currentOrigin: string | undefined): string | null {
  if (!currentOrigin) return null
  const match = error.message.match(/https?:\/\/[^\s'"]+/)
  if (!match) return null
  const raw = match[0].replace(/[),.;]+$/, "")
  try {
    const parsed = new URL(raw)
    if (parsed.origin !== currentOrigin) return null
    parsed.searchParams.delete("load_retry")
    return parsed.href
  } catch {
    return null
  }
}

let nextLoadRetryToken = 1

function defaultModuleOrigin(): string | undefined {
  try {
    const parsed = new URL(import.meta.url)
    return parsed.protocol === "http:" || parsed.protocol === "https:" ? parsed.origin : undefined
  } catch {
    return undefined
  }
}

function withRetryQuery(url: string, token: number): string {
  const hash = url.indexOf("#")
  const address = hash < 0 ? url : url.slice(0, hash)
  const fragment = hash < 0 ? "" : url.slice(hash)
  return `${address}${address.includes("?") ? "&" : "?"}load_retry=${token}${fragment}`
}

/** Retries a transient chunk fetch failure quietly before failing. When the browser names a same-origin module URL, cache-busting bypasses Chrome's cached failed module-map entry. */
export async function loadDeferredChunkWithRetry<M extends object>(
  importChunk: () => Promise<M>,
  options: {
    readonly delaysMs?: readonly number[]
    readonly wait?: (ms: number) => Promise<void>
    readonly importUrl?: (url: string) => Promise<M>
    readonly origin?: string | undefined
    readonly nextToken?: () => number
  } = {},
): Promise<M> {
  const delays = options.delaysMs ?? CHUNK_RETRY_DELAYS_MS
  const wait = options.wait ?? (ms => new Promise<void>(resolve => setTimeout(resolve, ms)))
  const importUrl = options.importUrl ?? ((url: string) => import(/* @vite-ignore */ url) as Promise<M>)
  const origin = "origin" in options ? options.origin : defaultModuleOrigin()
  const nextToken = options.nextToken ?? (() => nextLoadRetryToken++)
  let lastError: unknown
  let retryUrl: string | null = null
  for (let attempt = 0; ; attempt++) {
    try {
      return attempt === 0 || !retryUrl
        ? await importChunk()
        : await importUrl(withRetryQuery(retryUrl, nextToken()))
    } catch (error) {
      lastError = error
      if (!isChunkFetchFailure(error) || attempt >= delays.length) throw lastError
      retryUrl ??= sameOriginFailedChunkUrl(error, origin)
      await wait(delays[attempt]!)
    }
  }
}

export function deferredChunk<M extends object>(
  scope: string,
  importChunk: () => Promise<M>,
  wrap?: (loading: Promise<M>) => Promise<M>,
): DeferredChunk<M> {
  let state: DeferredChunkState<M> = "loading"
  let chunk: Promise<M> | undefined
  let nextRetryToken = 1
  const waiting = new Set<() => void>()
  const settle = (next: DeferredChunkState<M>) => {
    state = next
    for (const wake of [...waiting]) {
      try { wake() } catch { /* isolate one waiting subscriber so others still wake */ }
    }
  }
  // A transient fetch failure gets two quiet retries (with a fresh query on Chrome so its cached failed module-map entry is
  // bypassed). Once retries fail, the promise is forgotten so a later open can ask again, and the view offers Reload Chariox.
  const load = (): Promise<M> => {
    if (chunk) return chunk
    if (state === "failed") settle("loading")
    let pending: Promise<M>
    try {
      const loading = loadDeferredChunkWithRetry(importChunk, { nextToken: () => nextRetryToken++ })
      pending = wrap ? wrap(loading) : loading
    } catch (error) { pending = Promise.reject(error) }
    return chunk = pending.then(module => { settle(module); return module }, (error: unknown) => {
      chunk = undefined
      reportUiError(scope, error)
      settle("failed")
      if (isChunkFetchFailure(error)) notifyChunkLoadFailure()
      throw error
    })
  }
  return {
    load,
    state: () => state,
    subscribe: wake => { waiting.add(wake); return () => { waiting.delete(wake) } },
  }
}

/** The chunk as a component reads it, its load started by the first component that asks. Not a Suspense boundary: React keeps a boundary's content back for up to 300 ms after its fallback showed. */
export function useDeferredChunk<M>(chunk: DeferredChunk<M>): DeferredChunkState<M> {
  const state = useSyncExternalStore(chunk.subscribe, chunk.state, chunk.state)
  if (state === "loading") {
    const loading = chunk.load()
    trackForegroundLoad(loading)
    void loading.catch(() => {})
  }
  // A component drawn after a failed load asks again once; one already drawn keeps the failure rather than asking on every render.
  useEffect(() => {
    if (chunk.state() === "failed") {
      const loading = chunk.load()
      trackForegroundLoad(loading)
      void loading.catch(() => {})
    }
  }, [chunk])
  return state
}
