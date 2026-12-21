// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The catalog views opened in a Room are kept once per Room: every window of the Room, on every Desk, lists the same ones,
// including a window created after they were opened.
import type { ShellState } from "./shell-state.js"
import { tabsForFrame, type WindowTab } from "./window-tabs.js"

/** The views a person opens beside the Room's own, in the order the Open menu lists them. */
export const roomCatalogViews = ["browser", "terminal", "files", "vault", "history", "extensions", "notifications", "slices"] as const
export type RoomCatalogView = (typeof roomCatalogViews)[number]

export const isRoomTab = (tab: WindowTab): boolean => tab.kind === "room" || tab.kind === "workflow"

/** The catalog views opened in this Room, in catalog order; a saved id this build no longer offers is ignored. */
export function roomOpenViews(tab: WindowTab): readonly RoomCatalogView[] {
  const saved = tab.openViews
  if (!Array.isArray(saved) || saved.length === 0) return []
  const out: RoomCatalogView[] = []
  for (let i = 0; i < roomCatalogViews.length; i++) {
    const view = roomCatalogViews[i]!
    for (let j = 0; j < saved.length; j++) {
      if (saved[j] === view) {
        out.push(view)
        break
      }
    }
  }
  return out
}

/** The windows of one Room, on every Desk. */
export function roomSiblings(state: ShellState, of: WindowTab): WindowTab[] {
  const out: WindowTab[] = []
  for (let d = 0; d < state.desks.length; d++) {
    const windows = state.desks[d]!.windows
    for (let w = 0; w < windows.length; w++) {
      const tabs = tabsForFrame(windows[w]!)
      for (let t = 0; t < tabs.length; t++) {
        const tab = tabs[t]!
        if (isRoomTab(tab) && tab.kernel === of.kernel && tab.roomId === of.roomId) out.push(tab)
      }
    }
  }
  return out
}

function firstRoomSibling(state: ShellState, of: WindowTab): WindowTab | undefined {
  for (let d = 0; d < state.desks.length; d++) {
    const windows = state.desks[d]!.windows
    for (let w = 0; w < windows.length; w++) {
      const tabs = tabsForFrame(windows[w]!)
      for (let t = 0; t < tabs.length; t++) {
        const tab = tabs[t]!
        if (isRoomTab(tab) && tab.kernel === of.kernel && tab.roomId === of.roomId) return tab
      }
    }
  }
  return undefined
}

/** A Room tab that is about to be added starts with the views already opened in its Room. */
export function withRoomViews<T extends WindowTab>(state: ShellState, tab: T): T {
  if (!isRoomTab(tab) || Array.isArray(tab.openViews)) return tab
  const sibling = firstRoomSibling(state, tab)
  return sibling ? { ...tab, openViews: [...roomOpenViews(sibling)] } : tab
}
