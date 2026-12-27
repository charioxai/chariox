// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useRef, useState, type SetStateAction } from "react"
import type { DataStore, KernelId } from "@chariox/terminal-domain"
import { reportUiError } from "../ui-error.js"
import { pollDone, pollWhileVisible } from "../visible-poll.js"
import { useOptionalDataStore } from "./data-context.js"

interface SpeechCacheEntry {
  value: unknown
  hasValue: boolean
  generation: number
  readonly listeners: Set<(value: unknown) => void>
}

interface SpeechStoreBucket {
  epoch: number
  byOwner: WeakMap<object, Map<string, SpeechCacheEntry>>
  readonly retireListeners: Set<() => void>
}

// Strictly in-memory caches:
// - When a DataStore is present (every real Chariox session), entries are scoped to the store and
//   cleared synchronously on DataStore.onRetired (sign-out / principal switch) with an epoch fence.
// - Standalone unit tests without DataProvider fall back to a per-owner WeakMap.
const storeBuckets = new WeakMap<DataStore, SpeechStoreBucket>()
const standaloneCache = new WeakMap<object, Map<string, SpeechCacheEntry>>()

function bucketForStore(store: DataStore): SpeechStoreBucket {
  let bucket = storeBuckets.get(store)
  if (!bucket) {
    bucket = { epoch: 0, byOwner: new WeakMap(), retireListeners: new Set() }
    storeBuckets.set(store, bucket)
    store.onRetired(() => {
      bucket!.epoch += 1
      bucket!.byOwner = new WeakMap()
      for (const onRetire of [...bucket!.retireListeners]) onRetire()
    })
  }
  return bucket
}

function ownerMapFor(store: DataStore | null): WeakMap<object, Map<string, SpeechCacheEntry>> {
  return store ? bucketForStore(store).byOwner : standaloneCache
}

function epochFor(store: DataStore | null): number {
  return store ? bucketForStore(store).epoch : 0
}

function cacheEntryFor(store: DataStore | null, owner: object, key: string): SpeechCacheEntry {
  const byOwner = ownerMapFor(store)
  let byKey = byOwner.get(owner)
  if (!byKey) {
    byKey = new Map()
    byOwner.set(owner, byKey)
  }
  let entry = byKey.get(key)
  if (!entry) {
    entry = { value: null, hasValue: false, generation: 0, listeners: new Set() }
    byKey.set(key, entry)
  }
  return entry
}

function readCachedStatus<T>(store: DataStore | null, owner: object, key: string): T | null {
  const entry = ownerMapFor(store).get(owner)?.get(key)
  return entry?.hasValue ? (entry.value as T) : null
}

function resolveStore(contextStore: DataStore | null, owner: object): DataStore | null {
  if (contextStore) return contextStore
  const candidate = (owner as { readonly data?: DataStore }).data
  return candidate && typeof candidate.onRetired === "function" ? candidate : null
}

// Neither speech service has a settings feed. Keep the selected machine current
// while Voice is open, including changes made from another client.
export function useSpeechStatus<T extends { readonly model?: { readonly state: string } }>(
  source: { status(kernelId: KernelId): Promise<T> },
  kernelId: KernelId,
  operation: "dictation.status" | "voice.status",
  cacheOwner?: object,
) {
  const owner = cacheOwner ?? source
  const store = resolveStore(useOptionalDataStore(), owner)
  const cacheKey = `${operation}\0${kernelId}`
  const currentEpoch = epochFor(store)
  const [state, setState] = useState<{
    readonly store: DataStore | null
    readonly epoch: number
    readonly owner: object
    readonly key: string
    readonly value: T | null
  }>(() => ({
    store,
    epoch: currentEpoch,
    owner,
    key: cacheKey,
    value: readCachedStatus<T>(store, owner, cacheKey),
  }))
  const [unreadable, setUnreadable] = useState(false)
  const [revision, setRevision] = useState(0)
  const localGeneration = useRef(0)

  const status: T | null = state.store === store
    && state.epoch === currentEpoch
    && state.owner === owner
    && state.key === cacheKey
    ? state.value
    : readCachedStatus<T>(store, owner, cacheKey)

  const commitStatus = useCallback((next: SetStateAction<T | null>, bumpGeneration: boolean, expectedEpoch?: number) => {
    const activeEpoch = epochFor(store)
    if (expectedEpoch !== undefined && activeEpoch !== expectedEpoch) return
    const cached = cacheEntryFor(store, owner, cacheKey)
    const current = cached.hasValue ? (cached.value as T) : null
    const resolved = typeof next === "function"
      ? (next as (previous: T | null) => T | null)(current)
      : next
    if (bumpGeneration) cached.generation += 1
    if (resolved === null) {
      cached.value = null
      cached.hasValue = false
    } else {
      cached.value = resolved
      cached.hasValue = true
    }
    for (const listener of cached.listeners) listener(resolved)
    setState(previous => (
      previous.store === store
      && previous.epoch === activeEpoch
      && previous.owner === owner
      && previous.key === cacheKey
      && Object.is(previous.value, resolved)
        ? previous
        : { store, epoch: activeEpoch, owner, key: cacheKey, value: resolved }
    ))
  }, [store, owner, cacheKey])

  const captureEpoch = useCallback(() => epochFor(store), [store])

  const setStatus = useCallback((next: SetStateAction<T | null>, expectedEpoch?: number) => {
    commitStatus(next, true, expectedEpoch)
  }, [commitStatus])

  useEffect(() => {
    const cached = cacheEntryFor(store, owner, cacheKey)
    const onSharedUpdate = (value: unknown) => {
      const activeEpoch = epochFor(store)
      const next = value as T | null
      setState(previous => (
        previous.store === store
        && previous.epoch === activeEpoch
        && previous.owner === owner
        && previous.key === cacheKey
        && Object.is(previous.value, next)
          ? previous
          : { store, epoch: activeEpoch, owner, key: cacheKey, value: next }
      ))
    }
    cached.listeners.add(onSharedUpdate)
    const bucket = store ? bucketForStore(store) : null
    const onRetire = () => {
      ++localGeneration.current
      setUnreadable(false)
      setState({ store, epoch: epochFor(store), owner, key: cacheKey, value: null })
    }
    bucket?.retireListeners.add(onRetire)
    return () => {
      cached.listeners.delete(onSharedUpdate)
      bucket?.retireListeners.delete(onRetire)
    }
  }, [store, owner, cacheKey])

  useEffect(() => {
    setUnreadable(false)
    const startEpoch = epochFor(store)
    const cached = cacheEntryFor(store, owner, cacheKey)
    const currentLocal = ++localGeneration.current
    let intervalMs = 1000
    const stop = pollWhileVisible(async () => {
      if (currentLocal !== localGeneration.current || epochFor(store) !== startEpoch) return pollDone
      const readGeneration = cached.generation
      try {
        const next = await source.status(kernelId)
        if (currentLocal !== localGeneration.current || epochFor(store) !== startEpoch) return pollDone
        if (cached.generation !== readGeneration) return
        intervalMs = next.model?.state === "downloading" ? 500 : 1000
        commitStatus(previous => (JSON.stringify(previous) === JSON.stringify(next) ? previous : next), false, startEpoch)
        setUnreadable(false)
      } catch (error) {
        if (currentLocal !== localGeneration.current || epochFor(store) !== startEpoch) return pollDone
        reportUiError(operation, error)
        setUnreadable(true)
        throw error
      }
    }, { get intervalMs() { return intervalMs } })
    return () => { ++localGeneration.current; stop() }
  }, [source, store, owner, cacheKey, kernelId, operation, revision, commitStatus])

  // Invalidate outstanding reads synchronously, before React paints a choice.
  const pause = useCallback(() => {
    ++localGeneration.current
    cacheEntryFor(store, owner, cacheKey).generation += 1
  }, [store, owner, cacheKey])
  const refresh = useCallback(() => setRevision(value => value + 1), [])
  return { status, unreadable, setStatus, captureEpoch, pause, refresh }
}
