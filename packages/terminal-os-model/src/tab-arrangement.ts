// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A window with several tabs can show some of them side by side, in two columns of sub-windows, as the prototype's
// "Arrange tabs" does. The arrangement is saved on the window; tabs it does not place stay in the strip.

import type { Arrangement } from "./desk-arrangement.js"
import { updatedActiveDesk, type ShellState } from "./shell-state.js"
import { activeTabForFrame, tabsForFrame, type TabArrangement, type WindowFrame } from "./window-tabs.js"

function hasTabId(tabs: readonly { readonly id: string }[], id: string): boolean {
  for (let i = 0; i < tabs.length; i += 1) {
    if (tabs[i]!.id === id) return true
  }
  return false
}

/** The window's saved arrangement for the tabs it still has, or null when it has none to arrange. */
export function tabArrangementOf(frame: WindowFrame): TabArrangement | null {
  const arrangement = frame.tabArrangement
  if (!arrangement) return null
  const tabs = tabsForFrame(frame)
  if (tabs.length < 2) return null
  const slots = arrangement.slots
  let dirty = false
  for (let i = 0; i < slots.length; i += 1) {
    const id = slots[i]
    if (id !== null && !hasTabId(tabs, id!)) { dirty = true; break }
  }
  if (!dirty) return arrangement
  const cleaned = new Array<string | null>(slots.length)
  for (let i = 0; i < slots.length; i += 1) {
    const id = slots[i]!
    cleaned[i] = id !== null && hasTabId(tabs, id) ? id : null
  }
  return { ...arrangement, slots: cleaned }
}

/** The arrangement the window shows now: only while the selected tab is one of its sub-windows. */
export function displayedTabArrangement(frame: WindowFrame): TabArrangement | null {
  const arrangement = tabArrangementOf(frame)
  if (!arrangement) return null
  const activeId = activeTabForFrame(frame).id
  const slots = arrangement.slots
  for (let i = 0; i < slots.length; i += 1) {
    if (slots[i] === activeId) return arrangement
  }
  return null
}

/** The tab ids of one column of the arrangement, top to bottom, leaving out empty slots. */
export function arrangementColumn(arrangement: TabArrangement, side: "left" | "right"): string[] {
  const start = side === "left" ? 0 : arrangement.left
  const end = Math.min(arrangement.slots.length, side === "left" ? arrangement.left : arrangement.left + arrangement.right)
  const out: string[] = []
  for (let i = start; i < end; i += 1) {
    const id = arrangement.slots[i]
    if (id !== null && id !== undefined) out.push(id)
  }
  return out
}

/**
 * Applies the arrangement a person drafted: "freeform" returns the window to a single tab at a time. The selected
 * tab moves to the first sub-window when it is not in one, so the window shows what it was arranged to show.
 */
export function arrangeWindowTabs(state: ShellState, windowId: string, draft: Arrangement): ShellState {
  const preset = draft.preset
  if (preset === null) return state
  return updatedActiveDesk(state, desk => {
    let frame: WindowFrame | undefined
    for (let i = 0; i < desk.windows.length; i += 1) {
      if (desk.windows[i]!.id === windowId) { frame = desk.windows[i]; break }
    }
    if (!frame?.tabs || frame.tabs.length < 2) return
    if (preset === "freeform") {
      delete frame.tabArrangement
      return
    }
    const slots = [...draft.slots]
    const arrangement: TabArrangement = { preset, left: draft.left, right: draft.right, slots }
    frame.tabArrangement = arrangement
    const activeId = activeTabForFrame(frame).id
    let firstPlaced: string | null = null
    let activePlaced = false
    for (let i = 0; i < slots.length; i += 1) {
      const id = slots[i]
      if (id === null || id === undefined) continue
      if (firstPlaced === null) firstPlaced = id
      if (id === activeId) { activePlaced = true; break }
    }
    if (firstPlaced !== null && !activePlaced) frame.activeTabId = firstPlaced
  })
}
