// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { navigatorProjects, type OutlineKernel, type OutlineProject, type OutlineRoom } from "@chariox/terminal-domain"
import { favoriteRoomKey } from "@chariox/terminal-os-model"

export interface FavoriteProjectItem {
  readonly kernel: OutlineKernel
  readonly project: OutlineProject
}

export interface FavoriteRoomItem {
  readonly kernel: OutlineKernel
  readonly entry: OutlineRoom
}

export type FavoriteOrderedItem =
  | (FavoriteProjectItem & { readonly kind: "project"; readonly pinnedAtMs: number })
  | (FavoriteRoomItem & { readonly kind: "room"; readonly pinnedAtMs: number })

export interface FavoriteEntries {
  readonly projects: readonly FavoriteProjectItem[]
  readonly rooms: readonly FavoriteRoomItem[]
  readonly ordered: readonly FavoriteOrderedItem[]
}

export const emptyFavoriteEntries: FavoriteEntries = {
  projects: [],
  rooms: [],
  ordered: [],
}

function kernelSupportsRoomPins(kernel: OutlineKernel): boolean {
  return (kernel.connectivity.state === "connected" && (kernel.connectivity.protocol ?? 0) >= 588)
    || kernel.projects.some(project => project.rooms.some(entry => entry.room.pinned !== undefined))
}

/** Sidebar pins and Desktop tiles share favorites; Sidebar pins retain insertion order. */
export function favoriteEntries(kernels: readonly OutlineKernel[], favorites: readonly string[]): FavoriteEntries {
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
  if (projects.length === 0 && matchedRooms.length === 0) return emptyFavoriteEntries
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

export function sameFavoriteEntries(left: FavoriteEntries, right: FavoriteEntries): boolean {
  if (left === right) return true
  if (left.projects.length !== right.projects.length || left.rooms.length !== right.rooms.length || left.ordered.length !== right.ordered.length) return false
  for (let i = 0; i < left.projects.length; i += 1) {
    const a = left.projects[i]!, b = right.projects[i]!
    if (a.kernel.id !== b.kernel.id || a.project.id !== b.project.id || a.project.name !== b.project.name || a.project.pinned !== b.project.pinned || a.project.pinnedAtMs !== b.project.pinnedAtMs) return false
  }
  for (let i = 0; i < left.rooms.length; i += 1) {
    const a = left.rooms[i]!, b = right.rooms[i]!
    if (a.kernel.id !== b.kernel.id || a.entry.room.id !== b.entry.room.id || a.entry.room.title !== b.entry.room.title || a.entry.room.pinned !== b.entry.room.pinned || a.entry.room.pinnedAtMs !== b.entry.room.pinnedAtMs || kernelSupportsRoomPins(a.kernel) !== kernelSupportsRoomPins(b.kernel)) return false
  }
  for (let i = 0; i < left.ordered.length; i += 1) {
    const a = left.ordered[i]!, b = right.ordered[i]!
    if (a.kind !== b.kind || a.pinnedAtMs !== b.pinnedAtMs || a.kernel.id !== b.kernel.id) return false
    if (a.kind === "project" && b.kind === "project" && a.project.id !== b.project.id) return false
    if (a.kind === "room" && b.kind === "room" && a.entry.room.id !== b.entry.room.id) return false
  }
  return true
}
