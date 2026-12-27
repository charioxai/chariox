// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useMemo, useRef, useSyncExternalStore } from "react"
import { kernelConnectivity, kernelSpeaksRoomBrowserDownloads, type AgentSummary, type KernelId, type Navigator } from "@chariox/terminal-domain"

export type RoomKernelMap = Readonly<Record<string, ReturnType<Navigator["kernels"]["get"]>["byId"][KernelId] | undefined>>

/** Subscribes only to one Room's kernel and any remote kernels hosting its agents so unrelated kernel heartbeats do not re-render the Room. */
export function useRoomKernels(navigator: Navigator, kernelId: KernelId, remoteKernelIds: readonly KernelId[]): RoomKernelMap {
  const cache = useRef<RoomKernelMap>({})
  const remoteKey = remoteKernelIds.join("\n")
  const getSnapshot = useCallback((): RoomKernelMap => {
    const byId = navigator.kernels.get().byId
    const prev = cache.current
    const ids = remoteKey ? [kernelId, ...(remoteKey.split("\n") as KernelId[])] : [kernelId]
    const next: Record<string, (typeof byId)[KernelId] | undefined> = {}
    let same = true
    let count = 0
    for (const id of ids) {
      if (Object.prototype.hasOwnProperty.call(next, id)) continue
      const entry = byId[id]
      next[id] = entry
      count += 1
      if (same && (!Object.prototype.hasOwnProperty.call(prev, id) || prev[id] !== entry)) same = false
    }
    if (same && Object.keys(prev).length === count) return prev
    cache.current = next
    return next
  }, [navigator, kernelId, remoteKey])
  return useSyncExternalStore(navigator.kernels.subscribe, getSnapshot)
}

export function useRoomKernelState(navigator: Navigator, kernelId: KernelId, remoteKernelIds: readonly KernelId[]) {
  const roomKernels = useRoomKernels(navigator, kernelId, remoteKernelIds)
  const roomKernelsStore = useMemo(() => ({ byId: roomKernels }), [roomKernels])
  const kernel = roomKernels[kernelId]
  const connectivity = kernel ? kernelConnectivity(kernel) : null
  const connected = connectivity?.state === "connected"
  const speaksBrowserDownloads = connectivity?.state === "connected" && kernelSpeaksRoomBrowserDownloads(connectivity.protocol)
  const remoteKernel = useCallback((agent: Pick<AgentSummary, "runsOnKernelId"> | undefined) => {
    const other = agent?.runsOnKernelId && agent.runsOnKernelId !== kernelId ? roomKernels[agent.runsOnKernelId as KernelId] : undefined
    return other ? { name: other.name, reachable: kernelConnectivity(other).state === "connected" } : null
  }, [kernelId, roomKernels])
  return { roomKernels, roomKernelsStore, kernel, connected, speaksBrowserDownloads, remoteKernel }
}
