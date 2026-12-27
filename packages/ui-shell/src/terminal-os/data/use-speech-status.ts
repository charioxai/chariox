// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useRef, useState, type SetStateAction } from "react"
import type { KernelId } from "@chariox/terminal-domain"
import { reportUiError } from "../ui-error.js"
import { pollDone, pollWhileVisible } from "../visible-poll.js"

interface SpeechCacheEntry {
  value: unknown
  hasValue: boolean
  generation: number
  readonly listeners: Set<(value: unknown) => void>
}

// Strictly in-memory per service/navigator owner (GC'd with the owner, never persisted or shared across sessions).
const speechStatusCache = new WeakMap<object, Map<string, SpeechCacheEntry>>()

function cacheEntryFor(owner: object, key: string): SpeechCacheEntry {
  let byKey = speechStatusCache.get(owner)
  if (!byKey) {
    byKey = new Map()
    speechStatusCache.set(owner, byKey)
  }
  let entry = byKey.get(key)
  if (!entry) {
    entry = { value: null, hasValue: false, generation: 0, listeners: new Set() }
    byKey.set(key, entry)
  }
  return entry
}

function readCachedStatus<T>(owner: object, key: string): T | null {
  const entry = speechStatusCache.get(owner)?.get(key)
  return entry?.hasValue ? (entry.value as T) : null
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
  const cacheKey = `${operation}\0${kernelId}`
  const [state, setState] = useState<{ readonly owner: object; readonly key: string; readonly value: T | null }>(() => ({
    owner,
    key: cacheKey,
    value: readCachedStatus<T>(owner, cacheKey),
  }))
  const [unreadable, setUnreadable] = useState(false)
  const [revision, setRevision] = useState(0)
  const localGeneration = useRef(0)

  const status: T | null = state.owner === owner && state.key === cacheKey
    ? state.value
    : readCachedStatus<T>(owner, cacheKey)

  const commitStatus = useCallback((next: SetStateAction<T | null>, bumpGeneration: boolean) => {
    const cached = cacheEntryFor(owner, cacheKey)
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
      previous.owner === owner && previous.key === cacheKey && Object.is(previous.value, resolved)
        ? previous
        : { owner, key: cacheKey, value: resolved }
    ))
  }, [owner, cacheKey])

  const setStatus = useCallback((next: SetStateAction<T | null>) => {
    commitStatus(next, true)
  }, [commitStatus])

  useEffect(() => {
    const cached = cacheEntryFor(owner, cacheKey)
    const onSharedUpdate = (value: unknown) => {
      const next = value as T | null
      setState(previous => (
        previous.owner === owner && previous.key === cacheKey && Object.is(previous.value, next)
          ? previous
          : { owner, key: cacheKey, value: next }
      ))
    }
    cached.listeners.add(onSharedUpdate)
    return () => { cached.listeners.delete(onSharedUpdate) }
  }, [owner, cacheKey])

  useEffect(() => {
    setUnreadable(false)
    const cached = cacheEntryFor(owner, cacheKey)
    const currentLocal = ++localGeneration.current
    let intervalMs = 1000
    const stop = pollWhileVisible(async () => {
      if (currentLocal !== localGeneration.current) return pollDone
      const readGeneration = cached.generation
      try {
        const next = await source.status(kernelId)
        if (currentLocal !== localGeneration.current) return pollDone
        if (cached.generation !== readGeneration) return
        intervalMs = next.model?.state === "downloading" ? 500 : 1000
        commitStatus(previous => (JSON.stringify(previous) === JSON.stringify(next) ? previous : next), false)
        setUnreadable(false)
      } catch (error) {
        if (currentLocal !== localGeneration.current) return pollDone
        reportUiError(operation, error)
        setUnreadable(true)
        throw error
      }
    }, { get intervalMs() { return intervalMs } })
    return () => { ++localGeneration.current; stop() }
  }, [source, owner, cacheKey, kernelId, operation, revision, commitStatus])

  // Invalidate outstanding reads synchronously, before React paints a choice.
  const pause = useCallback(() => {
    ++localGeneration.current
    cacheEntryFor(owner, cacheKey).generation += 1
  }, [owner, cacheKey])
  const refresh = useCallback(() => setRevision(value => value + 1), [])
  return { status, unreadable, setStatus, pause, refresh }
}
