// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useMemo, useRef, useState } from "react"
import {
  isKernelAccessPendingError,
  kernelAccessGrantsResource,
  kernelListsAccessGrants,
  startKernelAccessGrants,
  type ExternalAgentAccessGrantRecord,
  type KernelAccessGrantsService,
  type KernelId,
  type Navigator,
  type OutlineKernel,
} from "@chariox/terminal-domain"
import { reportBackgroundReadError } from "../ui-error.js"
import { documentVisibility, pollWhileVisible } from "../visible-poll.js"
import { useOptimisticMultiResourceAction } from "./use-action.js"
import { useDataStore } from "./data-context.js"
import { useHolders } from "./use-resource.js"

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
  const holders = useHolders(kernelAccessGrantsResource)
  const [revokeFailure, setRevokeFailure] = useState<string | null>(null)
  const [busyKeys, setBusyKeys] = useState<ReadonlySet<string>>(() => new Set())
  const latestKernels = useRef(kernels)
  latestKernels.current = kernels
  const readEpoch = useRef(new Map<KernelId, number>())
  const mounted = useRef(true)

  useEffect(() => {
    mounted.current = true
    return () => { mounted.current = false }
  }, [])

  const bumpEpoch = (kernelId: KernelId): number => {
    const next = (readEpoch.current.get(kernelId) ?? 0) + 1
    readEpoch.current.set(kernelId, next)
    return next
  }

  const eligible = useMemo(() => kernels.filter(kernelListsAccessGrants), [kernels])
  const eligibleIds = eligible.map(kernel => kernel.id).join("\u0000")

  const revokeAction = useOptimisticMultiResourceAction<
    readonly ExternalAgentAccessGrantRecord[],
    undefined,
    [KernelId, string | null, string]
  >("agent-access.revoke", {
    resource: kernelAccessGrantsResource,
    target: kernelId => ({ kernel: kernelId, params: undefined }),
    itemKey: (_kernelId, grantId) => grantId ?? "*",
    predict: (previous, _kernelId, grantId) => {
      if (!previous) return undefined
      return grantId === null ? [] : previous.filter(grant => grant.grantId !== grantId)
    },
    send: async (kernelId, grantId, label) => {
      const key = `${kernelId}:${grantId ?? "*"}`
      if (mounted.current) {
        setRevokeFailure(null)
        setBusyKeys(prev => { const next = new Set(prev); next.add(key); return next })
      }
      try {
        try {
          await service.revoke(kernelId, grantId)
        } catch (error) {
          if (mounted.current) setRevokeFailure(`Could not revoke ${label}. Try again.`)
          throw error
        }
        const epoch = bumpEpoch(kernelId)
        try {
          const updated = await service.list(kernelId)
          if (readEpoch.current.get(kernelId) === epoch) return updated
        } catch (error) {
          reportBackgroundReadError("agent-access.read", error)
        }
        // The revocation succeeded on the kernel; reflect that confirmed change even if the follow-up read hit a transient error.
        const confirmed = store.confirmed(kernelAccessGrantsResource, kernelId, undefined)
        if (confirmed) {
          return grantId === null ? [] : confirmed.filter(grant => grant.grantId !== grantId)
        }
        return undefined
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
    failureMessage: (_kernelId, _grantId, label) => `Couldn’t revoke ${label}`,
  })
  const revokeFenceRef = useRef(revokeAction.fence)
  revokeFenceRef.current = revokeAction.fence

  useEffect(() => {
    if (!eligibleIds) return
    let live = true
    const targetIds = latestKernels.current.filter(kernelListsAccessGrants).map(kernel => kernel.id)
    if (targetIds.length === 0) return
    const visibility = typeof document !== "undefined" ? documentVisibility(document) : null
    // Poll each eligible kernel independently so one failing machine backs off alone without slowing healthy machines.
    const cleanups = targetIds.map(kernelId => {
      let retryTimer: ReturnType<typeof setTimeout> | null = null
      let feedRetries = 0
      let deferredFeedRetry = false
      const clearRetry = () => {
        if (retryTimer !== null) {
          clearTimeout(retryTimer)
          retryTimer = null
        }
      }
      const scheduleFeedRetry = () => {
        if (!live || retryTimer !== null) return
        if (visibility && !visibility.visible()) {
          deferredFeedRetry = true
          return
        }
        deferredFeedRetry = false
        retryTimer = setTimeout(() => {
          retryTimer = null
          if (!live) return
          if (visibility && !visibility.visible()) {
            deferredFeedRetry = true
            return
          }
          void readKernel().catch(() => {})
        }, PASSKEY_FEED_RETRY_MS)
      }
      const readKernel = async () => {
        clearRetry()
        deferredFeedRetry = false
        const epoch = bumpEpoch(kernelId)
        const current = revokeFenceRef.current(kernelId, undefined)
        try {
          const listed = await service.list(kernelId)
          if (live && current() && readEpoch.current.get(kernelId) === epoch) {
            store.put(kernelAccessGrantsResource, kernelId, undefined, listed)
          }
          feedRetries = 0
        } catch (error) {
          reportBackgroundReadError("agent-access.read", error)
          if (isKernelAccessPendingError(error) && live && feedRetries < MAX_PASSKEY_FEED_RETRIES) {
            feedRetries += 1
            scheduleFeedRetry()
            return
          }
          throw error
        }
      }
      const stopVisibility = visibility?.onChange(() => {
        if (!visibility.visible()) {
          if (retryTimer !== null) {
            clearRetry()
            deferredFeedRetry = true
          }
        } else if (deferredFeedRetry) {
          scheduleFeedRetry()
        }
      })
      if (pollMs > 0) {
        const stop = pollWhileVisible(() => readKernel(), { intervalMs: pollMs })
        return () => { clearRetry(); stopVisibility?.(); stop() }
      }
      void readKernel().catch(() => {})
      return () => { clearRetry(); stopVisibility?.() }
    })
    return () => {
      live = false
      for (const cleanup of cleanups) cleanup()
    }
  }, [service, store, eligibleIds, pollMs])

  const revoke = (kernelId: KernelId, grantId: string | null, label: string): Promise<boolean> =>
    revokeAction.run(kernelId, grantId, label)

  // Remembered grants stay listed while their kernel reconnects or a background poll fails: only a kernel removed from `kernels` drops its rows.
  const byKernel = new Map<KernelId, readonly ExternalAgentAccessGrantRecord[]>()
  for (const holder of holders) {
    if (holder.kernel) byKernel.set(holder.kernel, holder.data)
  }
  const grants: DisplayedAgentAccessGrant[] = []
  let rememberedKernelCount = 0
  const representedKernels = new Set<KernelId>(eligible.map(kernel => kernel.id))
  for (const kernel of kernels) {
    const remembered = byKernel.get(kernel.id)
    if (!remembered) continue
    rememberedKernelCount += 1
    representedKernels.add(kernel.id)
    for (const grant of remembered) {
      grants.push({ ...grant, kernelId: kernel.id, kernelName: kernel.name })
    }
  }

  // An empty result requires every answering kernel to have returned an authoritative list; unknown inventories stay never-loaded.
  const allEligibleLoaded = eligible.every(kernel => byKernel.has(kernel.id))

  return {
    visible: eligible.length > 0 || rememberedKernelCount > 0,
    loaded: grants.length > 0 || (allEligibleLoaded && rememberedKernelCount > 0),
    showKernelName: representedKernels.size > 1,
    grants,
    busyKeys,
    revokeFailure,
    revoke,
  }
}
