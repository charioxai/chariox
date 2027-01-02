// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2350: reads failed automatic Store App updates for Settings > Apps and lets the person
// retry an update with one button while the previous version stays running.
import { useCallback, useEffect, useRef, useState } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { installStoreApp, isKernelBegunUpdate, readStoreInstalls, waitsForOwner, type StoreInstallProgress } from "@chariox/terminal-domain/app-store"
import { reportBackgroundReadError } from "../ui-error.js"
import { pollWhileVisible } from "../visible-poll.js"

const AUTO_UPDATE_REQUEST_PREFIX = "store-auto-update-"
const RETRY_POLL_MS = 400
const MAX_RETRY_POLLS = 150
const DEFAULT_WATCH_INTERVAL_MS = 5_000
let watchIntervalOverrideMs: number | null = null

/** Test hook to shorten the visible Store progress watch interval without touching production defaults. */
export function setAutoUpdateFailureWatchIntervalForTest(ms: number | null): void {
  watchIntervalOverrideMs = ms
}

export interface AppAutoUpdateFailure {
  readonly appId: string
  readonly requestId: string
  readonly failure: string | null
}

/** One plain sentence stating that the update failed while the current version keeps working. */
export function formatAutoUpdateFailureSentence(version: string | null | undefined): string {
  const clean = version?.split("+", 1)[0]?.trim()
  return clean
    ? `Could not update. v${clean} keeps working.`
    : "Could not update. The previous version keeps working."
}

function collectStoreProgress(installs: readonly StoreInstallProgress[]): {
  readonly failures: ReadonlyMap<string, AppAutoUpdateFailure>
  readonly inFlight: ReadonlyMap<string, StoreInstallProgress>
} {
  const latestByApp = new Map<string, StoreInstallProgress>()
  // Entries come oldest-first from the kernel, so the last entry per appId is its latest state.
  for (const item of installs) {
    latestByApp.set(item.appId, item)
  }
  const failed = new Map<string, AppAutoUpdateFailure>()
  const inFlight = new Map<string, StoreInstallProgress>()
  for (const item of latestByApp.values()) {
    if (!isTerminalStep(item.step)) {
      inFlight.set(item.appId, item)
    } else if (
      (item.step === "failed" || (item.step === "cancelled" && !isDeclined(item))) &&
      isKernelBegunUpdate(item.requestId)
    ) {
      failed.set(item.appId, {
        appId: item.appId,
        requestId: item.requestId,
        failure: item.failure,
      })
    }
  }
  return { failures: failed, inFlight }
}

/** "Not now" to new rights is an answer, not a failed update. */
const isDeclined = (item: StoreInstallProgress): boolean => item.step === "cancelled" && item.newRights.length > 0

const isTerminalStep = (step: StoreInstallProgress["step"]): boolean =>
  step === "installed" || step === "cancelled" || step === "failed"

export function useAppAutoUpdateFailures(
  navigator: Navigator | undefined,
  kernelId: KernelId,
  refreshKey: string,
  enabled = true,
): {
  readonly failures: ReadonlyMap<string, AppAutoUpdateFailure>
  readonly inFlight: ReadonlyMap<string, StoreInstallProgress>
  readonly retrying: ReadonlySet<string>
  readonly retry: (appId: string) => void
  /** Apps whose "Try again" was pressed here: new rights such an update asks for are named in its row. */
  readonly retried: ReadonlySet<string>
  /** The owner's yes to exactly this update, whose new rights stand beside the button. */
  readonly approve: (update: StoreInstallProgress) => void
} {
  const [failures, setFailures] = useState<ReadonlyMap<string, AppAutoUpdateFailure>>(() => new Map())
  const [inFlight, setInFlight] = useState<ReadonlyMap<string, StoreInstallProgress>>(() => new Map())
  const [retrying, setRetrying] = useState<ReadonlySet<string>>(() => new Set())
  const [retried, setRetried] = useState<ReadonlySet<string>>(() => new Set())
  const mountedRef = useRef(true)
  const kernelEpochRef = useRef(0)
  const retryTimersRef = useRef<Map<string, ReturnType<typeof setTimeout>>>(new Map())
  const inFlightRef = useRef(inFlight)
  inFlightRef.current = inFlight

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
      kernelEpochRef.current += 1
      for (const timer of retryTimersRef.current.values()) clearTimeout(timer)
      retryTimersRef.current.clear()
    }
  }, [])

  useEffect(() => {
    kernelEpochRef.current += 1
    setFailures(new Map())
    setInFlight(new Map())
    setRetrying(new Set())
    setRetried(new Set())
    for (const timer of retryTimersRef.current.values()) clearTimeout(timer)
    retryTimersRef.current.clear()
  }, [kernelId])

  useEffect(() => {
    if (!navigator || !enabled) {
      setFailures(prev => (prev.size === 0 ? prev : new Map()))
      setInFlight(prev => (prev.size === 0 ? prev : new Map()))
      return
    }
    let cancelled = false
    const readEpoch = kernelEpochRef.current
    const readOnce = async () => {
      try {
        const installs = await readStoreInstalls(request => navigator.requestKernel(kernelId, request))
        if (cancelled || !mountedRef.current || kernelEpochRef.current !== readEpoch) return
        const collected = collectStoreProgress(installs)
        setFailures(collected.failures)
        setInFlight(collected.inFlight)
      } catch (error) {
        reportBackgroundReadError("settings.apps.auto-update-failures", error)
        throw error
      }
    }
    const stop = pollWhileVisible(readOnce, {
      intervalMs: watchIntervalOverrideMs ?? DEFAULT_WATCH_INTERVAL_MS,
      immediate: true,
    })
    return () => {
      cancelled = true
      stop()
    }
  }, [navigator, kernelId, refreshKey, enabled])

  const clearRetrying = useCallback((appId: string, expectedEpoch: number) => {
    if (kernelEpochRef.current !== expectedEpoch) return
    const existing = retryTimersRef.current.get(appId)
    if (existing !== undefined) {
      clearTimeout(existing)
      retryTimersRef.current.delete(appId)
    }
    if (!mountedRef.current) return
    setRetrying(prev => {
      if (!prev.has(appId)) return prev
      const next = new Set(prev)
      next.delete(appId)
      return next
    })
  }, [])

  const start = useCallback((appId: string, approved: StoreInstallProgress | null) => {
    if (!navigator) return
    const attemptEpoch = kernelEpochRef.current
    const existing = retryTimersRef.current.get(appId)
    if (existing !== undefined) {
      clearTimeout(existing)
      retryTimersRef.current.delete(appId)
    }
    setRetrying(prev => {
      if (prev.has(appId)) return prev
      const next = new Set(prev)
      next.add(appId)
      return next
    })
    const requester = (request: Parameters<Navigator["requestKernel"]>[1]) =>
      navigator.requestKernel(kernelId, request)

    const followRequest = (requestIdToFollow: string) => {
      let polls = 0
      const poll = () => {
        if (!mountedRef.current || kernelEpochRef.current !== attemptEpoch) return
        polls += 1
        void readStoreInstalls(requester)
          .then(installs => {
            if (!mountedRef.current || kernelEpochRef.current !== attemptEpoch) return
            const match = [...installs].reverse().find(
              item => item.requestId === requestIdToFollow,
            )
            if (match && waitsForOwner(match) && !approved) {
              setFailures(prev => {
                if (!prev.has(appId)) return prev
                const next = new Map(prev)
                next.delete(appId)
                return next
              })
              setInFlight(prev => new Map(prev).set(appId, match))
              clearRetrying(appId, attemptEpoch)
              return
            }
            if (match && isTerminalStep(match.step)) {
              setInFlight(prev => {
                if (!prev.has(appId)) return prev
                const next = new Map(prev)
                next.delete(appId)
                return next
              })
              if (match.step === "installed" || isDeclined(match)) {
                setFailures(prev => {
                  if (!prev.has(appId)) return prev
                  const next = new Map(prev)
                  next.delete(appId)
                  return next
                })
              } else {
                setFailures(prev => {
                  const next = new Map(prev)
                  next.set(appId, {
                    appId,
                    requestId: match.requestId,
                    failure: match.failure,
                  })
                  return next
                })
              }
              clearRetrying(appId, attemptEpoch)
              return
            }
            if (polls >= MAX_RETRY_POLLS) {
              clearRetrying(appId, attemptEpoch)
              return
            }
            const timer = setTimeout(poll, RETRY_POLL_MS)
            retryTimersRef.current.set(appId, timer)
          })
          .catch(() => {
            clearRetrying(appId, attemptEpoch)
          })
      }
      const timer = setTimeout(poll, RETRY_POLL_MS)
      retryTimersRef.current.set(appId, timer)
    }

    const active = inFlightRef.current.get(appId)
    if (!approved && active && !isTerminalStep(active.step)) {
      followRequest(active.requestId)
      return
    }

    const id = globalThis.crypto?.randomUUID?.() ?? `${Date.now()}-${Math.random().toString(16).slice(2)}`
    void installStoreApp(requester, approved
      ? { appId, ...(approved.version ? { version: approved.version } : {}), requestId: `store-settings-${id}` }
      : { appId, requestId: `${AUTO_UPDATE_REQUEST_PREFIX}retry-${id}` })
      .then(operation => {
        if (!mountedRef.current || kernelEpochRef.current !== attemptEpoch) return
        if (operation.phase === "committed") {
          setFailures(prev => {
            if (!prev.has(appId)) return prev
            const next = new Map(prev)
            next.delete(appId)
            return next
          })
          clearRetrying(appId, attemptEpoch)
          return
        }
        if (operation.phase === "failed" || operation.phase === "cancelled") {
          setFailures(prev => {
            const next = new Map(prev)
            next.set(appId, {
              appId,
              requestId: operation.requestId,
              failure: operation.failure,
            })
            return next
          })
          clearRetrying(appId, attemptEpoch)
          return
        }
        followRequest(operation.requestId)
      })
      .catch(error => {
        if (kernelEpochRef.current !== attemptEpoch) return
        reportBackgroundReadError("settings.apps.auto-update-retry", error)
        clearRetrying(appId, attemptEpoch)
      })
  }, [navigator, kernelId, clearRetrying])

  const retry = useCallback((appId: string) => {
    setRetried(prev => prev.has(appId) ? prev : new Set(prev).add(appId))
    start(appId, null)
  }, [start])
  const approve = useCallback((update: StoreInstallProgress) => start(update.appId, update), [start])

  return { failures, inFlight, retrying, retry, retried, approve }
}
