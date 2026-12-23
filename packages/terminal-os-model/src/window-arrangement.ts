// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// How the windows of the active Desk are arranged: tiled in the split tree or
// floating above it, minimized, focused, and their tabs. Every function returns
// a new state. Window tabs are client concepts: a tab may move to any window
// of the Desk whatever kernel it shows.

import { desktopTilesReconciled, placeDetachedTile, reconcileDesktopTiles, resizeDesktopSplit, swapDesktopTiles, tileLeaves, tileSplits, type TileRect, type TileSplit } from "./desktop-tiling.js"
import { excludedFromTiles, isFrameVisibleOnDesk, switchShellMachine, visibleDeskWindows } from "./machine-windows.js"
import { activeDesk, clearUnfocusedMaximized, closeWindow, focusDeskWindowImmutably, focusWindow, openWindow, selectWindowTab, switchDesk, updateActiveDeskTab, type Desk, type ShellState } from "./shell-state.js"
import { adjacentOrderedId } from "./spatial-navigation.js"
import { showRoomAgent } from "./room-view-state.js"
import { activeTabForFrame, detachTab, moveTab, tabsForFrame, type UnitRect, type WindowFrame, type WindowTab } from "./window-tabs.js"

/** The smallest a floating window can be, as a fraction of the Desktop. */
export const minimumFloatSize = 0.2

export function clampFloatRect(rect: UnitRect): UnitRect {
  const w = Math.min(1, Math.max(minimumFloatSize, rect.w))
  const h = Math.min(1, Math.max(minimumFloatSize, rect.h))
  return { w, h, x: Math.min(1 - w, Math.max(0, rect.x)), y: Math.min(1 - h, Math.max(0, rect.y)) }
}

const cascadeStep = 0.04

/** Each new floating window sits a step below and right of the last, so none hides another. */
function cascadedFloatRect(floatingCount: number): UnitRect {
  const offset = (floatingCount % 6) * cascadeStep
  return clampFloatRect({ x: 0.1 + offset, y: 0.08 + offset, w: 0.55, h: 0.6 })
}

function reconcile(desk: Desk): void {
  reconcileDesktopTiles(desk, excludedFromTiles(desk))
}

// At tile capacity reconciliation bundles a frame into another one. Follow
// its selected tab so focus still names the window the person can see.
function reconcileAndFocus(desk: Desk, windowId: string, tabId: string): void {
  reconcile(desk)
  const survivor = desk.windows.find(frame => frame.id === windowId) ?? desk.windows.find(frame => tabsForFrame(frame).some(tab => tab.id === tabId))
  if (survivor) focusDeskWindowImmutably(desk, survivor.id)
  clearUnfocusedMaximized(desk)
}

/** The windows that show, in the order keyboard focus walks them: tiles first, then floating windows. */
export function visibleWindowOrder(desk: Desk): string[] {
  const visible = visibleDeskWindows(desk)
  const shown = new Set<string>()
  for (const frame of visible) if (!frame.minimized) shown.add(frame.id)
  const tiled: string[] = []
  const tiledSet = new Set<string>()
  for (const leaf of tileLeaves(desk.tiling)) {
    if (shown.has(leaf.id)) {
      tiled.push(leaf.id)
      tiledSet.add(leaf.id)
    }
  }
  for (const frame of visible) {
    if (!frame.minimized && frame.float !== undefined && !tiledSet.has(frame.id)) tiled.push(frame.id)
  }
  return tiled
}

export function floatWindow(state: ShellState, windowId: string): ShellState {
  const index = state.desks.findIndex(candidate => candidate.id === state.activeDeskId)
  if (index === -1) throw new Error(`Shell state has no Desk ${state.activeDeskId}`)
  const current = state.desks[index]!
  const frameIndex = current.windows.findIndex(candidate => candidate.id === windowId)
  const existing = frameIndex === -1 ? undefined : current.windows[frameIndex]
  if (!existing || existing.float) return state
  const floatRect = cascadedFloatRect(visibleDeskWindows(current).filter(other => other.float).length)
  const windows = [...current.windows]
  windows[frameIndex] = { ...existing, float: floatRect }
  const desk: Desk = { ...current, windows }
  reconcile(desk)
  focusDeskWindowImmutably(desk, existing.id)
  clearUnfocusedMaximized(desk)
  const desks = [...state.desks] as [Desk, ...Desk[]]
  desks[index] = desk
  return { ...state, desks }
}

export function tileWindow(state: ShellState, windowId: string): ShellState {
  const index = state.desks.findIndex(candidate => candidate.id === state.activeDeskId)
  if (index === -1) throw new Error(`Shell state has no Desk ${state.activeDeskId}`)
  const current = state.desks[index]!
  const frameIndex = current.windows.findIndex(candidate => candidate.id === windowId)
  const existing = frameIndex === -1 ? undefined : current.windows[frameIndex]
  if (!existing?.float) return state
  const tabId = activeTabForFrame(existing).id
  const { float: _, ...tiledFrame } = existing
  const windows = [...current.windows]
  windows[frameIndex] = tiledFrame
  const desk: Desk = { ...current, windows }
  reconcile(desk)
  const survivor = desk.windows.find(frame => frame.id === windowId) ?? desk.windows.find(frame => tabsForFrame(frame).some(tab => tab.id === tabId))
  if (survivor) focusDeskWindowImmutably(desk, survivor.id)
  clearUnfocusedMaximized(desk)
  const desks = [...state.desks] as [Desk, ...Desk[]]
  desks[index] = desk
  return { ...state, desks }
}

function findWindowFrame(state: ShellState, windowId: string): WindowFrame | undefined {
  for (const desk of state.desks) {
    const found = desk.windows.find(candidate => candidate.id === windowId)
    if (found) return found
  }
  return undefined
}

export function toggleWindowFloat(state: ShellState, windowId: string): ShellState {
  const frame = findWindowFrame(state, windowId)
  return frame?.float ? tileWindow(state, windowId) : floatWindow(state, windowId)
}

/** Expand one frame without changing the tile tree restored by the same control (0 Desk structuredClone calls). */
export function toggleWindowMaximized(state: ShellState, windowId: string): ShellState {
  const index = state.desks.findIndex(candidate => candidate.id === state.activeDeskId)
  if (index === -1) throw new Error(`Shell state has no Desk ${state.activeDeskId}`)
  const current = state.desks[index]!
  const existing = current.windows.find(candidate => candidate.id === windowId)
  if (!existing || existing.minimized || !isFrameVisibleOnDesk(current, existing)) return state
  const maximized = !existing.maximized
  let windows: WindowFrame[] | null = null
  for (let i = 0; i < current.windows.length; i++) {
    const candidate = current.windows[i]!
    if (!isFrameVisibleOnDesk(current, candidate)) continue
    const nextMax = candidate.id === windowId && maximized
    if (Boolean(candidate.maximized) !== nextMax) {
      if (!windows) windows = [...current.windows]
      windows[i] = { ...candidate, maximized: nextMax }
    }
  }
  const desk: Desk = { ...current, focusedWindowId: windowId, ...(windows ? { windows } : {}) }
  clearUnfocusedMaximized(desk)
  const desks = [...state.desks] as [Desk, ...Desk[]]
  desks[index] = desk
  return { ...state, desks }
}

/** Moves or resizes a floating window; a tiled window keeps its tile (0 Desk structuredClone calls). */
export function setFloatRect(state: ShellState, windowId: string, rect: UnitRect): ShellState {
  const index = state.desks.findIndex(candidate => candidate.id === state.activeDeskId)
  if (index === -1) throw new Error(`Shell state has no Desk ${state.activeDeskId}`)
  const current = state.desks[index]!
  const frameIndex = current.windows.findIndex(candidate => candidate.id === windowId)
  const existing = frameIndex === -1 ? undefined : current.windows[frameIndex]
  if (!existing?.float) return state
  const windows = [...current.windows]
  windows[frameIndex] = { ...existing, float: clampFloatRect(rect) }
  const desk: Desk = { ...current, windows }
  clearUnfocusedMaximized(desk)
  const desks = [...state.desks] as [Desk, ...Desk[]]
  desks[index] = desk
  return { ...state, desks }
}

export function nudgeFloatingWindow(state: ShellState, windowId: string, change: Partial<UnitRect>): ShellState {
  const rect = findWindowFrame(state, windowId)?.float
  if (!rect) return state
  return setFloatRect(state, windowId, { x: rect.x + (change.x ?? 0), y: rect.y + (change.y ?? 0), w: rect.w + (change.w ?? 0), h: rect.h + (change.h ?? 0) })
}

export function minimizeWindow(state: ShellState, windowId: string): ShellState {
  const existing = activeDeskFrame(state, windowId)
  if (!existing || existing.minimized) return state
  const index = state.desks.findIndex(candidate => candidate.id === state.activeDeskId)
  const current = state.desks[index]!
  const windows = current.windows.map(frame => frame.id === windowId ? { ...frame, minimized: true } : frame)
  const desk: Desk = { ...current, windows }
  reconcile(desk)
  if (desk.focusedWindowId === windowId) {
    const next = mostRecentlyFocused(visibleDeskWindows(desk).filter(other => !other.minimized))
    desk.focusedWindowId = null
    if (next) focusDeskWindowImmutably(desk, next.id)
  }
  clearUnfocusedMaximized(desk)
  const desks = [...state.desks] as [Desk, ...Desk[]]
  desks[index] = desk
  return { ...state, desks }
}

/** Brings a window back from minimized, if it was, and focuses it with structural sharing (0 Desk structuredClone calls). */
export function revealWindow(state: ShellState, windowId: string): ShellState {
  const existing = activeDeskFrame(state, windowId)
  if (!existing) return state
  const currentDesk = activeDesk(state)
  if (!("minimized" in existing) && desktopTilesReconciled(currentDesk, excludedFromTiles(currentDesk))) {
    return focusWindow(state, existing.id)
  }
  const index = state.desks.findIndex(candidate => candidate.id === state.activeDeskId)
  const current = state.desks[index]!
  const tabId = activeTabForFrame(existing).id
  const windows = current.windows.map(frame => {
    if (frame.id !== windowId) return frame
    const { minimized: _, ...rest } = frame
    return rest
  })
  const desk: Desk = { ...current, windows }
  reconcile(desk)
  const survivor = desk.windows.find(frame => frame.id === windowId) ?? desk.windows.find(frame => tabsForFrame(frame).some(tab => tab.id === tabId))
  if (survivor) focusDeskWindowImmutably(desk, survivor.id)
  clearUnfocusedMaximized(desk)
  const desks = [...state.desks] as [Desk, ...Desk[]]
  desks[index] = desk
  return { ...state, desks }
}

/** Of the windows, the one the Desk focused last: the window model's focus order is each frame's z. */
export function mostRecentlyFocused<T extends WindowFrame>(frames: readonly T[]): T | undefined {
  return frames.reduce<T | undefined>((latest, frame) => !latest || (frame.z ?? 0) > (latest.z ?? 0) ? frame : latest, undefined)
}

/** The active Desk's most recently focused window that has a tab matching, with that tab; a Room open twice answers with the window the person used last. */
export function latestWindowTab(state: ShellState, matches: (tab: WindowTab) => boolean): { readonly frame: WindowFrame; readonly tab: WindowTab } | null {
  const frame = mostRecentlyFocused(visibleDeskWindows(activeDesk(state)).filter(candidate => tabsForFrame(candidate).some(matches)))
  const tab = frame && tabsForFrame(frame).find(matches)
  return frame && tab ? { frame, tab } : null
}

/** Shows a tab: its window comes out of minimized, forward and focused, with the tab selected. */
export function bringTabForward(state: ShellState, windowId: string, tabId: string): ShellState {
  const desk = activeDesk(state)
  const existing = desk.windows.find(candidate => candidate.id === windowId)
  if (!existing) return state
  if (!("minimized" in existing) && desktopTilesReconciled(desk, excludedFromTiles(desk))) {
    return existing.tabs?.some(tab => tab.id === tabId)
      ? selectWindowTab(state, windowId, tabId)
      : focusWindow(state, windowId)
  }
  return revealWindow(selectWindowTab(state, windowId, tabId), windowId)
}

/** Opens a Room's window, or brings forward the one the active Desk used last for that Room, on the tab's agent when it names one. */
export function openOrRevealRoomWindow(state: ShellState, tab: WindowTab): ShellState {
  const shown = shownRoomTab(state, tab)
  if (!shown) return openWindow(state, tab)
  const revealed = bringTabForward(state, shown.frame.id, shown.tab.id)
  const onAgent = typeof tab.agentId === "string" ? showRoomAgent(revealed, shown.frame.id, shown.tab.id, tab.agentId) : revealed
  // A conversation line to reveal (a search hit) rides on the Room tab until its window has shown it.
  return tab.revealHit === undefined
    ? onAgent
    : updateActiveDeskTab(onAgent, shown.frame.id, shown.tab.id, candidate => ({ ...candidate, revealHit: structuredClone(tab.revealHit) }))
}

/** The window tab of the active Desk that shows the same Room as `tab`, the one focused last. */
export function shownRoomTab(state: ShellState, tab: WindowTab): { readonly frame: WindowFrame; readonly tab: WindowTab } | null {
  return latestWindowTab(state, candidate => candidate.kind === "room" && candidate.kernel === tab.kernel && candidate.roomId === tab.roomId)
}

export function focusAdjacentWindow(state: ShellState, direction: -1 | 1): ShellState {
  const desk = activeDesk(state)
  const order = visibleWindowOrder(desk).map(id => ({ id }))
  const next = adjacentOrderedId(order, desk.focusedWindowId, direction)
  return next ? focusWindow(state, next) : state
}

export function selectAdjacentWindowTab(state: ShellState, direction: -1 | 1): ShellState {
  const index = state.desks.findIndex(candidate => candidate.id === state.activeDeskId)
  if (index === -1) throw new Error(`Shell state has no Desk ${state.activeDeskId}`)
  const current = state.desks[index]!
  const frameIndex = current.windows.findIndex(candidate => candidate.id === current.focusedWindowId)
  const existing = frameIndex === -1 ? undefined : current.windows[frameIndex]
  if (!existing?.tabs || existing.tabs.length < 2) return state
  const next = adjacentOrderedId(existing.tabs, existing.activeTabId, direction)
  if (!next || next === existing.activeTabId) return state
  const windows = [...current.windows]
  windows[frameIndex] = { ...existing, activeTabId: next }
  const desk: Desk = { ...current, windows }
  clearUnfocusedMaximized(desk)
  const desks = [...state.desks] as [Desk, ...Desk[]]
  desks[index] = desk
  return { ...state, desks }
}

/** Closing the only tab closes the window (0 Desk structuredClone calls). */
export function closeWindowTab(state: ShellState, windowId: string, tabId: string): ShellState {
  const index = state.desks.findIndex(candidate => candidate.id === state.activeDeskId)
  if (index === -1) throw new Error(`Shell state has no Desk ${state.activeDeskId}`)
  const current = state.desks[index]!
  const frameIndex = current.windows.findIndex(candidate => candidate.id === windowId)
  const frame = frameIndex === -1 ? undefined : current.windows[frameIndex]
  if (!frame || !tabsForFrame(frame).some(tab => tab.id === tabId)) return state
  if (!frame.tabs || frame.tabs.length === 1) return closeWindow(state, windowId)
  const tabIndex = frame.tabs.findIndex(tab => tab.id === tabId)
  const tabs = frame.tabs.filter((_, i) => i !== tabIndex)
  const nextActiveTabId = frame.activeTabId === tabId ? tabs[Math.min(tabIndex, tabs.length - 1)]!.id : frame.activeTabId
  const windows = [...current.windows]
  windows[frameIndex] = { ...frame, tabs, activeTabId: nextActiveTabId }
  const desk: Desk = { ...current, windows }
  clearUnfocusedMaximized(desk)
  const desks = [...state.desks] as [Desk, ...Desk[]]
  desks[index] = desk
  return { ...state, desks }
}

/** Closes the tabs `closes` names on every Desk; the Desk in view stays in view. */
function closeTabs(state: ShellState, closes: (tab: WindowTab) => boolean): ShellState {
  let next = state
  for (const desk of state.desks) {
    const shown = desk.windows.flatMap(frame => tabsForFrame(frame).filter(closes).map(tab => [frame.id, tab.id] as const))
    if (shown.length === 0) continue
    let onDesk = switchDesk(next, desk.id)
    for (const [windowId, tabId] of shown) onDesk = closeWindowTab(onDesk, windowId, tabId)
    next = { ...onDesk, activeDeskId: next.activeDeskId }
  }
  return next
}

/** Closes every tab that shows the Room (or one of its workflows) on every Desk, for a Room the kernel no longer has. */
export function closeRoomWindows(state: ShellState, kernelId: string, roomId: string): ShellState {
  return closeTabs(state, tab => (tab.kind === "room" || tab.kind === "workflow") && tab.kernel === kernelId && tab.roomId === roomId)
}

/** Closes every tab of a machine other than this one and shows this one on every Desk, for a page that no longer reaches the others. */
export function closeOtherMachineWindows(state: ShellState, kernelId: string): ShellState {
  const own = state.desks.some(desk => desk.activeMachineId && desk.activeMachineId !== kernelId) ? switchShellMachine(state, kernelId) : state
  const closed = closeTabs(own, tab => typeof tab.kernel === "string" && tab.kernel !== "" && tab.kernel !== kernelId)
  if (!closed.desks.some(desk => desk.machineLayouts)) return closed
  return { ...closed, desks: closed.desks.map(({ machineLayouts: _, ...desk }) => desk) as [Desk, ...Desk[]] }
}

/**
 * Moves a window tab into another window of the Desk, before `beforeTabId` or last. The source window closes when it
 * was its last tab. Within one window it only reorders the strip.
 */
export function moveWindowTab(state: ShellState, sourceWindowId: string, tabId: string, targetWindowId: string, beforeTabId: string | null = null): ShellState {
  if (sourceWindowId === targetWindowId) {
    const frame = activeDeskFrame(state, sourceWindowId)
    const order = frame ? tabsForFrame(frame).map(tab => tab.id) : []
    const rest = order.filter(id => id !== tabId)
    const at = beforeTabId === null ? -1 : rest.indexOf(beforeTabId)
    const place = at < 0 ? rest.length : at
    if (!order.includes(tabId) || [...rest.slice(0, place), tabId, ...rest.slice(place)].join() === order.join()) return state
  }
  const index = state.desks.findIndex(candidate => candidate.id === state.activeDeskId)
  if (index === -1) throw new Error(`Shell state has no Desk ${state.activeDeskId}`)
  const current = state.desks[index]!
  const windows = current.windows.map(frame =>
    frame.id === sourceWindowId || frame.id === targetWindowId
      ? { ...frame, ...(frame.tabs ? { tabs: [...frame.tabs] } : {}) }
      : frame,
  )
  const moved = moveTab(windows, sourceWindowId, tabId, targetWindowId, beforeTabId)
  const desk: Desk = { ...current }
  if (!moved) {
    clearUnfocusedMaximized(desk)
    if (desk.windows === current.windows) return state
  } else {
    desk.windows = moved.windows
    delete moved.target.minimized
    reconcileAndFocus(desk, targetWindowId, tabId)
  }
  const desks = [...state.desks] as [Desk, ...Desk[]]
  desks[index] = desk
  return { ...state, desks }
}

/** The keyboard way to move the focused window's active tab: into the next or previous window. */
export function moveActiveTabToAdjacentWindow(state: ShellState, direction: -1 | 1): ShellState {
  const desk = state.desks.find(candidate => candidate.id === state.activeDeskId)
  const source = desk?.windows.find(frame => frame.id === desk.focusedWindowId)
  if (!desk || !source) return state
  const targetId = adjacentOrderedId(visibleWindowOrder(desk).map(id => ({ id })), source.id, direction)
  if (!targetId || targetId === source.id) return state
  const tabId = tabsForFrame(source).find(tab => tab.id === source.activeTabId)?.id ?? tabsForFrame(source)[0]!.id
  return moveWindowTab(state, source.id, tabId, targetId)
}

/**
 * Splits a tab out of a window into a window of its own, tiled; `besideWindowId` puts that tile next to another
 * window's (a window's only tab then moves its tile there). A window's only tab stays where it is otherwise.
 */
export function detachWindowTab(state: ShellState, windowId: string, tabId: string, besideWindowId: string | null = null): ShellState {
  const frame = activeDeskFrame(state, windowId)
  if (!frame || !tabsForFrame(frame).some(tab => tab.id === tabId)) return state
  if (besideWindowId === windowId || (besideWindowId !== null && !activeDeskFrame(state, besideWindowId))) return state
  const index = state.desks.findIndex(candidate => candidate.id === state.activeDeskId)
  if (index === -1) throw new Error(`Shell state has no Desk ${state.activeDeskId}`)
  const current = state.desks[index]!
  if (!frame.tabs || frame.tabs.length < 2) {
    if (besideWindowId === null) return state
    const desk: Desk = { ...current }
    reconcile(desk)
    placeDetachedTile(desk, windowId, besideWindowId)
    reconcileAndFocus(desk, windowId, tabId)
    const desks = [...state.desks] as [Desk, ...Desk[]]
    desks[index] = desk
    return { ...state, desks }
  }
  const windows = current.windows.map(candidate =>
    candidate.id === windowId && candidate.tabs
      ? { ...candidate, tabs: candidate.tabs.map(tab => tab.id === tabId ? { ...tab } : tab) }
      : candidate,
  )
  const detached = detachTab(windows, windowId, tabId, {})
  const desk: Desk = { ...current }
  if (!detached) {
    clearUnfocusedMaximized(desk)
    if (desk.windows === current.windows) return state
  } else {
    desk.windows = detached.windows
    if (besideWindowId !== null) placeDetachedTile(desk, detached.detached.id, besideWindowId)
    reconcileAndFocus(desk, detached.detached.id, tabId)
  }
  const desks = [...state.desks] as [Desk, ...Desk[]]
  desks[index] = desk
  return { ...state, desks }
}

export function resizeSplit(state: ShellState, splitPath: string, ratio: number): ShellState {
  const index = state.desks.findIndex(candidate => candidate.id === state.activeDeskId)
  if (index === -1) throw new Error(`Shell state has no Desk ${state.activeDeskId}`)
  const current = state.desks[index]!
  const desk: Desk = { ...current }
  const nextRatio = resizeDesktopSplit(desk, splitPath, ratio)
  if (nextRatio === null && desk.tiling === current.tiling) {
    // Still match updatedActiveDesk maximization cleanup if needed, without Desk structuredClone.
    clearUnfocusedMaximized(desk)
    if (desk.windows === current.windows) return state
  } else {
    clearUnfocusedMaximized(desk)
  }
  const desks = [...state.desks] as [Desk, ...Desk[]]
  desks[index] = desk
  return { ...state, desks }
}

export function swapWindows(state: ShellState, firstId: string, secondId: string): ShellState {
  const index = state.desks.findIndex(candidate => candidate.id === state.activeDeskId)
  if (index === -1) throw new Error(`Shell state has no Desk ${state.activeDeskId}`)
  const current = state.desks[index]!
  const tiled = new Set(tileLeaves(current.tiling).map(leaf => leaf.id))
  if (!tiled.has(firstId) || !tiled.has(secondId)) return state
  const desk: Desk = { ...current }
  swapDesktopTiles(desk, firstId, secondId)
  clearUnfocusedMaximized(desk)
  const desks = [...state.desks] as [Desk, ...Desk[]]
  desks[index] = desk
  return { ...state, desks }
}

/** The keyboard way to move a tiled window: it trades places with the next or previous tile. */
export function moveWindowInTiling(state: ShellState, direction: -1 | 1): ShellState {
  const desk = state.desks.find(candidate => candidate.id === state.activeDeskId)
  if (!desk?.focusedWindowId) return state
  const order = tileLeaves(desk.tiling).map(leaf => ({ id: leaf.id }))
  const other = adjacentOrderedId(order, desk.focusedWindowId, direction)
  return other && other !== desk.focusedWindowId ? swapWindows(state, desk.focusedWindowId, other) : state
}

function activeDeskFrame(state: ShellState, windowId: string): WindowFrame | undefined {
  return state.desks.find(desk => desk.id === state.activeDeskId)?.windows.find(frame => frame.id === windowId)
}

export interface PlacedWindow {
  readonly id: string
  readonly rect: TileRect
  readonly z: number
}

export interface DesktopLayout {
  readonly tiles: readonly PlacedWindow[]
  readonly floats: readonly PlacedWindow[]
  readonly splits: readonly TileSplit[]
}

/**
 * Where the windows of a Desk go. A compact screen shows one window at a time,
 * the focused one, whole; the others stay on the Desk and one switch away.
 */
export function desktopLayout(desk: Desk, { compact }: { readonly compact: boolean }): DesktopLayout {
  const visible = visibleDeskWindows(desk)
  const maximized = visible.find(frame => frame.id === desk.focusedWindowId && frame.maximized && !frame.minimized)
  if (compact || maximized) {
    const shown = visible.filter(frame => !frame.minimized)
    const frame = maximized ?? shown.find(candidate => candidate.id === desk.focusedWindowId) ?? mostRecentlyFocused(shown)
    return { tiles: frame ? [{ id: frame.id, rect: { x: 0, y: 0, w: 1, h: 1 }, z: 0 }] : [], floats: [], splits: [] }
  }
  const frames = new Map(visible.map(frame => [frame.id, frame]))
  const tiles = tileLeaves(desk.tiling).flatMap(leaf => (frames.has(leaf.id) ? [{ id: leaf.id, rect: { x: leaf.x, y: leaf.y, w: leaf.w, h: leaf.h }, z: 0 }] : []))
  const floats = visible.flatMap(frame => (frame.float && !frame.minimized ? [{ id: frame.id, rect: frame.float, z: frame.z ?? 0 }] : []))
  return { tiles, floats: floats.sort((a, b) => a.z - b.z), splits: tileSplits(desk.tiling) }
}
