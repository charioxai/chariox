// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Settings > Archived Rooms: every kernel's archived Rooms from its `archived_rooms` feed, and Restore through the kernel.
import { useCallback, useEffect, useRef, useState } from "react"
import { deviceLockResource, isKernelAwayMessage, plainFailureText, roomsOf, type KernelId, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"
// From its own module, not the package index: it loads with Settings, not with the first paint.
import { archivedRoomsResource, listArchivedRooms, listLiveRoomIds, restoreArchivedRoom, type ArchivedRoom } from "@chariox/terminal-domain/dist/room/archived-rooms.js"

import { useOptionalDataStore } from "./data-context.js"
import { watchWindowPointerRelease } from "./pointer-reorder-hold.js"
import { useKeyedAction } from "./use-action.js"

export interface ArchivedRoomRow {
  readonly kernelId: KernelId
  readonly kernelName: string
  readonly projectName: string | null
  readonly room: ArchivedRoom
}

const rowKey = (row: ArchivedRoomRow) => JSON.stringify([row.kernelId, row.room.id])
const archivedProjectRefusal = /\barchived project\b|\bproject is archived\b|\brestore the project\b/i
const machineAwayRefusal = /\btimed out\b|\bcannot be reached\b|\bcould not be reached\b|\bunreachable\b|\boffline\b|\bdisconnected\b|\bnot connected\b/i

function archivedProjectNotice(row: ArchivedRoomRow): string {
  const roomName = row.room.alias ?? row.room.id
  const target = row.projectName ? `Project ${row.projectName}` : "Its Project"
  const restoreTarget = row.projectName ?? "the Project"
  return `Couldn’t restore ${roomName}; it stays archived. ${target} is archived; restore ${restoreTarget} to bring its Rooms back.`
}

function restoreFailureNotice(row: ArchivedRoomRow, reason: string, unreachable: boolean): string {
  const roomName = row.room.alias ?? row.room.id
  if (archivedProjectRefusal.test(reason)) return archivedProjectNotice(row)
  if (unreachable || isKernelAwayMessage(reason) || machineAwayRefusal.test(reason)) {
    return `Couldn’t restore ${roomName}; it stays archived. ${row.kernelName} could not be reached. Try again once it reconnects.`
  }
  const detail = plainFailureText(reason, "")
  return detail ? `Couldn’t restore ${roomName}; it stays archived. ${detail}` : `Couldn’t restore ${roomName}; it stays archived. Try again.`
}

function sameArchivedRooms(a: readonly ArchivedRoom[] | undefined, b: readonly ArchivedRoom[]): boolean {
  if (a === b) return true
  if (!a || a.length !== b.length) return false
  for (let i = 0; i < a.length; i++) {
    const x = a[i]!, y = b[i]!
    if (x.id !== y.id || x.alias !== y.alias || x.project_id !== y.project_id || x.archived_at_ms !== y.archived_at_ms) return false
  }
  return true
}

/** Settings reads the feed as it opens, so the section has its rows when chosen. The rows in kernel order, each kernel's in the order its feed keeps; a Room being restored leaves at once and comes back if the kernel refuses. */
export function useArchivedRooms(navigator: Navigator, kernels: readonly OutlineKernel[]) {
  const dataStore = useOptionalDataStore()
  const [retireEpoch, setRetireEpoch] = useState(0)
  const retireEpochRef = useRef(0)
  const [storeVersion, setStoreVersion] = useState(0)
  const pointerHoldingRef = useRef(false)
  const pendingUpdatesRef = useRef<Map<KernelId, readonly ArchivedRoom[]>>(new Map())
  const stopPointerHoldRef = useRef<(() => void) | null>(null)
  const kernelRevRef = useRef<Map<KernelId, number>>(new Map())
  const bumpKernelRev = useCallback((kernelId: KernelId) => {
    kernelRevRef.current.set(kernelId, (kernelRevRef.current.get(kernelId) ?? 0) + 1)
  }, [])
  useEffect(() => {
    if (!dataStore) return
    const stopRetire = dataStore.onRetired(() => {
      pendingUpdatesRef.current.clear()
      kernelRevRef.current.clear()
      pointerHoldingRef.current = false
      stopPointerHoldRef.current?.()
      stopPointerHoldRef.current = null
      retireEpochRef.current += 1
      setRetireEpoch(retireEpochRef.current)
    })
    const stopSub = dataStore.subscribe(() => setStoreVersion(n => n + 1))
    return () => { stopRetire(); stopSub() }
  }, [dataStore])

  const readCachedMap = useCallback((ids: readonly KernelId[]) => {
    const next = new Map<KernelId, readonly ArchivedRoom[]>()
    if (!dataStore) return next
    for (const id of ids) {
      const cached = dataStore.view(archivedRoomsResource, id, undefined)
      if (cached.state === "data") next.set(id, cached.data)
    }
    return next
  }, [dataStore])

  const [byKernelScoped, setByKernelScoped] = useState<{ readonly epoch: number; readonly map: ReadonlyMap<KernelId, readonly ArchivedRoom[]> }>(() => ({
    epoch: retireEpoch,
    map: readCachedMap(kernels.map(kernel => kernel.id)),
  }))
  const byKernelRef = useRef<ReadonlyMap<KernelId, readonly ArchivedRoom[]>>(byKernelScoped.map)
  byKernelRef.current = byKernelScoped.epoch === retireEpoch ? byKernelScoped.map : new Map()

  const commitKernelRooms = useCallback((kernelId: KernelId, rooms: readonly ArchivedRoom[], epoch: number) => {
    if (epoch !== retireEpochRef.current) return
    if (dataStore) {
      if (typeof dataStore.principal === "function" && dataStore.principal() === null) return
      const existing = dataStore.view(archivedRoomsResource, kernelId, undefined)
      if (existing.state !== "data" || !sameArchivedRooms(existing.data, rooms)) {
        dataStore.put(archivedRoomsResource, kernelId, undefined, rooms)
      }
    }
    setByKernelScoped(previous => {
      const base = previous.epoch === epoch ? previous.map : new Map<KernelId, readonly ArchivedRoom[]>()
      if (sameArchivedRooms(base.get(kernelId), rooms)) return previous.epoch === epoch ? previous : { epoch, map: base }
      return { epoch, map: new Map(base).set(kernelId, rooms) }
    })
  }, [dataStore])

  useEffect(() => () => { stopPointerHoldRef.current?.(); stopPointerHoldRef.current = null }, [])

  const holdReorder = useCallback((holding: boolean) => {
    stopPointerHoldRef.current?.()
    stopPointerHoldRef.current = null
    pointerHoldingRef.current = holding
    if (holding) {
      stopPointerHoldRef.current = watchWindowPointerRelease(() => {
        stopPointerHoldRef.current = null
        pointerHoldingRef.current = false
        if (pendingUpdatesRef.current.size > 0) {
          const entries = [...pendingUpdatesRef.current.entries()]
          pendingUpdatesRef.current.clear()
          for (const [kernelId, rooms] of entries) commitKernelRooms(kernelId, rooms, retireEpoch)
        }
      })
    } else if (pendingUpdatesRef.current.size > 0) {
      const entries = [...pendingUpdatesRef.current.entries()]
      pendingUpdatesRef.current.clear()
      for (const [kernelId, rooms] of entries) commitKernelRooms(kernelId, rooms, retireEpoch)
    }
  }, [commitKernelRooms, retireEpoch])

  const kernelIds = kernels.map(kernel => kernel.id).join("\n")
  useEffect(() => {
    pendingUpdatesRef.current.clear()
    const ids = kernelIds.split("\n").filter(Boolean) as KernelId[]
    if (dataStore) {
      setByKernelScoped(previous => {
        const base = previous.epoch === retireEpoch ? previous.map : new Map<KernelId, readonly ArchivedRoom[]>()
        let changed = previous.epoch !== retireEpoch
        const next = new Map(base)
        for (const id of ids) {
          if (next.has(id)) continue
          const cached = dataStore.view(archivedRoomsResource, id, undefined)
          if (cached.state === "data") { next.set(id, cached.data); changed = true }
        }
        return changed ? { epoch: retireEpoch, map: next } : previous
      })
    }
    const stops = ids.map(kernelId => navigator.watchKernelResource(kernelId, archivedRoomsResource, undefined, {}, rooms => {
      bumpKernelRev(kernelId)
      if (pointerHoldingRef.current) {
        const prevList = byKernelRef.current.get(kernelId)
        const changed = prevList !== undefined && (prevList.length !== rooms.length || prevList.some((r, i) => r.id !== rooms[i]?.id))
        if (changed) {
          pendingUpdatesRef.current.set(kernelId, rooms)
          return
        }
      }
      commitKernelRooms(kernelId, rooms, retireEpoch)
    }))
    return () => { for (const stop of stops) stop() }
  }, [navigator, kernelIds, dataStore, retireEpoch, commitKernelRooms, bumpKernelRev])

  const [restoring, setRestoring] = useState<ReadonlySet<string>>(new Set())
  // Read live from DataStore so sign-out, lock, or machine switch never shows a single frame of stale data.
  // While the finger is down, freeze the rendered order to `byKernel` so background pushes never shift rows under a tap.
  void storeVersion
  const byKernel = byKernelScoped.epoch === retireEpoch ? byKernelScoped.map : new Map<KernelId, readonly ArchivedRoom[]>()
  const roomsForKernel = (kernelId: KernelId): readonly ArchivedRoom[] | undefined => {
    if (dataStore) {
      const lock = dataStore.view(deviceLockResource, kernelId, undefined)
      if (lock.state === "data" && lock.data.enforced_for_client && (lock.data.locked || lock.data.chariox_locked)) return undefined
      if (pointerHoldingRef.current && byKernel.has(kernelId)) return byKernel.get(kernelId)
      const live = dataStore.view(archivedRoomsResource, kernelId, undefined)
      return live.state === "data" ? live.data : undefined
    }
    return byKernel.get(kernelId)
  }

  const all = kernels.flatMap(kernel => (roomsForKernel(kernel.id) ?? []).map((room): ArchivedRoomRow => ({
    kernelId: kernel.id, kernelName: kernel.name, room,
    projectName: room.project_id === null ? null : kernel.projects.find(project => project.id === room.project_id)?.name ?? null,
  })))
  const listed = all.map(rowKey).join("\n")
  // A restored Room has left the kernel's list: forget it here too, so it shows again if it is archived again.
  useEffect(() => { setRestoring(current => { const keep = new Set(listed.split("\n")); const next = new Set([...current].filter(key => keep.has(key))); return next.size === current.size ? current : next }) }, [listed])
  const rows = all.filter(row => !restoring.has(rowKey(row)))
  const loading = rows.length === 0 && kernels.some(kernel => kernel.connectivity.state === "connected" && roomsForKernel(kernel.id) === undefined)
  const stale = rows.length > 0 && kernels.some(kernel => kernel.connectivity.state !== "connected" && (roomsForKernel(kernel.id)?.length ?? 0) > 0)
  const restore = useKeyedAction("settings.restore-room", rowKey, async (row: ArchivedRoomRow) => {
    const startEpoch = retireEpochRef.current
    setRestoring(current => new Set(current).add(rowKey(row)))
    const result = await restoreArchivedRoom(navigator, row.kernelId, row.room.id)
    if (result.changed) {
      bumpKernelRev(row.kernelId)
      return
    }
    const revBeforeRead = kernelRevRef.current.get(row.kernelId) ?? 0
    const viewBeforeRead = dataStore?.view(archivedRoomsResource, row.kernelId, undefined)
    const fresh = await listArchivedRooms(navigator, row.kernelId)
    if (startEpoch !== retireEpochRef.current) return
    const currentView = dataStore?.view(archivedRoomsResource, row.kernelId, undefined)
    const newerArrived = (kernelRevRef.current.get(row.kernelId) ?? 0) !== revBeforeRead
      || (dataStore !== null && currentView !== viewBeforeRead)
    if (fresh !== null && !newerArrived) {
      commitKernelRooms(row.kernelId, fresh, startEpoch)
    }
    const latest = newerArrived
      ? (pendingUpdatesRef.current.get(row.kernelId) ?? (currentView?.state === "data" ? currentView.data : byKernelRef.current.get(row.kernelId)) ?? null)
      : fresh
    const missingFromArchive = latest !== null && !latest.some(room => room.id === row.room.id)
    if (missingFromArchive) {
      if (archivedProjectRefusal.test(result.reason)) {
        setRestoring(current => { const next = new Set(current); next.delete(rowKey(row)); return next })
        navigator.roomNotice.update(() => archivedProjectNotice(row))
        return
      }
      const inStore = Boolean(navigator.rooms && roomsOf(navigator.rooms.get(), row.kernelId).rooms.some(room => room.id === row.room.id))
      const liveIds = inStore ? null : await listLiveRoomIds(navigator, row.kernelId)
      if (startEpoch !== retireEpochRef.current) return
      setRestoring(current => { const next = new Set(current); next.delete(rowKey(row)); return next })
      if (inStore || liveIds?.has(row.room.id)) return
      if (liveIds === null) {
        navigator.roomNotice.update(() => restoreFailureNotice(row, result.reason, true))
        return
      }
      navigator.roomNotice.update(() => `Couldn’t restore ${row.room.alias ?? row.room.id}; it no longer exists.`)
      return
    }
    setRestoring(current => { const next = new Set(current); next.delete(rowKey(row)); return next })
    navigator.roomNotice.update(() => restoreFailureNotice(row, result.reason, fresh === null))
  })
  return { rows, loading, stale, holdReorder, restore }
}
