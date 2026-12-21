// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What the shortcuts that change the Desks and their windows do to the state.
// Opening an overlay or the Navigator, and making a new window, belong to the
// shell that shows them: those actions return null here.

import { addDesk, closeWindow, switchDesk, type ShellState } from "./shell-state.js"
import type { ShortcutAction } from "./shortcuts.js"
import { arrangeRoomViewTiles, closeRoomViewTile, selectRoomView, toggleRoomViewsFullScreen, roomLayoutOf } from "./room-view-state.js"
import { adjacentOrderedId } from "./spatial-navigation.js"
import { activeTabForFrame, type WindowFrame } from "./window-tabs.js"
import {
  closeWindowTab,
  detachWindowTab,
  focusAdjacentWindow,
  minimizeWindow,
  moveActiveTabToAdjacentWindow,
  moveWindowInTiling,
  nudgeFloatingWindow,
  selectAdjacentWindowTab,
  toggleWindowFloat,
} from "./window-arrangement.js"

/** The actions that open something or move focus into it: the shell that draws it runs these. */
export const shellShortcutActions = [
  "commandCenter", "carryAgent", "newRoom", "deskOverview", "toggleDock", "toggleTopBar", "toggleHeaders", "toggleFullscreen", "previousRoomPane", "nextRoomPane", "shortcutHelp", "focusPrompt",
  "maximizeWindow", "popOutWindow", "arrangeWindowTabs", "toggleRoomPanel", "openRoomView", "agentSettings", "returnCarried",
  "toggleRoomOverview", "toggleRoomPanesFullscreen", "focusPaneAbove", "focusPaneBelow", "cycleColumnWidth", "moveColumnLeft", "moveColumnRight", "stackIntoLeft", "stackIntoRight", "hidePane", "newPane",
] as const satisfies readonly ShortcutAction[]

export type ShellShortcutAction = (typeof shellShortcutActions)[number]

/** The actions `runDeskShortcut` changes the state for. */
export const deskShortcutActions = [
  "previousDeskWindow", "nextDeskWindow", "previousWindowTab", "nextWindowTab", "previousDesk", "nextDesk", "addDesk",
  "closeWindow", "minimizeWindow", "closeWindowTab", "toggleFloatWindow", "moveWindowEarlier", "moveWindowLater",
  "moveTabToPreviousWindow", "moveTabToNextWindow", "detachWindowTab",
  "previousView", "nextView", "closeView", "arrangeViews", "toggleViewsFullscreen",
  "floatLeft", "floatRight", "floatUp", "floatDown", "floatNarrower", "floatWider", "floatShorter", "floatTaller",
] as const satisfies readonly ShortcutAction[]

/** How far one key press moves or resizes a floating window, as a fraction of the Desktop. */
export const floatKeyStep = 0.05

const floatChanges: Partial<Record<ShortcutAction, { x?: number; y?: number; w?: number; h?: number }>> = {
  floatLeft: { x: -floatKeyStep },
  floatRight: { x: floatKeyStep },
  floatUp: { y: -floatKeyStep },
  floatDown: { y: floatKeyStep },
  floatNarrower: { w: -floatKeyStep },
  floatWider: { w: floatKeyStep },
  floatShorter: { h: -floatKeyStep },
  floatTaller: { h: floatKeyStep },
}

function focusedWindow(state: ShellState): WindowFrame | undefined {
  for (let i = 0; i < state.desks.length; i += 1) {
    const desk = state.desks[i]!
    if (desk.id !== state.activeDeskId) continue
    if (!desk.focusedWindowId) return undefined
    for (let j = 0; j < desk.windows.length; j += 1) {
      const frame = desk.windows[j]!
      if (frame.id === desk.focusedWindowId) return frame
    }
    return undefined
  }
  return undefined
}

export function runDeskShortcut(state: ShellState, action: ShortcutAction): ShellState | null {
  switch (action) {
    case "previousDeskWindow": return focusAdjacentWindow(state, -1)
    case "nextDeskWindow": return focusAdjacentWindow(state, 1)
    case "previousWindowTab": return selectAdjacentWindowTab(state, -1)
    case "nextWindowTab": return selectAdjacentWindowTab(state, 1)
    case "previousDesk": return deskStep(state, -1)
    case "nextDesk": return deskStep(state, 1)
    case "addDesk": return addDesk(state)
    case "closeWindow": {
      const focused = focusedWindow(state)
      return focused ? closeWindow(state, focused.id) : state
    }
    case "minimizeWindow": {
      const focused = focusedWindow(state)
      return focused ? minimizeWindow(state, focused.id) : state
    }
    case "closeWindowTab": {
      const focused = focusedWindow(state)
      return focused ? closeWindowTab(state, focused.id, focused.activeTabId ?? focused.id) : state
    }
    case "toggleFloatWindow": {
      const focused = focusedWindow(state)
      return focused ? toggleWindowFloat(state, focused.id) : state
    }
    case "moveWindowEarlier": return moveWindowInTiling(state, -1)
    case "moveWindowLater": return moveWindowInTiling(state, 1)
    case "moveTabToPreviousWindow": return moveActiveTabToAdjacentWindow(state, -1)
    case "moveTabToNextWindow": return moveActiveTabToAdjacentWindow(state, 1)
    case "previousView": case "nextView": {
      const focused = focusedWindow(state)
      const tab = focused ? activeRoomTab(focused) : null
      return focused && tab ? stepView(state, focused, tab, action === "nextView" ? 1 : -1) : state
    }
    case "closeView": {
      const focused = focusedWindow(state)
      const tab = focused ? activeRoomTab(focused) : null
      return focused && tab ? closeRoomViewTile(state, focused.id, tab.id, roomLayoutOf(tab).panelSection) : state
    }
    case "arrangeViews": {
      const focused = focusedWindow(state)
      const tab = focused ? activeRoomTab(focused) : null
      return focused && tab ? arrangeRoomViewTiles(state, focused.id, tab.id) : state
    }
    case "toggleViewsFullscreen": {
      const focused = focusedWindow(state)
      const tab = focused ? activeRoomTab(focused) : null
      return focused && tab ? toggleRoomViewsFullScreen(state, focused.id, tab.id) : state
    }
    case "detachWindowTab": {
      const focused = focusedWindow(state)
      return focused ? detachWindowTab(state, focused.id, focused.activeTabId ?? focused.id) : state
    }
    case "floatLeft": case "floatRight": case "floatUp": case "floatDown":
    case "floatNarrower": case "floatWider": case "floatShorter": case "floatTaller": {
      const focused = focusedWindow(state)
      return focused?.float ? nudgeFloatingWindow(state, focused.id, floatChanges[action]!) : state
    }
    default: return null
  }
}

function deskStep(state: ShellState, direction: -1 | 1): ShellState {
  const next = adjacentOrderedId(state.desks, state.activeDeskId, direction)
  return next ? switchDesk(state, next) : state
}

function activeRoomTab(frame: WindowFrame) {
  const tab = activeTabForFrame(frame)
  return tab.kind === "room" || tab.kind === "workflow" ? tab : null
}

/** Selects the next or previous open view of the window's Room: the main view, then the secondary tiles top to bottom. */
function stepView(state: ShellState, frame: WindowFrame, tab: ReturnType<typeof activeTabForFrame>, direction: -1 | 1): ShellState {
  const layout = roomLayoutOf(tab)
  let total = 1
  let at = layout.main === layout.panelSection ? 0 : -1
  for (let i = 0; i < layout.groups.length; i += 1) {
    const ids = layout.groups[i]!.ids
    for (let j = 0; j < ids.length; j += 1) {
      if (at === -1 && ids[j] === layout.panelSection) at = total
      total += 1
    }
  }
  let targetIndex = (Math.max(at, 0) + direction + total) % total
  let next = layout.main
  if (targetIndex > 0) {
    targetIndex -= 1
    for (let i = 0; i < layout.groups.length; i += 1) {
      const ids = layout.groups[i]!.ids
      if (targetIndex < ids.length) { next = ids[targetIndex]!; break }
      targetIndex -= ids.length
    }
  }
  return next && next !== layout.panelSection ? selectRoomView(state, frame.id, tab.id, next) : state
}
