// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The sub-agent trees the shell holds, one per room agent. The Room's sub-agent feed (sub-agent-feed.ts) reads the
// kernel's `ListDescendants` projection into them and the Room window reads them back.
import { useCallback, useSyncExternalStore } from "react"
import type { AgentTree } from "./sub-agent-tree.js"

interface RoomBucket {
  readonly byRoot: Map<string, AgentTree>
  list: readonly AgentTree[]
  read: boolean
  readonly treeListeners: Set<() => void>
  readonly readListeners: Set<() => void>
}

const emptyTrees: readonly AgentTree[] = []
const byKernel = new Map<string, Map<string, RoomBucket>>()

function getBucket(kernelId: string, roomId: string): RoomBucket | undefined {
  return byKernel.get(kernelId)?.get(roomId)
}

function ensureBucket(kernelId: string, roomId: string): RoomBucket {
  let rooms = byKernel.get(kernelId)
  if (!rooms) {
    rooms = new Map()
    byKernel.set(kernelId, rooms)
  }
  let bucket = rooms.get(roomId)
  if (!bucket) {
    bucket = { byRoot: new Map(), list: emptyTrees, read: false, treeListeners: new Set(), readListeners: new Set() }
    rooms.set(roomId, bucket)
  }
  return bucket
}

function pruneBucket(kernelId: string, roomId: string, bucket: RoomBucket): void {
  if (bucket.byRoot.size > 0 || bucket.read || bucket.treeListeners.size > 0 || bucket.readListeners.size > 0) return
  const rooms = byKernel.get(kernelId)
  rooms?.delete(roomId)
  if (rooms && rooms.size === 0) byKernel.delete(kernelId)
}

function notify(listeners: ReadonlySet<() => void>): void {
  if (listeners.size === 0) return
  for (const listener of [...listeners]) listener()
}

/** Replaces the tree of one room agent; `null` removes it (the agent has no sub-agents left). */
export function publishSubAgentTree(kernelId: string, roomId: string, root: string, tree: AgentTree | null): void {
  if (tree === null) {
    const bucket = getBucket(kernelId, roomId)
    if (!bucket || !bucket.byRoot.delete(root)) return
    bucket.list = bucket.byRoot.size > 0 ? [...bucket.byRoot.values()] : emptyTrees
    notify(bucket.treeListeners)
    pruneBucket(kernelId, roomId, bucket)
    return
  }
  const bucket = ensureBucket(kernelId, roomId)
  if (bucket.byRoot.get(root) === tree) return
  bucket.byRoot.set(root, tree)
  bucket.list = [...bucket.byRoot.values()]
  notify(bucket.treeListeners)
}

/** Records that the kernel answered the sub-agent read of every agent of the Room. */
export function markSubAgentTreesRead(kernelId: string, roomId: string): void {
  const bucket = ensureBucket(kernelId, roomId)
  if (bucket.read) return
  bucket.read = true
  notify(bucket.readListeners)
}

/** Removes every tree of a Room: its window closed, or the kernel is no longer followed. */
export function clearSubAgentTrees(kernelId: string, roomId: string): void {
  const bucket = getBucket(kernelId, roomId)
  if (!bucket) return
  const hadTrees = bucket.byRoot.size > 0
  const hadRead = bucket.read
  bucket.byRoot.clear()
  bucket.list = emptyTrees
  bucket.read = false
  if (hadTrees) notify(bucket.treeListeners)
  if (hadRead) notify(bucket.readListeners)
  pruneBucket(kernelId, roomId, bucket)
}

/** The trees of a Room's agents, in the order they first appeared. */
export function useSubAgentTrees(kernelId: string, roomId: string): readonly AgentTree[] {
  const subscribe = useCallback((listener: () => void) => {
    const bucket = ensureBucket(kernelId, roomId)
    bucket.treeListeners.add(listener)
    return () => {
      bucket.treeListeners.delete(listener)
      pruneBucket(kernelId, roomId, bucket)
    }
  }, [kernelId, roomId])
  return useSyncExternalStore(subscribe, () => readSubAgentTrees(kernelId, roomId), () => emptyTrees)
}

/** The same, read once without following changes. */
export const readSubAgentTrees = (kernelId: string, roomId: string): readonly AgentTree[] => getBucket(kernelId, roomId)?.list ?? emptyTrees

/** True once the kernel has answered for the Room's agents: what the Room shows of its sub-agents, or that it has none, is then the kernel's. */
export function useSubAgentTreesRead(kernelId: string, roomId: string): boolean {
  const subscribe = useCallback((listener: () => void) => {
    const bucket = ensureBucket(kernelId, roomId)
    bucket.readListeners.add(listener)
    return () => {
      bucket.readListeners.delete(listener)
      pruneBucket(kernelId, roomId, bucket)
    }
  }, [kernelId, roomId])
  return useSyncExternalStore(subscribe, () => getBucket(kernelId, roomId)?.read ?? false, () => false)
}
