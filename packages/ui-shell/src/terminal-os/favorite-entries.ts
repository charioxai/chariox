// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { navigatorProjects, type OutlineKernel, type OutlineRoom } from "@chariox/terminal-domain"
import { favoriteRoomKey } from "@chariox/terminal-os-model"

/** Sidebar pins and Desktop tiles share favorites; Sidebar pins retain insertion order. */
export function favoriteEntries(kernels: readonly OutlineKernel[], favorites: readonly string[]) {
  const projects = navigatorProjects(kernels).filter(({ project }) => project.id !== null && project.pinned)
  const favoriteOrder = new Map<string, number>()
  for (let i = 0; i < favorites.length; i += 1) {
    const key = favorites[i]!
    if (!favoriteOrder.has(key)) favoriteOrder.set(key, i)
  }
  const matchedRooms: { readonly kernel: OutlineKernel; readonly entry: OutlineRoom; readonly order: number }[] = []
  if (favoriteOrder.size > 0) {
    for (const kernel of kernels) {
      for (const project of kernel.projects) {
        for (const entry of project.rooms) {
          const order = favoriteOrder.get(favoriteRoomKey(kernel.id, entry.room.id))
          if (order !== undefined) matchedRooms.push({ kernel, entry, order })
        }
      }
    }
    matchedRooms.sort((left, right) => (left.entry.room.pinnedAtMs ?? Number.MAX_SAFE_INTEGER) - (right.entry.room.pinnedAtMs ?? Number.MAX_SAFE_INTEGER) || left.order - right.order)
  }
  const rooms = matchedRooms.map(({ kernel, entry }) => ({ kernel, entry }))
  return {
    projects,
    rooms,
    ordered: [
      ...projects.map(item => ({ kind: "project" as const, ...item, pinnedAtMs: item.project.pinnedAtMs ?? Number.MAX_SAFE_INTEGER })),
      ...rooms.map(item => ({ kind: "room" as const, ...item, pinnedAtMs: item.entry.room.pinnedAtMs ?? Number.MAX_SAFE_INTEGER })),
    ].sort((left, right) => left.pinnedAtMs - right.pinnedAtMs),
  }
}
export type FavoriteEntries = ReturnType<typeof favoriteEntries>
