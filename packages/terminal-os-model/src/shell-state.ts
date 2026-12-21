// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The OS model is pure state: Desks and their windows, kept in client storage
// and keyed to kernel content by ids only, so a Desk outlives an offline kernel.
// Every change returns a new state; the ported window and tiling modules mutate
// only the private copy a change works on.

import { closeDeskWindow, deleteDesk } from "./desk-overview.js"
import { openTiledWindow, reconcileDesktopTiles, type TileNode } from "./desktop-tiling.js"
import { excludedFromTiles, isFrameVisibleOnDesk, visibleDeskWindows, type MachineDeskLayout } from "./machine-windows.js"
import { withRoomViews } from "./room-catalog.js"
import { ensureTabsForFrame, type WindowFrame, type WindowTab } from "./window-tabs.js"

export type DeskId = string & { readonly __brand: "DeskId" }

export interface Desk {
  readonly id: DeskId
  windows: WindowFrame[]
  tiling: TileNode | null
  /** Client-private: another person in the same Room never moves it. */
  focusedWindowId: string | null
  /** Machine currently shown on this Desk; machine windows of other machines stay mounted but put away. */
  activeMachineId?: string | null
  /** Saved per-machine tiling and focus snapshots for exact restore on chip switch. */
  machineLayouts?: Record<string, MachineDeskLayout>
}

export interface ShellState {
  readonly version: 1
  readonly desks: readonly [Desk, ...Desk[]]
  readonly activeDeskId: DeskId
}

function emptyDesk(id: string): Desk {
  return { id: id as DeskId, windows: [], tiling: null, focusedWindowId: null }
}

export function initialShellState(): ShellState {
  const desk = emptyDesk("desk-1")
  return { version: 1, desks: [desk], activeDeskId: desk.id }
}

export function activeDesk(state: ShellState): Desk {
  const desk = state.desks.find(candidate => candidate.id === state.activeDeskId)
  if (!desk) throw new Error(`Shell state has no Desk ${state.activeDeskId}`)
  return desk
}

/**
 * Restores Desk order and selection from machine-local kernel continuity state without discarding
 * any windows already present on matching Desks. Returns `state` unchanged when already equal.
 */
export function applyLocalUiDesks(
  state: ShellState,
  desks: readonly { readonly id: string }[],
  activeDeskId: string,
): ShellState {
  if (desks.length === 0) return state
  const seen = new Set<string>()
  const uniqueIds: string[] = []
  for (const entry of desks) {
    if (!entry.id || seen.has(entry.id)) continue
    seen.add(entry.id)
    uniqueIds.push(entry.id)
  }
  if (uniqueIds.length === 0 || !seen.has(activeDeskId)) return state
  const existingById = new Map(state.desks.map(desk => [desk.id as string, desk]))
  const nextDesks = uniqueIds.map(id => existingById.get(id) ?? emptyDesk(id)) as [Desk, ...Desk[]]
  const unchanged = state.activeDeskId === activeDeskId
    && state.desks.length === nextDesks.length
    && state.desks.every((desk, index) => desk.id === nextDesks[index]!.id)
  if (unchanged) return state
  return { version: 1, desks: nextDesks, activeDeskId: activeDeskId as DeskId }
}

/** Desk names follow the Desk's position, so deleting one renumbers the rest. */
export function deskName(state: ShellState, desk: Desk): string {
  return `Desk ${Math.max(0, state.desks.indexOf(desk)) + 1}`
}

export function unusedId(prefix: string, taken: ReadonlySet<string>): string {
  for (let suffix = taken.size + 1; ; suffix++) {
    const id = `${prefix}-${suffix}`
    if (!taken.has(id)) return id
  }
}

/** Ids of every window and window tab on every Desk. */
export function takenWindowIds(state: ShellState): Set<string> {
  const taken = new Set<string>()
  for (const desk of state.desks) {
    for (const frame of desk.windows) {
      taken.add(frame.id)
      if (frame.tabs) for (const tab of frame.tabs) taken.add(tab.id)
    }
  }
  return taken
}

export function updatedActiveDesk(state: ShellState, change: (desk: Desk) => void): ShellState {
  const index = state.desks.findIndex(candidate => candidate.id === state.activeDeskId)
  if (index === -1) throw new Error(`Shell state has no Desk ${state.activeDeskId}`)
  const desk = structuredClone(state.desks[index]!)
  change(desk)
  // Revealing another frame restores the Desk once; returning focus must not maximize the old frame again.
  // Never clear maximized on put-away frames of another machine.
  for (const frame of visibleDeskWindows(desk)) if (frame.maximized && !frame.minimized && frame.id !== desk.focusedWindowId) frame.maximized = false
  const desks = [...state.desks] as [Desk, ...Desk[]]
  desks[index] = desk
  return { ...state, desks }
}

export function addDesk(state: ShellState): ShellState {
  const currentMachine = activeDesk(state).activeMachineId ?? null
  const desk: Desk = { ...emptyDesk(unusedId("desk", new Set(state.desks.map(candidate => candidate.id)))), ...(currentMachine ? { activeMachineId: currentMachine } : {}) }
  return { ...state, desks: [...state.desks, desk], activeDeskId: desk.id }
}

export function switchDesk(state: ShellState, deskId: string): ShellState {
  const desk = state.desks.find(candidate => candidate.id === deskId)
  return desk ? { ...state, activeDeskId: desk.id } : state
}

/** The last Desk cannot be removed. */
export function removeDesk(state: ShellState, deskId: string): ShellState {
  const result = deleteDesk(state.desks, deskId, state.activeDeskId)
  if (!result.deleted) return state
  const [first, ...rest] = result.desks
  return { ...state, desks: [first!, ...rest], activeDeskId: result.activeDeskId as DeskId }
}

/** Opens a window on the active Desk, tiled beside the focused one, and focuses it. */
export function openWindow(state: ShellState, tab: WindowTab): ShellState {
  const frame: WindowFrame = { ...structuredClone(withRoomViews(state, tab)), id: unusedId("window", takenWindowIds(state)) }
  return updatedActiveDesk(state, desk => {
    focusDeskWindow(desk, openTiledWindow(desk, frame, desk.focusedWindowId, excludedFromTiles(desk)))
  })
}

/** Adds a window tab to a window; window tabs are client concepts and may mix kernels. */
export function addWindowTab(state: ShellState, windowId: string, tab: WindowTab): ShellState {
  return updatedActiveDesk(state, desk => {
    const frame = desk.windows.find(candidate => candidate.id === windowId)
    if (!frame) return
    const added = { ...structuredClone(withRoomViews(state, tab)), id: unusedId("tab", takenWindowIds(state)) }
    ensureTabsForFrame(frame).push(added)
    frame.activeTabId = added.id
    focusDeskWindow(desk, frame.id)
  })
}

export function selectWindowTab(state: ShellState, windowId: string, tabId: string): ShellState {
  return updatedActiveDesk(state, desk => {
    const frame = desk.windows.find(candidate => candidate.id === windowId)
    if (!frame?.tabs?.some(tab => tab.id === tabId)) return
    frame.activeTabId = tabId
    focusDeskWindow(desk, frame.id)
  })
}

export function focusWindow(state: ShellState, windowId: string): ShellState {
  return updatedActiveDesk(state, desk => focusDeskWindow(desk, windowId))
}

/** Focuses a window of the Desk. The most recently focused window is the one a close falls back to, and a floating one sits on top. */
/** Shows `tabId` in its window on any Desk without focusing or revealing the window: a window open in its own browser tab stays minimized here. */
export function activateWindowTab(state: ShellState, deskId: string, windowId: string, tabId: string): ShellState {
  const deskIndex = state.desks.findIndex(desk => desk.id === deskId)
  if (deskIndex === -1) return state
  const desk = state.desks[deskIndex]!
  const windowIndex = desk.windows.findIndex(candidate => candidate.id === windowId)
  const frame = windowIndex === -1 ? undefined : desk.windows[windowIndex]
  if (!frame?.tabs?.some(tab => tab.id === tabId) || frame.activeTabId === tabId) return state
  const windows = [...desk.windows]
  windows[windowIndex] = { ...frame, activeTabId: tabId }
  const desks = [...state.desks] as [Desk, ...Desk[]]
  desks[deskIndex] = { ...desk, windows }
  return { ...state, desks }
}

export function focusDeskWindow(desk: Desk, windowId: string): void {
  const frame = desk.windows.find(candidate => candidate.id === windowId)
  if (!frame) return
  desk.focusedWindowId = windowId
  frame.z = Math.max(0, ...desk.windows.map(other => other.z ?? 0)) + 1
}

export function closeWindow(state: ShellState, windowId: string): ShellState {
  return updatedActiveDesk(state, desk => {
    const closed = closeDeskWindow(desk.windows, desk.focusedWindowId, windowId, frame => isFrameVisibleOnDesk(desk, frame))
    desk.windows = closed.windows
    desk.focusedWindowId = closed.focusedWindowId
    reconcileDesktopTiles(desk, excludedFromTiles(desk))
  })
}
