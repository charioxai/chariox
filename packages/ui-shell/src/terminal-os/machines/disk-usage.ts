// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// shared allocations count once in parent rows.
import type { HealthProcess } from "../health/process-feed.js"
export interface DiskUsageEntry {
  readonly id: string
  readonly path: string | null
  readonly used_bytes: number | null
  readonly sampled_at_ms: number
  readonly owner: HealthProcess["owner"] | null
  readonly process_id: string | null
}
export type RoomDiskUsage = Readonly<Record<string, readonly DiskUsageEntry[]>>
export function readDiskUsage(value: unknown): readonly DiskUsageEntry[] | null {
  if (!Array.isArray(value)) return null
  for (let i = 0; i < value.length; i++) {
    const item = value[i]
    if (!item || typeof item !== "object" || typeof item.id !== "string" || !(item.path === null || typeof item.path === "string") || !(item.used_bytes === null || Number.isSafeInteger(item.used_bytes) && item.used_bytes >= 0) || !Number.isSafeInteger(item.sampled_at_ms) || item.sampled_at_ms < 0 || !(item.process_id === null || typeof item.process_id === "string") || !(item.owner === null || item.owner && (item.owner.kind === "agent" || item.owner.kind === "terminal") && typeof item.owner.id === "string")) return null
  }
  return value as readonly DiskUsageEntry[]
}
export function diskUsed(entries: readonly DiskUsageEntry[] | null): number | null {
  if (entries === null || entries.length === 0) return null
  const byId = new Map<string, DiskUsageEntry>()
  for (let i = 0; i < entries.length; i++) {
    const entry = entries[i]!
    byId.set(entry.id, entry)
  }
  const unique: DiskUsageEntry[] = []
  const parentPrefixes: { readonly id: string; readonly prefix: string }[] = []
  for (const entry of byId.values()) {
    unique.push(entry)
    if (entry.process_id === null && entry.path !== null) {
      const p = entry.path
      parentPrefixes.push({ id: entry.id, prefix: p.endsWith("/") ? p : `${p}/` })
    }
  }
  let sum = 0
  for (let i = 0; i < unique.length; i++) {
    const entry = unique[i]!
    let covered = false
    if (entry.path !== null) {
      for (let j = 0; j < parentPrefixes.length; j++) {
        const parent = parentPrefixes[j]!
        if (parent.id !== entry.id && entry.path.startsWith(parent.prefix)) {
          covered = true
          break
        }
      }
    }
    if (covered) continue
    if (entry.used_bytes === null) return null
    sum += entry.used_bytes
  }
  return sum
}
