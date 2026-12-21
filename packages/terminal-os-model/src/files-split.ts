// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Where a Files window puts the line between its list and its preview: the list's share of the width, kept on the window's tab like the rest of its arrangement, so a reload brings it back.
import { updatedActiveDesk, type ShellState } from "./shell-state.js"
import { tabsForFrame, type WindowTab } from "./window-tabs.js"

export const filesSplitOf = (tab: WindowTab): number | null => typeof tab.filesSplit === "number" && tab.filesSplit > 0 && tab.filesSplit < 1 ? tab.filesSplit : null

function findById<T extends { readonly id: string }>(items: readonly T[], id: string): T | undefined {
  for (let i = 0; i < items.length; i++) {
    const item = items[i]!
    if (item.id === id) return item
  }
  return undefined
}

export function setFilesSplit(state: ShellState, windowId: string, tabId: string, ratio: number): ShellState {
  if (!(ratio > 0 && ratio < 1)) return state
  const desk = findById(state.desks, state.activeDeskId)
  const frame = desk ? findById(desk.windows, windowId) : undefined
  if (!frame || !findById(tabsForFrame(frame), tabId)) return state
  return updatedActiveDesk(state, active => { findById(tabsForFrame(findById(active.windows, windowId)!), tabId)!.filesSplit = ratio })
}
