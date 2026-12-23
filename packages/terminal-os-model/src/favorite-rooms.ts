// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Rooms a person starred in the Sidebar. The kernel keeps no pin for a Room (it does for a Project), so
// the stars are a choice of this browser, kept per person like the shortcut bindings.
import type { ClientStorage, ClientStorageKey, ClientStorageWrite } from "@chariox/terminal-domain"

/** A Room across kernels: Room ids are only unique within their kernel. */
export const favoriteRoomKey = (kernelId: string, roomId: string): string => `${kernelId}:${roomId}`

const emptyFavoriteRooms: readonly string[] = []

const favoriteRoomsStorageKey = (principal: string): ClientStorageKey<readonly string[]> => ({
  name: `chariox.os.v1.favorite-rooms:${principal}`,
  parse: stored => {
    try {
      const parsed: unknown = JSON.parse(stored)
      if (!Array.isArray(parsed)) return undefined
      const out: string[] = []
      for (let i = 0; i < parsed.length; i += 1) {
        const key = parsed[i]
        if (typeof key === "string") out.push(key)
      }
      return out
    } catch { return undefined }
  },
  serialize: value => JSON.stringify(value),
})

export function loadFavoriteRooms(storage: ClientStorage, principal: string): readonly string[] {
  return storage.read(favoriteRoomsStorageKey(principal)) ?? emptyFavoriteRooms
}

export function saveFavoriteRooms(storage: ClientStorage, principal: string, keys: readonly string[]): ClientStorageWrite {
  return storage.write(favoriteRoomsStorageKey(principal), keys)
}

/** The list with the Room starred, or unstarred when it was. */
export function toggledFavoriteRoom(keys: readonly string[], key: string): readonly string[] {
  let found = false
  const out: string[] = []
  for (let i = 0; i < keys.length; i += 1) {
    const other = keys[i]!
    if (other === key) { found = true; continue }
    out.push(other)
  }
  if (!found) out.push(key)
  return out
}
