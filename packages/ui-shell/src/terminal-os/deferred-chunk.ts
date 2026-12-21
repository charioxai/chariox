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

export function deferredChunk<M extends object>(scope: string, importChunk: () => Promise<M>): DeferredChunk<M> {
  let state: DeferredChunkState<M> = "loading"
  let chunk: Promise<M> | undefined
  const waiting = new Set<() => void>()
  const settle = (next: DeferredChunkState<M>) => {
    state = next
    for (const wake of [...waiting]) {
      try { wake() } catch { /* isolate one waiting subscriber so others still wake */ }
    }
  }
  // A failed load is forgotten, so a runtime that fetches a failed module again loads it on the next use. Chrome keeps the failure for the
  // life of the page, so a view whose chunk failed offers a reload (ChunkLoadFailed).
  const load = (): Promise<M> => {
    if (chunk) return chunk
    if (state === "failed") settle("loading")
    let pending: Promise<M>
    try { pending = importChunk() } catch (error) { pending = Promise.reject(error) }
    return chunk = pending.then(module => { settle(module); return module }, (error: unknown) => { chunk = undefined; reportUiError(scope, error); settle("failed"); throw error })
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
  if (state === "loading") void chunk.load().catch(() => {})
  // A component drawn after a failed load asks again once; one already drawn keeps the failure rather than asking on every render.
  useEffect(() => { if (chunk.state() === "failed") void chunk.load().catch(() => {}) }, [chunk])
  return state
}
