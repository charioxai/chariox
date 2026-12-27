// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Settings > Archived Rooms: every kernel's archived Rooms from its `archived_rooms` feed, and Restore through the kernel.
import { useEffect, useState } from "react"
import type { KernelId, Navigator, OutlineKernel } from "@chariox/terminal-domain"
// From its own module, not the package index: it loads with Settings, not with the first paint.
import { archivedRoomsResource, restoreArchivedRoom, type ArchivedRoom } from "@chariox/terminal-domain/dist/room/archived-rooms.js"

import { useOptionalDataStore } from "./data-context.js"
import { useKeyedAction } from "./use-action.js"

export interface ArchivedRoomRow {
  readonly kernelId: KernelId
  readonly kernelName: string
  readonly projectName: string | null
  readonly room: ArchivedRoom
}

const rowKey = (row: ArchivedRoomRow) => JSON.stringify([row.kernelId, row.room.id])

/** Settings reads the feed as it opens, so the section has its rows when chosen. The rows in kernel order, each kernel's in the order its feed keeps; a Room being restored leaves at once and comes back if the kernel refuses. */
export function useArchivedRooms(navigator: Navigator, kernels: readonly OutlineKernel[]) {
  const dataStore = useOptionalDataStore()
  const [byKernel, setByKernel] = useState<ReadonlyMap<KernelId, readonly ArchivedRoom[]>>(() => {
    const initial = new Map<KernelId, readonly ArchivedRoom[]>()
    if (!dataStore) return initial
    for (const kernel of kernels) {
      const cached = dataStore.view(archivedRoomsResource, kernel.id, undefined)
      if (cached.state === "data") initial.set(kernel.id, cached.data)
    }
    return initial
  })
  const kernelIds = kernels.map(kernel => kernel.id).join("\n")
  useEffect(() => {
    const ids = kernelIds.split("\n").filter(Boolean) as KernelId[]
    if (dataStore) {
      setByKernel(previous => {
        let changed = false
        const next = new Map(previous)
        for (const id of ids) {
          if (next.has(id)) continue
          const cached = dataStore.view(archivedRoomsResource, id, undefined)
          if (cached.state === "data") { next.set(id, cached.data); changed = true }
        }
        return changed ? next : previous
      })
    }
    const stops = ids.map(kernelId => navigator.watchKernelResource(kernelId, archivedRoomsResource, undefined, {}, rooms => {
      dataStore?.put(archivedRoomsResource, kernelId, undefined, rooms)
      setByKernel(previous => new Map(previous).set(kernelId, rooms))
    }))
    return () => { for (const stop of stops) stop() }
  }, [navigator, kernelIds, dataStore])
  const [restoring, setRestoring] = useState<ReadonlySet<string>>(new Set())
  const all = kernels.flatMap(kernel => (byKernel.get(kernel.id) ?? []).map((room): ArchivedRoomRow => ({
    kernelId: kernel.id, kernelName: kernel.name, room,
    projectName: room.project_id === null ? null : kernel.projects.find(project => project.id === room.project_id)?.name ?? null,
  })))
  const listed = all.map(rowKey).join("\n")
  // A restored Room has left the kernel's list: forget it here too, so it shows again if it is archived again.
  useEffect(() => { setRestoring(current => { const keep = new Set(listed.split("\n")); const next = new Set([...current].filter(key => keep.has(key))); return next.size === current.size ? current : next }) }, [listed])
  const rows = all.filter(row => !restoring.has(rowKey(row)))
  const restore = useKeyedAction("settings.restore-room", rowKey, async (row: ArchivedRoomRow) => {
    setRestoring(current => new Set(current).add(rowKey(row)))
    const result = await restoreArchivedRoom(navigator, row.kernelId, row.room.id)
    if (result.changed) return
    setRestoring(current => { const next = new Set(current); next.delete(rowKey(row)); return next })
    navigator.roomNotice.update(() => `Couldn’t restore ${(row.room.alias ?? row.room.id)}; it stays archived. ${result.reason}`)
  })
  return { rows, restore }
}
