// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useRef, useState, type SetStateAction } from "react"
import { deviceLockResource, type DataStore, type KernelId } from "@chariox/terminal-domain"
import { reportUiError } from "../ui-error.js"
import { pollDone, pollWhileVisible } from "../visible-poll.js"
import { useOptionalDataStore } from "./data-context.js"
import { isOfflineReadError } from "./offline-read-error.js"
import { useOptionalResource } from "./use-resource.js"

interface SpeechCacheEntry {
  value: unknown
  hasValue: boolean
  generation: number
  nextReadSeq: number
  committedSeq: number
  readonly listeners: Set<(value: unknown) => void>
}

interface SpeechStoreBucket {
  epoch: number
  retired: boolean
  byOwner: WeakMap<object, Map<string, SpeechCacheEntry>>
  readonly retireListeners: Set<() => void>
  readonly settleListeners: Set<() => void>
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
    bucket = { epoch: 0, retired: false, byOwner: new WeakMap(), retireListeners: new Set(), settleListeners: new Set() }
    storeBuckets.set(store, bucket)
    store.onRetired(() => {
      const signedOut = typeof store.principal === "function" ? store.principal() === null : true
      bucket!.epoch += 1
      bucket!.retired = signedOut
      bucket!.byOwner = new WeakMap()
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

function ownerMapFor(store: DataStore | null): WeakMap<object, Map<string, SpeechCacheEntry>> {
  return store ? bucketForStore(store).byOwner : standaloneCache
}

function epochFor(store: DataStore | null): number {
  return store ? bucketForStore(store).epoch : 0
}

function isRetiredStore(store: DataStore | null): boolean {
  return store ? bucketForStore(store).retired : false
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
    entry = { value: null, hasValue: false, generation: 0, nextReadSeq: 0, committedSeq: 0, listeners: new Set() }
    byKey.set(key, entry)
  }
  return entry
}

function readCachedStatus<T>(store: DataStore | null, owner: object, key: string): T | null {
  if (isRetiredStore(store)) return null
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
  operation: "dictation.status" | "voice.status" | "calls.status",
  cacheOwner?: object,
  cacheKeySuffix?: string,
) {
  const owner = cacheOwner ?? source
  const store = resolveStore(useOptionalDataStore(), owner)
  const cacheKey = cacheKeySuffix ? `${operation}:${cacheKeySuffix}:${kernelId}` : `${operation}:${kernelId}`
  const activeEpoch = epochFor(store)
  const [retired, setRetired] = useState(() => isRetiredStore(store))
  const [retireEpoch, setRetireEpoch] = useState(() => epochFor(store))
  const lockView = useOptionalResource(deviceLockResource, kernelId, undefined)
  const deviceLocked = lockView.state === "data" && lockView.data.enforced_for_client && (lockView.data.locked || lockView.data.chariox_locked)
  const hideData = retired || deviceLocked

  const [state, setState] = useState<{
    readonly store: DataStore | null
    readonly epoch: number
    readonly owner: object
    readonly key: string
    readonly value: T | null
  }>(() => ({
    store,
    epoch: activeEpoch,
    owner,
    key: cacheKey,
    value: readCachedStatus<T>(store, owner, cacheKey),
  }))
  const [unreadable, setUnreadable] = useState(false)
  const [unsupported, setUnsupported] = useState(false)
  const [revision, setRevision] = useState(0)
  const localGeneration = useRef(0)

  const status = hideData
    ? null
    : state.store === store
      && state.epoch === activeEpoch
      && state.owner === owner
      && state.key === cacheKey
      ? state.value
      : readCachedStatus<T>(store, owner, cacheKey)

  const commitStatus = useCallback((next: SetStateAction<T | null>, bumpGeneration: boolean, expectedEpoch?: number) => {
    const currentEpoch = epochFor(store)
    if (isRetiredStore(store)) return
    if (expectedEpoch !== undefined && currentEpoch !== expectedEpoch) return
    const cached = cacheEntryFor(store, owner, cacheKey)
    const current = cached.hasValue ? (cached.value as T) : null
    const resolved = typeof next === "function"
      ? (next as (previous: T | null) => T | null)(current)
      : next
    if (bumpGeneration) {
      cached.generation += 1
      cached.committedSeq = ++cached.nextReadSeq
    }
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
      && previous.epoch === currentEpoch
      && previous.owner === owner
      && previous.key === cacheKey
      && Object.is(previous.value, resolved)
        ? previous
        : { store, epoch: currentEpoch, owner, key: cacheKey, value: resolved }
    ))
  }, [store, owner, cacheKey])

  const captureEpoch = useCallback(() => epochFor(store), [store])

  const setStatus = useCallback((next: SetStateAction<T | null>, expectedEpoch?: number) => {
    commitStatus(next, true, expectedEpoch)
  }, [commitStatus])

  useEffect(() => {
    setRetired(isRetiredStore(store))
    const cached = cacheEntryFor(store, owner, cacheKey)
    const onSharedUpdate = (value: unknown) => {
      const currentEpoch = epochFor(store)
      const next = value as T | null
      setState(previous => (
        previous.store === store
        && previous.epoch === currentEpoch
        && previous.owner === owner
        && previous.key === cacheKey
        && Object.is(previous.value, next)
          ? previous
          : { store, epoch: currentEpoch, owner, key: cacheKey, value: next }
      ))
    }
    cached.listeners.add(onSharedUpdate)
    const bucket = store ? bucketForStore(store) : null
    const onRetire = () => {
      ++localGeneration.current
      const nextEpoch = epochFor(store)
      setRetired(isRetiredStore(store))
      setRetireEpoch(nextEpoch)
      setUnreadable(false)
      setUnsupported(false)
      setState({ store, epoch: nextEpoch, owner, key: cacheKey, value: null })
    }
    const onSettle = () => {
      setRetired(false)
    }
    bucket?.retireListeners.add(onRetire)
    bucket?.settleListeners.add(onSettle)
    return () => {
      cached.listeners.delete(onSharedUpdate)
      bucket?.retireListeners.delete(onRetire)
      bucket?.settleListeners.delete(onSettle)
    }
  }, [store, owner, cacheKey])

  useEffect(() => {
    setUnreadable(false)
    setUnsupported(false)
    if (retired) return
    const startEpoch = epochFor(store)
    const cached = cacheEntryFor(store, owner, cacheKey)
    const currentLocal = ++localGeneration.current
    let intervalMs = 1000
    const stop = pollWhileVisible(async () => {
      if (currentLocal !== localGeneration.current || epochFor(store) !== startEpoch || isRetiredStore(store)) return pollDone
      const readGeneration = cached.generation
      const readSeq = ++cached.nextReadSeq
      try {
        const next = await source.status(kernelId)
        if (epochFor(store) !== startEpoch || isRetiredStore(store)) return pollDone
        if (cached.generation !== readGeneration || readSeq <= cached.committedSeq) return currentLocal !== localGeneration.current ? pollDone : undefined
        cached.committedSeq = readSeq
        if (currentLocal !== localGeneration.current) {
          // Keep a clean read that finished after unmount so reopening starts warm instead of flashing Loading….
          const current = cached.hasValue ? (cached.value as T) : null
          const resolved = JSON.stringify(current) === JSON.stringify(next) ? current : next
          if (resolved !== null) {
            cached.value = resolved
            cached.hasValue = true
            for (const listener of cached.listeners) listener(resolved)
          }
          return pollDone
        }
        intervalMs = next.model?.state === "downloading" ? 500 : 1000
        commitStatus(previous => (JSON.stringify(previous) === JSON.stringify(next) ? previous : next), false, startEpoch)
        setUnreadable(false)
        setUnsupported(false)
      } catch (error) {
        if (currentLocal !== localGeneration.current || epochFor(store) !== startEpoch || isRetiredStore(store)) return pollDone
        const outdated = (error as { readonly failure?: unknown } | null)?.failure === "kernelOutdated"
        reportUiError(operation, error)
        if (!isOfflineReadError(error)) {
          // An explicit refusal from the machine clears any stale remembered status instead of showing it as "Offline".
          commitStatus(null, false, startEpoch)
        }
        setUnsupported(outdated)
        setUnreadable(true)
        if (outdated) return pollDone
        throw error
      }
    }, { get intervalMs() { return intervalMs } })
    return () => { ++localGeneration.current; stop() }
  }, [source, store, owner, cacheKey, kernelId, operation, revision, retired, retireEpoch, commitStatus])

  // Invalidate outstanding reads synchronously, before React paints a choice.
  const pause = useCallback(() => {
    ++localGeneration.current
    const cached = cacheEntryFor(store, owner, cacheKey)
    cached.generation += 1
    cached.committedSeq = ++cached.nextReadSeq
  }, [store, owner, cacheKey])
  const refresh = useCallback(() => setRevision(value => value + 1), [])
  return { status, unreadable, unsupported, hidden: hideData, stale: Boolean(status && unreadable), setStatus, captureEpoch, pause, refresh }
}
