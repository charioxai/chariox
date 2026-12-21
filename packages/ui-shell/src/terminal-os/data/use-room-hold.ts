// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Data-layer hook that acquires and releases a shared, visibility-aware Room lease through the Desk's RoomViewRegistry
// (falling back to a per-navigator shared hold in isolated tests without a mounted shell registry).
import { useContext, useEffect } from "react"
import type { KernelId, Navigator, RoomSession } from "@chariox/terminal-domain"
import { RoomViewRegistryContext } from "../room-view-registry-context.js"

export { RoomViewRegistryContext }

interface SharedHold {
  readonly room: RoomSession
  count: number
}

const holdsByNavigator = new WeakMap<object, Map<string, SharedHold>>()

function navigatorHolds(navigator: object): Map<string, SharedHold> {
  let map = holdsByNavigator.get(navigator)
  if (!map) {
    map = new Map()
    holdsByNavigator.set(navigator, map)
  }
  return map
}

export function useRoomHold(
  navigator: Navigator,
  kernelId: KernelId,
  roomId: string | null,
  active: boolean,
): void {
  const registry = useContext(RoomViewRegistryContext)
  useEffect(() => {
    if (!active || !roomId || typeof navigator.openRoom !== "function") return
    if (registry) {
      const lease = registry.hold(navigator, kernelId, roomId, { visible: true })
      return () => lease.release()
    }
    const key = `${kernelId}\u0000${roomId}`
    const holds = navigatorHolds(navigator)
    let entry = holds.get(key)
    const created = !entry
    if (!entry) {
      entry = { room: navigator.openRoom(kernelId, roomId), count: 0 }
      holds.set(key, entry)
    }
    entry.count += 1
    try {
      // Re-arm visibility even when reclaiming a Room that lingered with showing(false) within the 60 s grace window.
      entry.room.showing?.(true)
    } catch (error) {
      entry.count -= 1
      if (entry.count <= 0) {
        if (holds.get(key) === entry) holds.delete(key)
        if (created) void Promise.resolve(entry.room.close()).catch(() => {})
      }
      throw error
    }
    const heldEntry = entry
    let released = false
    return () => {
      if (released) return
      released = true
      heldEntry.count -= 1
      if (heldEntry.count <= 0) {
        if (holds.get(key) === heldEntry) holds.delete(key)
        void Promise.resolve(heldEntry.room.close()).catch(() => {})
      }
    }
  }, [registry, navigator, kernelId, roomId, active])
}
