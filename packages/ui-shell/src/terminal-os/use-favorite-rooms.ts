// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Sidebar's starred Rooms: read for the signed-in person, and kept when they star or unstar one.
import { useState } from "react"
import type { ClientStorage } from "@chariox/terminal-domain"
import { reportUiError } from "./ui-error.js"
import { loadFavoriteRooms, saveFavoriteRooms, toggledFavoriteRoom } from "@chariox/terminal-os-model"

export function useFavoriteRooms(storage: ClientStorage, principal: string | null) {
  const [saved, setSaved] = useState<{ readonly principal: string; readonly keys: readonly string[] } | null>(null)
  const favorites = principal === null ? [] : saved?.principal === principal ? saved.keys : loadFavoriteRooms(storage, principal)
  const toggle = (key: string) => {
    if (principal === null) return
    const keys = toggledFavoriteRoom(favorites, key)
    setSaved({ principal, keys })
    const result = saveFavoriteRooms(storage, principal, keys)
    if (!result.saved) reportUiError("favorite-rooms.save", result.reason)
  }
  return { favorites, toggle }
}
