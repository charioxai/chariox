// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useMemo, useRef, useState } from "react"
import { kernelSourcesResource, type KernelId, type KernelSources, type KernelWatcherSources, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"
import { kernelRunsWatchers, startKernelWatcherSources } from "@chariox/terminal-domain/watcher-sources"
import type { WatcherSummary, WorkflowNotificationSubscription } from "@chariox/kernel-client/notifications"
import { reportBackgroundReadError } from "../ui-error.js"
import { pollWhileVisible } from "../visible-poll.js"
import { useDataStore } from "./data-context.js"
import { useHolders } from "./use-resource.js"
import { useAction, useOptimisticMultiResourceAction } from "./use-action.js"

export interface KernelWatcher { readonly kernelId: KernelId; readonly watcher: WatcherSummary }
export interface SourcesInventory { readonly watchers: readonly KernelWatcher[]; readonly subscriptions: readonly WorkflowNotificationSubscription[] }

/** The kernels a source can run on: connected ones whose protocol runs watchers. */
export const sourceKernels = (outline: readonly OutlineKernel[]): readonly OutlineKernel[] => outline.filter(kernelRunsWatchers)

/**
 * The sources of every kernel that runs watchers, read while the Notification center is visible and after each change.
 * `inventory` is null until the first read of every kernel ended, so an empty table means there are none.
 */
export function useNotificationSources(navigator: Navigator, outline: readonly OutlineKernel[]) {
  const store = useDataStore()
  const service = useMemo(() => startKernelWatcherSources((kernelId, request) => navigator.requestKernel(kernelId, request)), [navigator])
  const holders = useHolders(kernelSourcesResource)
  const [read, setRead] = useState(false)
  const latest = useRef(outline)
  latest.current = outline
  const refresh = useRef(async () => {})
  const ids = sourceKernels(outline).map(kernel => kernel.id).join()
  const pause = useOptimisticMultiResourceAction<KernelSources, undefined, [KernelId, string, boolean]>("notification-sources.pause", {
    resource: kernelSourcesResource,
    target: kernelId => ({ kernel: kernelId, params: undefined }),
    itemKey: (_kernelId, watcherId) => `source:${watcherId}:pause`,
    predict: (previous, _kernelId, watcherId, paused) => previous ? {
      ...previous,
      watchers: previous.watchers.map(watcher => watcher.watcher_id === watcherId ? { ...watcher, state: paused ? "paused" : "active" } : watcher),
    } : undefined,
    send: async (kernelId, watcherId, paused) => {
      await service.pause(kernelId, watcherId, paused)
      return service.read(kernelId)
    },
    failureMessage: (_kernelId, _watcherId, paused) => paused ? "Couldn’t pause source" : "Couldn’t resume source",
  })
  const remove = useOptimisticMultiResourceAction<KernelSources, undefined, [KernelId, string]>("notification-sources.remove", {
    resource: kernelSourcesResource,
    target: kernelId => ({ kernel: kernelId, params: undefined }),
    itemKey: (_kernelId, watcherId) => `source:${watcherId}:remove`,
    predict: (previous, _kernelId, watcherId) => previous ? {
      ...previous,
      watchers: previous.watchers.filter(watcher => watcher.watcher_id !== watcherId),
    } : undefined,
    send: async (kernelId, watcherId) => {
      await service.remove(kernelId, watcherId)
      return service.read(kernelId)
    },
    failureMessage: "Couldn’t remove source",
  })
  useEffect(() => {
    if (!ids) {
      refresh.current = async () => {}
      setRead(true)
      return
    }
    let live = true
    const targetIds = sourceKernels(latest.current).map(kernel => kernel.id)
    const pendingInitial = new Set<KernelId>(targetIds)
    const readKernel = async (kernelId: KernelId): Promise<boolean> => {
      const fresh = pause.fence(kernelId, undefined)
      try {
        const sources = await service.read(kernelId)
        if (!live) return false
        if (fresh()) store.put(kernelSourcesResource, kernelId, undefined, sources)
        return false
      } catch (error) {
        reportBackgroundReadError("notification-sources.read", error)
        return true
      } finally {
        if (live && pendingInitial.delete(kernelId) && pendingInitial.size === 0) setRead(true)
      }
    }
    refresh.current = async () => {
      await Promise.all(sourceKernels(latest.current).map(kernel => readKernel(kernel.id)))
    }
    // Poll each kernel independently so one failing machine backs off alone without slowing healthy machines.
    const stops = targetIds.map(kernelId =>
      pollWhileVisible(async () => {
        if (await readKernel(kernelId)) throw new Error("notification-sources read failed")
      }, { intervalMs: 5000 }),
    )
    return () => {
      live = false
      for (const stop of stops) stop()
    }
  }, [service, store, ids])
  // Sources stay listed while their kernel reconnects: only a kernel gone from the outline drops its rows.
  const shown = new Set(outline.map(kernel => kernel.id as string))
  const current = holders.filter(holder => shown.has(holder.kernel ?? ""))
  const watchers = current.flatMap(holder => (holder.data as KernelSources).watchers.map(watcher => ({ kernelId: holder.kernel as KernelId, watcher })))
  const stored = new Set(current.map(holder => holder.kernel))
  const activeSources = sourceKernels(outline)
  const allStored = activeSources.length > 0 && activeSources.every(kernel => stored.has(kernel.id))
  const inventory: SourcesInventory | null = read || watchers.length > 0 || allStored ? {
    watchers,
    subscriptions: current.flatMap(holder => (holder.data as KernelSources).subscriptions),
  } : null
  const change = useAction("notification-sources.change", async (work: (sources: KernelWatcherSources) => Promise<void>) => {
    await work(service)
    await refresh.current()
  })
  return { inventory, change, pause, remove }
}
