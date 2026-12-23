// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { defineResource, noParams } from "./resource.js"

export interface OwnerViewWatcher {
  readonly agentId: string
  readonly name: string
}

export interface OwnerViewStatus {
  readonly generation: string
  readonly tabId: string | null
  readonly watchers: readonly OwnerViewWatcher[]
  /** How many pictures the watching agents asked for (local 1016). Null: the kernel takes no viewer stats or pictures. */
  readonly snapshotWanted: number | null
}

const object = (value: unknown): Record<string, unknown> | null =>
  value !== null && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : null

export const ownerViewResource = defineResource<OwnerViewStatus, undefined>({
  name: "owner_view", scope: "kernel", params: noParams, cache: "memory", maxBytes: 512 * 1024, schema: 1,
  revision: "kernel-feed", feed: "owner_view", owners: ["sidebar"],
  sanitize(value) {
    const status = object(value)
    if (!status || typeof status.generation !== "string" || !Array.isArray(status.watchers)) return undefined
    return {
      generation: status.generation,
      tabId: typeof status.tab_id === "string" ? status.tab_id : null,
      snapshotWanted: Number.isSafeInteger(status.snapshot_wanted) && Number(status.snapshot_wanted) >= 0 ? Number(status.snapshot_wanted) : null,
      watchers: status.watchers.flatMap(value => {
        const watcher = object(value)
        return watcher && typeof watcher.agent_id === "string" && typeof watcher.name === "string"
          ? [{ agentId: watcher.agent_id, name: watcher.name }] : []
      }),
    }
  },
  merge: (_previous, next) => next,
})
