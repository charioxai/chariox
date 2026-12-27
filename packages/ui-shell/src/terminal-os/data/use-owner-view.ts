// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useMemo, useRef, useState } from "react"
import { ownerViewResource, type KernelId, type Navigator, type OwnerViewStatus, type OwnerViewWatcher } from "@chariox/terminal-domain"
import { ownerViewMutationNeedsPublish, ownerViewRows, ownerViewTargets } from "../owner-view-rows.js"
import { ownerViewBrowserStats, ownerViewPictureRequests, ownerViewSnapshot, type OwnerViewPath, type OwnerViewSnapshot } from "../owner-view-browser-stats.js"
import { onPageScreenBlanked, pageScreenIsBlanked } from "../page-screen-blank.js"
import { reportUiError } from "../ui-error.js"
import { useOptimisticAction } from "./use-action.js"

type Watching = OwnerViewWatcher & { readonly kernelId: KernelId }
/** A reload resumes this tab's presentation. The feed carries watcher names only. */
/** Row 652: a kernel that names `snapshotWanted` also takes this viewer's delivered Browser stats, about once a second, and one picture per request. */
const statsEveryMs = 1000
export function useOwnerView(navigator: Navigator, kernelIds: string, principal: string | null, host: HTMLElement, tabIdentity: () => string, pathOf: (kernelId: KernelId) => OwnerViewPath = () => "none") {
  const [watchSet, setWatchSet] = useState<{ principal: string | null; byKernel: ReadonlyMap<KernelId, OwnerViewStatus> }>({ principal: null, byKernel: new Map() })
  const byKernel = watchSet.principal === principal ? watchSet.byKernel : null
  const pending = useRef(new Map<KernelId, Promise<boolean>>())
  const pictures = useRef(ownerViewPictureRequests())
  const pathRef = useRef(pathOf)
  pathRef.current = pathOf
  const statsRef = useRef<ReturnType<typeof ownerViewBrowserStats> | null>(null)
  const kernels = useMemo(() => principal ? kernelIds.split("\n").filter(Boolean) as KernelId[] : [], [kernelIds, principal])
  useEffect(() => {
    const stops = kernels.map(kernelId => navigator.watchKernelResource(kernelId, ownerViewResource, undefined, {}, status =>
      setWatchSet(previous => ({
        principal,
        byKernel: new Map(previous.principal === principal ? previous.byKernel : []).set(kernelId, status),
      }))))
    return () => { for (const stop of stops) stop() }
  }, [navigator, kernels, principal])

  const [ended, setEnded] = useState<ReadonlySet<string>>(new Set())
  const watching = useMemo(() => kernels.flatMap(kernelId =>
    (byKernel?.get(kernelId)?.watchers ?? [])
      .filter(watcher => !ended.has(`${kernelId}:${watcher.agentId}`))
      .map(watcher => ({ ...watcher, kernelId }))), [kernels, byKernel, ended])

  // Counts live from the first watcher to the last, across status changes (a picture request changes the status).
  const watched = watching.length > 0
  useEffect(() => {
    if (!watched) return
    const stats = ownerViewBrowserStats(host.ownerDocument)
    statsRef.current = stats
    return () => { stats.stop(); if (statsRef.current === stats) statsRef.current = null }
  }, [host, watched])

  useEffect(() => {
    const window = host.ownerDocument.defaultView
    if (!window || !byKernel || watching.length === 0) return
    let tabId: string
    try { tabId = tabIdentity() }
    catch (reason) { reportUiError("owner-view.tab", reason); return }
    const targets = ownerViewTargets(kernels, byKernel, tabId).map(({ kernelId, status }) => ({ kernelId, status, last: "", waiting: false, statsAt: -Infinity }))
    if (targets.length === 0) return
    const stats = targets.some(target => target.status.snapshotWanted !== null) ? statsRef.current : null

    let frame = 0
    let stopped = false
    const schedule = () => {
      if (stopped || frame || host.ownerDocument.visibilityState !== "visible" || pageScreenIsBlanked()) return
      frame = window.requestAnimationFrame(() => { void publish() })
    }
    const publish = async () => {
      frame = 0
      if (host.ownerDocument.visibilityState !== "visible" || pageScreenIsBlanked()) return
      const rows = ownerViewRows(host)
      const key = JSON.stringify(rows)
      for (const target of targets) {
        const wanted = target.status.snapshotWanted
        const statsDue = stats !== null && wanted !== null && performance.now() - target.statsAt >= statsEveryMs
        const pictureDue = pictures.current.due(target.kernelId, wanted)
        if (target.waiting || (target.last === key && !statsDue && !pictureDue) || (target.status.tabId === null && !host.ownerDocument.hasFocus())) continue
        const earlier = pending.current.get(target.kernelId)
        if (earlier) {
          target.waiting = true
          void earlier.then(() => { target.waiting = false; schedule() })
          continue
        }
        let snapshot: ({ readonly request: number } & OwnerViewSnapshot) | undefined
        if (pictureDue) {
          // One capture at a time; the request stays open until a publication carrying its picture succeeds
          // (no pane ready yet, a failed conversion or a failed publication is tried again on the next pass).
          pictures.current.begin(target.kernelId)
          const picture = await ownerViewSnapshot(host.ownerDocument).catch(() => null)
          const hiddenOrBlanked = host.ownerDocument.visibilityState !== "visible" || pageScreenIsBlanked()
          if (stopped || !picture || hiddenOrBlanked) pictures.current.end(target.kernelId)
          if (stopped || hiddenOrBlanked) return
          if (picture) snapshot = { request: wanted!, ...picture }
          else if (target.last === key && !statsDue) continue
        }
        if (statsDue) target.statsAt = performance.now()
        const browser = statsDue ? { ...stats.sample(), path: pathRef.current(target.kernelId) } : undefined
        const request = navigator.requestKernel(target.kernelId, { OwnerView: {
          operation: "publish", generation: target.status.generation, tab_id: tabId, rows,
          ...(browser ? { browser } : {}), ...(snapshot ? { snapshot } : {}),
        } }).then(response => {
          if (!("OwnerViewStatus" in response)) throw new Error("The machine did not confirm the published view.")
          target.last = key
          if (snapshot) pictures.current.delivered(target.kernelId, snapshot.request)
          return true
        }).catch(reason => {
          reportUiError("owner-view.publish", reason)
          return false
        }).finally(() => { pending.current.delete(target.kernelId); if (snapshot) pictures.current.end(target.kernelId) })
        pending.current.set(target.kernelId, request)
        void request.then(sent => { if (sent) schedule() })
      }
    }

    let statsTimer = 0
    const startStats = () => {
      if (!stats || statsTimer || host.ownerDocument.visibilityState !== "visible" || pageScreenIsBlanked()) return
      statsTimer = window.setInterval(schedule, statsEveryMs)
    }
    const stopStats = () => {
      if (!statsTimer) return
      window.clearInterval(statsTimer)
      statsTimer = 0
    }
    const onVisibility = () => {
      if (host.ownerDocument.visibilityState !== "visible" || pageScreenIsBlanked()) {
        stopStats()
        if (frame) { window.cancelAnimationFrame(frame); frame = 0 }
      } else {
        startStats()
        schedule()
      }
    }
    const observer = new window.MutationObserver(records => { if (ownerViewMutationNeedsPublish(records, window)) schedule() })
    observer.observe(host, { subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: ["aria-hidden", "class", "hidden", "inert", "style"] })
    host.ownerDocument.addEventListener("visibilitychange", onVisibility)
    const stopBlanked = onPageScreenBlanked(onVisibility)
    window.addEventListener("focus", schedule)
    window.addEventListener("resize", schedule)
    const stopWatchingKernels = navigator.kernels.subscribe(() => schedule())
    startStats()
    schedule()
    return () => {
      stopped = true
      stopStats()
      stopBlanked()
      observer.disconnect()
      stopWatchingKernels()
      if (frame) window.cancelAnimationFrame(frame)
      host.ownerDocument.removeEventListener("visibilitychange", onVisibility)
      window.removeEventListener("focus", schedule)
      window.removeEventListener("resize", schedule)
    }
  }, [navigator, kernels, byKernel, host, tabIdentity, watching.length])

  const end = useOptimisticAction<[Watching]>("owner-view.end", {
    key: watcher => `${watcher.kernelId}:${watcher.agentId}`,
    apply: watcher => {
      const id = `${watcher.kernelId}:${watcher.agentId}`
      setEnded(previous => new Set(previous).add(id))
      return () => setEnded(previous => { const next = new Set(previous); next.delete(id); return next })
    },
    send: async watcher => {
      const response = await navigator.requestKernel(watcher.kernelId, { OwnerView: { operation: "end", agent_id: watcher.agentId } })
      if (!("OwnerViewStatus" in response)) throw new Error("The machine did not confirm that the view ended.")
    },
    onConfirmed: (_result, watcher) => {
      const id = `${watcher.kernelId}:${watcher.agentId}`
      setEnded(previous => { if (!previous.has(id)) return previous; const next = new Set(previous); next.delete(id); return next })
    },
    failureMessage: "Couldn’t end viewer access",
  })
  return { watching, end: end.run }
}
