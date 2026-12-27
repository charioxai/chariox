// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useRef, useSyncExternalStore } from "react"
import type { Desk } from "@chariox/terminal-os-model"
import { activeTabForFrame } from "@chariox/terminal-os-model"
import { kernelConnectivity, type Navigator } from "@chariox/terminal-domain"

export type OpenRoomActivities = Readonly<Record<string, string | null>>
const EMPTY_ACTIVITIES: OpenRoomActivities = {}

function readOpenRoomActivities(navigator: Navigator, desk: Desk | null, previous: OpenRoomActivities): OpenRoomActivities {
  const windows = desk?.windows
  if (!windows || windows.length === 0) return EMPTY_ACTIVITIES
  const kernels = navigator.kernels.get().byId
  const rooms = navigator.rooms.get()
  let hasRoom = false
  let same = true
  let count = 0
  const next: Record<string, string | null> = {}
  for (const frame of windows) {
    const tab = activeTabForFrame(frame)
    if (tab.kind !== "room") continue
    hasRoom = true
    const kernelKey = String(tab.kernel)
    const kernel = kernels[kernelKey]
    const activity = kernel && kernelConnectivity(kernel).state === "connected"
      ? rooms[kernelKey]?.rooms.find(room => room.id === tab.roomId)?.status ?? null
      : null
    next[frame.id] = activity
    count += 1
    if (same && (!Object.prototype.hasOwnProperty.call(previous, frame.id) || previous[frame.id] !== activity)) same = false
  }
  if (!hasRoom) return EMPTY_ACTIVITIES
  if (same && Object.keys(previous).length === count) return previous
  return next
}

/** Subscribes only to the live status of open Room windows on the active desk so unrelated heartbeats and rooms do not re-render SystemBar. */
export function useOpenRoomActivities(navigator: Navigator, desk: Desk | null): OpenRoomActivities {
  const cache = useRef<OpenRoomActivities>(EMPTY_ACTIVITIES)
  const subscribe = useCallback((listener: () => void) => {
    const offRooms = navigator.rooms.subscribe(listener)
    const offKernels = navigator.kernels.subscribe(listener)
    return () => { offRooms(); offKernels() }
  }, [navigator])
  const getSnapshot = useCallback(() => {
    const next = readOpenRoomActivities(navigator, desk, cache.current)
    cache.current = next
    return next
  }, [navigator, desk])
  return useSyncExternalStore(subscribe, getSnapshot)
}
