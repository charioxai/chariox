// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Where a person left an agent pane's transcript. It is private to that person and lives in client storage, next to their
// Desks and drafts. A position in pixels means nothing until the turns above it are loaded, so the place is a turn and the
// distance into it; a reader at the end has no place to restore, because the pane follows its end.
import type { ClientStorage, ClientStorageKey, ClientStorageWrite } from "@chariox/terminal-domain"

export type PanePlace = "end" | { readonly turnId: string; readonly offset: number }

/** The pane's agent, as the kernel names it. */
export interface PaneAddress { readonly kernelId: string; readonly roomId: string; readonly agentId: string }

/** A turn's box in the pane's coordinates (the pane's top edge is 0). */
export interface TurnBox { readonly turnId: string; readonly top: number; readonly bottom: number }

/** A person's saved places are bounded: the most recently saved panes keep theirs, the oldest are dropped. */
export const MOST_PANE_PLACES = 200

interface SavedPane extends PaneAddress { readonly place: Exclude<PanePlace, "end"> }

function isSavedPane(value: unknown): value is SavedPane {
  if (typeof value !== "object" || value === null) return false
  const { kernelId, roomId, agentId, place } = value as Record<string, unknown>
  if (typeof kernelId !== "string" || typeof roomId !== "string" || typeof agentId !== "string" || typeof place !== "object" || place === null) return false
  const { turnId, offset } = place as { turnId?: unknown; offset?: unknown }
  return typeof turnId === "string" && turnId !== "" && typeof offset === "number" && Number.isFinite(offset) && offset >= 0
}

/** One record per person, oldest save first. A reader at the end has no entry: the pane follows its end. */
function panePlacesKey(principal: string): ClientStorageKey<readonly SavedPane[]> {
  return {
    name: `chariox.os.v1.pane-places:${encodeURIComponent(principal)}`,
    parse(stored) {
      try {
        const value = JSON.parse(stored) as { principal?: unknown; panes?: unknown }
        if (value.principal !== principal || !Array.isArray(value.panes)) return undefined
        const out: SavedPane[] = []
        for (let i = 0; i < value.panes.length; i += 1) {
          const item = value.panes[i]
          if (isSavedPane(item)) out.push(item)
        }
        return out
      } catch { return undefined }
    },
    serialize: panes => JSON.stringify({ principal, panes }),
  }
}

const same = (pane: PaneAddress, address: PaneAddress) => pane.kernelId === address.kernelId && pane.roomId === address.roomId && pane.agentId === address.agentId

export function readPanePlace(storage: ClientStorage, principal: string, address: PaneAddress): PanePlace | undefined {
  const panes = storage.read(panePlacesKey(principal))
  if (!panes) return undefined
  for (let i = 0; i < panes.length; i += 1) {
    const pane = panes[i]!
    if (same(pane, address)) return pane.place
  }
  return undefined
}

export function savePanePlace(storage: ClientStorage, principal: string, address: PaneAddress, place: PanePlace): ClientStorageWrite {
  const key = panePlacesKey(principal)
  const existing = storage.read(key)
  if (place === "end") {
    if (!existing || existing.length === 0) return { saved: true }
    let found = false
    const kept: SavedPane[] = []
    for (let i = 0; i < existing.length; i += 1) {
      const pane = existing[i]!
      if (same(pane, address)) { found = true; continue }
      kept.push(pane)
    }
    if (!found) return { saved: true }
    return storage.write(key, kept.length > MOST_PANE_PLACES ? kept.slice(-MOST_PANE_PLACES) : kept)
  }
  if (existing && existing.length > 0 && existing.length <= MOST_PANE_PLACES) {
    const last = existing[existing.length - 1]!
    if (same(last, address) && last.place.turnId === place.turnId && last.place.offset === place.offset) {
      return { saved: true }
    }
  }
  const panes: SavedPane[] = []
  if (existing) {
    for (let i = 0; i < existing.length; i += 1) {
      const pane = existing[i]!
      if (!same(pane, address)) panes.push(pane)
    }
  }
  panes.push({ kernelId: address.kernelId, roomId: address.roomId, agentId: address.agentId, place })
  return storage.write(key, panes.length > MOST_PANE_PLACES ? panes.slice(-MOST_PANE_PLACES) : panes)
}

/** A Room that is archived or deleted takes its panes' places with it. */
export function forgetRoomPlaces(storage: ClientStorage, principal: string, kernelId: string, roomId: string): ClientStorageWrite {
  const key = panePlacesKey(principal)
  const panes = storage.read(key)
  if (!panes || panes.length === 0) return { saved: true }
  const kept: SavedPane[] = []
  for (let i = 0; i < panes.length; i += 1) {
    const pane = panes[i]!
    if (pane.kernelId !== kernelId || pane.roomId !== roomId) kept.push(pane)
  }
  return kept.length === panes.length ? { saved: true } : storage.write(key, kept)
}

/**
 * The place a reader is at: within `endGap` of the end it is the end; otherwise the first turn still showing at the top of the pane,
 * and how far into it the top has scrolled.
 */
export function placeOfReader(distanceFromEnd: number, endGap: number, turns: readonly TurnBox[]): PanePlace {
  if (distanceFromEnd <= endGap) return "end"
  for (let i = 0; i < turns.length; i += 1) {
    const turn = turns[i]!
    if (turn.bottom > 1) return { turnId: turn.turnId, offset: Math.max(0, Math.round(-turn.top)) }
  }
  return "end"
}

/** The scroll offset that puts a saved place at the top of the pane, given where its turn sits now (in the pane's coordinates) and the current scroll offset. */
export const scrollTopOfPlace = (place: Exclude<PanePlace, "end">, turnTop: number, scrollTop: number): number => Math.max(0, Math.round(scrollTop + turnTop + place.offset))
