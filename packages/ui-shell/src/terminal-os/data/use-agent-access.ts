// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useMemo, useRef, useState } from "react"
import {
  deviceLockResource,
  isKernelAccessPendingError,
  kernelAccessGrantsResource,
  kernelListsAccessGrants,
  startKernelAccessGrants,
  type DataStore,
  type ExternalAgentAccessGrantRecord,
  type KernelAccessGrantsService,
  type KernelId,
  type Navigator,
  type OutlineKernel,
} from "@chariox/terminal-domain"
import { reportBackgroundReadError } from "../ui-error.js"
import { pollWhileVisible } from "../visible-poll.js"
import { useKeyedAction } from "./use-action.js"
import { useDataStore } from "./data-context.js"
import { isExplicitRefusalError, isOfflineReadError } from "./offline-read-error.js"
import { useHolders } from "./use-resource.js"
import { watchWindowPointerRelease } from "./pointer-reorder-hold.js"

export type DisplayedAgentAccessGrant = ExternalAgentAccessGrantRecord & {
  readonly kernelId: KernelId
  readonly kernelName: string
}

/** Binds the external-agent access grant service to the Navigator's shared kernel links. */
export const agentAccessThrough = (navigator: Pick<Navigator, "requestKernel">): KernelAccessGrantsService =>
  startKernelAccessGrants((kernelId, request) => navigator.requestKernel(kernelId, request))

// An approval or covered-process exit is reflected while Settings stays open; the list is not pushed.
const DEFAULT_POLL_MS = 5_000
const PASSKEY_FEED_RETRY_MS = 400
const MAX_PASSKEY_FEED_RETRIES = 5

interface AccessStoreBucket {
  epoch: number
  retired: boolean
  readonly revokeEpoch: Map<KernelId, number>
}

const accessStoreBuckets = new WeakMap<DataStore, AccessStoreBucket>()

function accessBucketFor(store: DataStore): AccessStoreBucket {
  let bucket = accessStoreBuckets.get(store)
  if (!bucket) {
    bucket = { epoch: 0, retired: false, revokeEpoch: new Map() }
    accessStoreBuckets.set(store, bucket)
    store.onRetired(() => {
      const signedOut = typeof store.principal === "function" ? store.principal() === null : true
      bucket!.epoch += 1
      bucket!.retired = signedOut
      bucket!.revokeEpoch.clear()
    })
    store.onSettledAfterRetirement(() => {
      bucket!.retired = false
    })
  }
  return bucket
}

function grantAlreadyGone(error: unknown, grantId: string | null): boolean {
  if (grantId === null) return false
  const message = error instanceof Error ? error.message : String(error)
  return /\b(grant[_\s]+(was\s+)?(not found|already revoked|already ended|does not exist|no longer exists)|no such grant|unknown grant|already revoked|already ended)\b/i.test(message)
}

/**
 * External agent access grants across every kernel in `kernels`, backed by `kernelAccessGrantsResource`.
 * Successful reads merge per kernel; failed background reads and temporary disconnects preserve remembered grants silently.
 */
export function useAgentAccess(
  kernels: readonly OutlineKernel[],
  service: KernelAccessGrantsService,
  pollMs = DEFAULT_POLL_MS,
) {
  const store = useDataStore()
  const bucket = accessBucketFor(store)
  const holders = useHolders(kernelAccessGrantsResource)
  const [revokeFailure, setRevokeFailure] = useState<string | null>(null)
  const [readFailure, setReadFailure] = useState<string | null>(null)
  const [busyKeys, setBusyKeys] = useState<ReadonlySet<string>>(() => new Set())
  const [failedKernels, setFailedKernels] = useState<ReadonlySet<KernelId>>(() => new Set())
  const [retired, setRetired] = useState(() => bucket.retired)
  const [storeVersion, setStoreVersion] = useState(0)
  const [holdingReorder, setHoldingReorder] = useState(false)
  const latestKernels = useRef(kernels)
  latestKernels.current = kernels
  const readEpoch = useRef(new Map<KernelId, number>())
  const mounted = useRef(true)
  const frozenGrantsRef = useRef<readonly DisplayedAgentAccessGrant[] | null>(null)

  useEffect(() => {
    mounted.current = true
    return () => { mounted.current = false }
  }, [])

  const [retireEpoch, setRetireEpoch] = useState(() => bucket.epoch)
  useEffect(() => {
    setRetired(bucket.retired)
    const stopRetired = store.onRetired(() => {
      const signedOut = typeof store.principal === "function" ? store.principal() === null : true
      for (const id of [...readEpoch.current.keys()]) {
        readEpoch.current.set(id, (readEpoch.current.get(id) ?? 0) + 1)
      }
      setRetired(signedOut)
      setRetireEpoch(n => n + 1)
      frozenGrantsRef.current = null
      setHoldingReorder(false)
      setFailedKernels(new Set())
      setRevokeFailure(null)
      setReadFailure(null)
    })
    const stopSettled = store.onSettledAfterRetirement(() => setRetired(false))
    const stopSub = store.subscribe(() => setStoreVersion(n => n + 1))
    return () => { stopRetired(); stopSettled(); stopSub() }
  }, [store, bucket])

  const bumpEpoch = (kernelId: KernelId): number => {
    const next = (readEpoch.current.get(kernelId) ?? 0) + 1
    readEpoch.current.set(kernelId, next)
    return next
  }
  const bumpRevokeEpoch = (kernelId: KernelId): number => {
    const next = (bucket.revokeEpoch.get(kernelId) ?? 0) + 1
    bucket.revokeEpoch.set(kernelId, next)
    return next
  }

  const eligible = useMemo(() => kernels.filter(kernelListsAccessGrants), [kernels])
  const eligibleIds = eligible.map(kernel => kernel.id).join("\u0000")

  useEffect(() => {
    if (retired || bucket.retired) return
    let live = true
    const startStoreEpoch = bucket.epoch
    let retryTimer: ReturnType<typeof setTimeout> | null = null
    let feedRetries = 0
    const clearRetry = () => {
      if (retryTimer !== null) {
        clearTimeout(retryTimer)
        retryTimer = null
      }
    }
    const refreshAll = async () => {
      clearRetry()
      const targets = latestKernels.current.filter(kernelListsAccessGrants)
      let waitingForFeed = false
      await Promise.all(targets.map(async kernel => {
        const epoch = bumpEpoch(kernel.id)
        const startRevokeEpoch = bucket.revokeEpoch.get(kernel.id) ?? 0
        try {
          const listed = await service.list(kernel.id)
          if (
            !bucket.retired
            && bucket.epoch === startStoreEpoch
            && (bucket.revokeEpoch.get(kernel.id) ?? 0) === startRevokeEpoch
            && readEpoch.current.get(kernel.id) === epoch
          ) {
            // Keep a clean read that finished after unmount so reopening Settings > Machines starts warm.
            store.put(kernelAccessGrantsResource, kernel.id, undefined, listed)
            if (live && mounted.current) {
              setReadFailure(null)
              setFailedKernels(prev => {
                if (!prev.has(kernel.id)) return prev
                const next = new Set(prev)
                next.delete(kernel.id)
                return next
              })
            }
          }
        } catch (error) {
          if (isKernelAccessPendingError(error)) waitingForFeed = true
          else if (
            live
            && !bucket.retired
            && bucket.epoch === startStoreEpoch
            && (bucket.revokeEpoch.get(kernel.id) ?? 0) === startRevokeEpoch
            && readEpoch.current.get(kernel.id) === epoch
          ) {
            if (isExplicitRefusalError(error)) {
              // Explicit refusal from the machine: drop any cached grants and surface the error instead of showing stale data as offline.
              store.forget(kernelAccessGrantsResource, kernel.id, undefined)
              if (mounted.current) {
                setFailedKernels(prev => {
                  if (!prev.has(kernel.id)) return prev
                  const next = new Set(prev)
                  next.delete(kernel.id)
                  return next
                })
                setReadFailure("Could not load external agent access.")
              }
            } else if (isOfflineReadError(error)) {
              if (mounted.current) {
                setFailedKernels(prev => {
                  if (prev.has(kernel.id)) return prev
                  const next = new Set(prev)
                  next.add(kernel.id)
                  return next
                })
              }
            }
          }
          reportBackgroundReadError("agent-access.read", error)
        }
      }))
      if (live && waitingForFeed && feedRetries < MAX_PASSKEY_FEED_RETRIES) {
        feedRetries += 1
        retryTimer = setTimeout(() => { retryTimer = null; if (live) void refreshAll() }, PASSKEY_FEED_RETRY_MS)
      }
    }
    if (pollMs > 0) {
      const stop = pollWhileVisible(() => refreshAll(), { intervalMs: pollMs })
      return () => { live = false; clearRetry(); stop() }
    }
    void refreshAll()
    return () => { live = false; clearRetry() }
  }, [service, store, bucket, eligibleIds, pollMs, retired, retireEpoch])

  const revokeAction = useKeyedAction(
    "agent-access.revoke",
    (kernelId: KernelId, grantId: string | null, _label: string) => `${kernelId}:${grantId ?? "*"}`,
    async (kernelId: KernelId, grantId: string | null, label: string) => {
      const key = `${kernelId}:${grantId ?? "*"}`
      const startStoreEpoch = bucket.epoch
      if (mounted.current) {
        setRevokeFailure(null)
        setBusyKeys(prev => { const next = new Set(prev); next.add(key); return next })
      }
      try {
        try {
          await service.revoke(kernelId, grantId)
        } catch (error) {
          // If the grant was already revoked elsewhere, evict it quietly with no error banner.
          if (grantAlreadyGone(error, grantId)) {
            const epoch = bumpEpoch(kernelId)
            bumpRevokeEpoch(kernelId)
            const current = store.view(kernelAccessGrantsResource, kernelId, undefined)
            if (!bucket.retired && bucket.epoch === startStoreEpoch && readEpoch.current.get(kernelId) === epoch && current.state === "data") {
              const next = grantId === null ? [] : current.data.filter(grant => grant.grantId !== grantId)
              store.put(kernelAccessGrantsResource, kernelId, undefined, next)
            }
            return
          }
          if (mounted.current) setRevokeFailure(`Could not revoke ${label}. Try again.`)
          throw error
        }
        const epoch = bumpEpoch(kernelId)
        const revokeEpoch = bumpRevokeEpoch(kernelId)
        try {
          const updated = await service.list(kernelId)
          if (!bucket.retired && bucket.epoch === startStoreEpoch && bucket.revokeEpoch.get(kernelId) === revokeEpoch && readEpoch.current.get(kernelId) === epoch) {
            store.put(kernelAccessGrantsResource, kernelId, undefined, updated)
          }
        } catch (error) {
          reportBackgroundReadError("agent-access.read", error)
          // The revocation succeeded on the kernel; reflect that confirmed change even if the follow-up read hit a transient error.
          const current = store.view(kernelAccessGrantsResource, kernelId, undefined)
          if (!bucket.retired && bucket.epoch === startStoreEpoch && bucket.revokeEpoch.get(kernelId) === revokeEpoch && readEpoch.current.get(kernelId) === epoch && current.state === "data") {
            const next = grantId === null ? [] : current.data.filter(grant => grant.grantId !== grantId)
            store.put(kernelAccessGrantsResource, kernelId, undefined, next)
          }
        }
      } finally {
        if (mounted.current) {
          setBusyKeys(prev => {
            if (!prev.has(key)) return prev
            const next = new Set(prev)
            next.delete(key)
            return next
          })
        }
      }
    },
  )

  const revoke = (kernelId: KernelId, grantId: string | null, label: string): Promise<boolean> =>
    revokeAction.run(kernelId, grantId, label)

  // Remembered grants stay listed while their kernel reconnects or a background poll fails: only a kernel removed from `kernels`,
  // a locked device, or a retired store hides its rows.
  void storeVersion
  const byKernel = new Map<KernelId, readonly ExternalAgentAccessGrantRecord[]>()
  if (!retired) {
    for (const holder of holders) {
      if (!holder.kernel) continue
      const lock = store.view(deviceLockResource, holder.kernel, undefined)
      if (lock.state === "data" && lock.data.enforced_for_client && (lock.data.locked || lock.data.chariox_locked)) continue
      byKernel.set(holder.kernel, holder.data)
    }
  }
  const liveGrants: DisplayedAgentAccessGrant[] = []
  let rememberedKernelCount = 0
  let stale = false
  const representedKernels = new Set<KernelId>(eligible.map(kernel => kernel.id))
  for (const kernel of kernels) {
    const remembered = byKernel.get(kernel.id)
    if (!remembered) continue
    rememberedKernelCount += 1
    representedKernels.add(kernel.id)
    if (kernel.connectivity.state !== "connected" || failedKernels.has(kernel.id)) stale = true
    for (const grant of remembered) {
      liveGrants.push({ ...grant, kernelId: kernel.id, kernelName: kernel.name })
    }
  }

  const latestLiveGrantsRef = useRef<readonly DisplayedAgentAccessGrant[]>(liveGrants)
  latestLiveGrantsRef.current = liveGrants
  const stopPointerHoldRef = useRef<(() => void) | null>(null)
  useEffect(() => () => { stopPointerHoldRef.current?.(); stopPointerHoldRef.current = null }, [])

  const holdReorder = useCallback((holding: boolean) => {
    stopPointerHoldRef.current?.()
    stopPointerHoldRef.current = null
    if (holding) {
      frozenGrantsRef.current = latestLiveGrantsRef.current
      setHoldingReorder(true)
      stopPointerHoldRef.current = watchWindowPointerRelease(() => {
        stopPointerHoldRef.current = null
        frozenGrantsRef.current = null
        setHoldingReorder(false)
      })
    } else {
      frozenGrantsRef.current = null
      setHoldingReorder(false)
    }
  }, [])

  // If the store retires or any kernel locks/leaves `byKernel` while pointer is down, drop locked kernels' grants immediately.
  const visibleFrozen = !retired && holdingReorder && frozenGrantsRef.current !== null
    ? frozenGrantsRef.current.filter(grant => byKernel.has(grant.kernelId))
    : null
  const grants = visibleFrozen && visibleFrozen.length > 0 && liveGrants.length > 0
    ? visibleFrozen
    : liveGrants

  // An empty result requires every answering kernel to have returned an authoritative list; unknown inventories stay never-loaded.
  const allEligibleLoaded = eligible.every(kernel => byKernel.has(kernel.id))

  return {
    visible: !retired && (eligible.length > 0 || rememberedKernelCount > 0),
    loaded: !retired && (grants.length > 0 || (allEligibleLoaded && rememberedKernelCount > 0)),
    stale: !retired && stale && rememberedKernelCount > 0,
    showKernelName: representedKernels.size > 1,
    grants,
    busyKeys,
    readFailure: retired ? null : readFailure,
    revokeFailure,
    holdReorder,
    revoke,
  }
}
