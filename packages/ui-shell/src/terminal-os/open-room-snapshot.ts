// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The full agents, transcripts and sub-agent trees of each open Room, kept apart from the delete confirmation so the Room window publishes them without loading it.
import { useCallback, useSyncExternalStore } from "react"
import type { RoomAgent, RoomTranscript } from "@chariox/terminal-domain"
import type { AgentTree } from "./sub-agent-tree.js"

export interface OpenRoomSnapshot {
  readonly agents: readonly RoomAgent[]
  readonly transcripts: Readonly<Record<string, RoomTranscript>>
  /** The Room's sub-agent trees, which exist only while a window shows the Room (sub-agent-feed.ts). */
  readonly trees: readonly AgentTree[]
}

interface RoomSnapshotBucket {
  readonly entries: Map<symbol, OpenRoomSnapshot>
  latest: OpenRoomSnapshot | undefined
  readonly listeners: Set<() => void>
}

const byKernel = new Map<string, Map<string, RoomSnapshotBucket>>()

function getBucket(kernelId: string, roomId: string): RoomSnapshotBucket | undefined {
  return byKernel.get(kernelId)?.get(roomId)
}

function ensureBucket(kernelId: string, roomId: string): RoomSnapshotBucket {
  let rooms = byKernel.get(kernelId)
  if (!rooms) {
    rooms = new Map()
    byKernel.set(kernelId, rooms)
  }
  let bucket = rooms.get(roomId)
  if (!bucket) {
    bucket = { entries: new Map(), latest: undefined, listeners: new Set() }
    rooms.set(roomId, bucket)
  }
  return bucket
}

function pruneBucket(kernelId: string, roomId: string, bucket: RoomSnapshotBucket): void {
  if (bucket.entries.size > 0 || bucket.listeners.size > 0) return
  const rooms = byKernel.get(kernelId)
  rooms?.delete(roomId)
  if (rooms && rooms.size === 0) byKernel.delete(kernelId)
}

function latestOf(entries: ReadonlyMap<symbol, OpenRoomSnapshot>): OpenRoomSnapshot | undefined {
  let latest: OpenRoomSnapshot | undefined
  for (const snapshot of entries.values()) latest = snapshot
  return latest
}

function sameSnapshot(a: OpenRoomSnapshot | undefined, b: OpenRoomSnapshot): boolean {
  return a !== undefined && a.agents === b.agents && a.transcripts === b.transcripts && a.trees === b.trees
}

function notify(listeners: ReadonlySet<() => void>): void {
  if (listeners.size === 0) return
  for (const listener of [...listeners]) listener()
}

/** Publishes an open Room's full agents, transcripts and sub-agent trees so the Project Room flyout matches pane delete confirmations. */
export function publishOpenRoomSnapshot(kernelId: string, roomId: string, token: symbol, snapshot: OpenRoomSnapshot): void {
  const bucket = ensureBucket(kernelId, roomId)
  if (sameSnapshot(bucket.entries.get(token), snapshot)) return
  bucket.entries.set(token, snapshot)
  const nextLatest = latestOf(bucket.entries)
  if (nextLatest === bucket.latest) return
  bucket.latest = nextLatest
  notify(bucket.listeners)
}

export function clearOpenRoomSnapshot(kernelId: string, roomId: string, token: symbol): void {
  const bucket = getBucket(kernelId, roomId)
  if (!bucket || !bucket.entries.delete(token)) return
  const nextLatest = latestOf(bucket.entries)
  const changed = nextLatest !== bucket.latest
  bucket.latest = nextLatest
  if (changed) notify(bucket.listeners)
  pruneBucket(kernelId, roomId, bucket)
}

export function useOpenRoomSnapshot(kernelId: string, roomId: string): OpenRoomSnapshot | undefined {
  const subscribe = useCallback((listener: () => void) => {
    const bucket = ensureBucket(kernelId, roomId)
    bucket.listeners.add(listener)
    return () => {
      bucket.listeners.delete(listener)
      pruneBucket(kernelId, roomId, bucket)
    }
  }, [kernelId, roomId])
  return useSyncExternalStore(subscribe, () => getBucket(kernelId, roomId)?.latest, () => undefined)
}
