// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Rooms the person archived on one kernel, from its `archived_rooms` feed (local protocol 1030): Settings > Archived Rooms
// lists them, each with Restore. A Room of an archived Project is not listed; it comes back with its Project.
// Lazy: only Settings and the agent's room.restore import this module (deep, from dist), never the package index, so none of it
// is on the first load (Miguel 12-04: new code lazy-loads by default).

import { mergeById } from "../data/merge.js"
import { defineResource, noParams } from "../data/resource.js"
import { isRecord, text } from "../data/sanitize.js"
import type { KernelChangeResult, Navigator } from "../navigator/navigator.js"

/** A Room as the feed lists it, in the kernel's names. */
export interface ArchivedRoom {
  readonly id: string
  /** The Room's name; the kernel names a Room without one by its id. */
  readonly alias: string | null
  readonly project_id: string | null
  /** When it was archived (ms since the epoch), when the kernel knows it. */
  readonly archived_at_ms: number | null
}

/** The kernel pushes the list again when a Room is archived, restored or deleted; rows already shown keep their place. Kept in
 *  memory only: the store's persisted registry is on the first load, and Settings reads the feed as it opens. */
export const archivedRoomsResource = defineResource<readonly ArchivedRoom[], undefined>({
  name: "rooms.archived", scope: "kernel", params: noParams, cache: "memory", maxBytes: 64 * 1024, schema: 1, revision: "kernel-feed", feed: "archived_rooms",
  owners: ["settings"],
  // The feed sends `{ rooms }`; a remembered copy is the list itself.
  sanitize: value => {
    const rooms = isRecord(value) && Array.isArray(value.rooms) ? value.rooms : Array.isArray(value) ? value : undefined
    return rooms?.flatMap((room): ArchivedRoom[] => isRecord(room) && text(room.id)
      ? [{ id: room.id as string, alias: text(room.alias), project_id: text(room.project_id), archived_at_ms: typeof room.archived_at_ms === "number" ? room.archived_at_ms : null }] : [])
  },
  merge: mergeById<ArchivedRoom>(room => room.id),
})

/** Re-reads the kernel's archived Room list via `ListArchivedSessions` (local protocol 1041). Returns `null` if the kernel cannot be reached or replies with an unexpected shape. */
export async function listArchivedRooms(navigator: Pick<Navigator, "requestKernel">, kernelId: Parameters<Navigator["requestKernel"]>[0]): Promise<readonly ArchivedRoom[] | null> {
  try {
    const reply = await navigator.requestKernel(kernelId, { ListArchivedSessions: null })
    if (!isRecord(reply) || !isRecord(reply.ArchivedSessionsListed)) return null
    return archivedRoomsResource.sanitize(reply.ArchivedSessionsListed.sessions) ?? null
  } catch {
    return null
  }
}

/** Reads living (non-Ended) Room IDs on `kernelId` via paginated `ListRoomListSessions`, or `null` if the kernel cannot be reached. */
export async function listLiveRoomIds(navigator: Pick<Navigator, "requestKernel">, kernelId: Parameters<Navigator["requestKernel"]>[0]): Promise<ReadonlySet<string> | null> {
  try {
    const ids = new Set<string>()
    const seenCursors = new Set<string>()
    let cursor: string | null = null
    for (let pages = 0; pages < 200; pages++) {
      const reply = await navigator.requestKernel(kernelId, { ListRoomListSessions: { cursor, limit: 200 } })
      const listed = isRecord(reply) && isRecord(reply.RoomListSessionsListed) ? reply.RoomListSessionsListed : null
      const page = listed && isRecord(listed.page) ? listed.page : null
      if (!page || !Array.isArray(page.sessions)) return null
      for (const session of page.sessions) {
        if (!isRecord(session)) continue
        const id = text(session.id)
        const status = text(session.status)
        if (id && (!status || status.toLowerCase() !== "ended")) ids.add(id)
      }
      const nextCursor = text(page.next_cursor)
      if (!nextCursor || seenCursors.has(nextCursor)) break
      seenCursors.add(nextCursor)
      cursor = nextCursor
    }
    return ids
  } catch {
    return null
  }
}

/** Brings an archived Room back with its agents; the kernel then lists it in the Room list and drops it from `archived_rooms`. */
export async function restoreArchivedRoom(navigator: Pick<Navigator, "requestKernel">, kernelId: Parameters<Navigator["requestKernel"]>[0], roomId: string): Promise<KernelChangeResult> {
  try {
    const reply = await navigator.requestKernel(kernelId, { RestoreSession: { session_id: roomId } })
    return "SessionRestored" in reply ? { changed: true } : { changed: false, reason: "The kernel did not confirm the restore. Try again." }
  } catch (error) {
    return { changed: false, reason: error instanceof Error ? error.message : String(error) }
  }
}
