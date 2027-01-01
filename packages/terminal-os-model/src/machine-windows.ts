// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Option B (row 1026): machine windows belong to one machine and are put away (not closed)
// on top-bar chip switches, then restored with their exact layout on return.
// Shared windows (Rooms, Workflows, Projects, Notification center, Machines, Settings) stay on screen.

import { desktopTilesReconciled, reconcileDesktopTiles, type TileNode } from "./desktop-tiling.js"
import type { Desk, ShellState } from "./shell-state.js"
import { floatingWindowIds, tabsForFrame, type WindowFrame, type WindowTab } from "./window-tabs.js"

const MACHINE_FEATURES = new Set(["files", "terminal", "browser", "vault", "extensions", "skills"])

export interface MachineDeskLayout {
  tiling: TileNode | null
  focusedWindowId: string | null
  frameActiveTabs?: Record<string, string>
}

export function isMachineWindowTab(tab: WindowTab): boolean {
  if (tab.kind === "app-view" || tab.kind === "environment") return true
  const id = tab.kind === "feature" && typeof tab.feature === "object" && tab.feature !== null ? (tab.feature as { id?: unknown }).id : null
  return typeof id === "string" && MACHINE_FEATURES.has(id)
}

export const tabMachineOwner = (tab: WindowTab): string | null =>
  isMachineWindowTab(tab) && typeof tab.kernel === "string" && tab.kernel !== "" ? tab.kernel : null

export const isTabPutAway = (tab: WindowTab, active: string | null | undefined): boolean => {
  const owner = active ? tabMachineOwner(tab) : null
  return owner !== null && owner !== active
}

export const visibleTabsForFrame = (frame: WindowFrame, active: string | null | undefined): WindowTab[] => {
  const tabs = tabsForFrame(frame)
  if (!active) return tabs
  const visible: WindowTab[] = []
  for (let i = 0; i < tabs.length; i += 1) {
    const tab = tabs[i]!
    if (!isTabPutAway(tab, active)) visible.push(tab)
  }
  return visible
}

export function frameMachineOwner(frame: WindowFrame): string | null {
  const tabs = tabsForFrame(frame)
  let owner: string | null = null
  for (let i = 0; i < tabs.length; i += 1) {
    const tab = tabs[i]!
    if (!isMachineWindowTab(tab)) return null
    if (owner === null) owner = tabMachineOwner(tab)
  }
  return owner
}

export const isFramePutAway = (frame: WindowFrame, active: string | null | undefined): boolean => {
  if (!active) return false
  const tabs = tabsForFrame(frame)
  for (let i = 0; i < tabs.length; i += 1) {
    if (!isTabPutAway(tabs[i]!, active)) return false
  }
  return true
}

export const isFrameVisibleOnDesk = (desk: Pick<Desk, "activeMachineId">, frame: WindowFrame): boolean =>
  !isFramePutAway(frame, desk.activeMachineId)

export const visibleDeskWindows = (desk: Pick<Desk, "windows" | "activeMachineId">): WindowFrame[] => {
  if (!desk.activeMachineId) return [...desk.windows]
  const visible: WindowFrame[] = []
  for (let i = 0; i < desk.windows.length; i += 1) {
    const frame = desk.windows[i]!
    if (isFrameVisibleOnDesk(desk, frame)) visible.push(frame)
  }
  return visible
}

export function excludedFromTiles(desk: Pick<Desk, "windows" | "activeMachineId">): Set<string> {
  const ids = floatingWindowIds(desk.windows)
  for (const frame of desk.windows) if (isFramePutAway(frame, desk.activeMachineId)) ids.add(frame.id)
  return ids
}

function cloneTileTree(node: TileNode | null | undefined): TileNode | null {
  if (!node) return null
  return "id" in node
    ? { id: node.id }
    : {
        axis: node.axis,
        ...(node.ratio !== undefined ? { ratio: node.ratio } : {}),
        first: cloneTileTree(node.first)!,
        second: cloneTileTree(node.second)!,
      }
}

function stampUnownedMachineTabs(frame: WindowFrame, owner: string): WindowFrame {
  if (frame.tabs) {
    let tabs: WindowTab[] | null = null
    for (let i = 0; i < frame.tabs.length; i += 1) {
      const tab = frame.tabs[i]!
      if (isMachineWindowTab(tab) && !tabMachineOwner(tab)) {
        if (!tabs) tabs = [...frame.tabs]
        tabs[i] = { ...tab, kernel: owner }
      }
    }
    return tabs ? { ...frame, tabs } : frame
  }
  return isMachineWindowTab(frame) && !tabMachineOwner(frame) ? { ...frame, kernel: owner } : frame
}

const isUnboundSettings = (tab: WindowTab): boolean =>
  !tab.kernel && tab.kind === "feature" && typeof tab.feature === "object" && tab.feature !== null && (tab.feature as { id?: unknown }).id === "settings"

/** Settings stays on screen for every machine, but shows the one it was opened for: pressed before a machine was known, it takes the first one shown. */
export function bindSettingsMachine(state: ShellState, machineId: string): ShellState {
  if (!state.desks.some(desk => desk.windows.some(frame => tabsForFrame(frame).some(isUnboundSettings)))) return state
  const bind = <T extends WindowTab>(tab: T): T => isUnboundSettings(tab) ? { ...tab, kernel: machineId } : tab
  return {
    ...state,
    desks: state.desks.map(desk => desk.windows.some(frame => tabsForFrame(frame).some(isUnboundSettings))
      ? { ...desk, windows: desk.windows.map(frame => frame.tabs ? { ...frame, tabs: frame.tabs.map(bind) } : bind(frame)) }
      : desk) as [Desk, ...Desk[]],
  }
}

export function switchShellMachine(state: ShellState, machineId: string | null): ShellState {
  if (!machineId) return state
  const unowned = (desk: Desk) => desk.windows.some(f => tabsForFrame(f).some(t => isMachineWindowTab(t) && !tabMachineOwner(t)))
  if (state.desks.every(d => d.activeMachineId === machineId && !unowned(d))) return state
  const desks = state.desks.map(desk => {
    if (desk.activeMachineId === machineId && !unowned(desk)) return desk
    const prev = desk.activeMachineId ?? null
    const owner = prev ?? machineId
    let windows = desk.windows
    let windowsCloned = false
    const setFrame = (index: number, nextFrame: WindowFrame) => {
      if (!windowsCloned) {
        windows = [...windows]
        windowsCloned = true
      }
      windows[index] = nextFrame
    }
    for (let i = 0; i < windows.length; i += 1) {
      const stamped = stampUnownedMachineTabs(windows[i]!, owner)
      if (stamped !== windows[i]) setFrame(i, stamped)
    }
    let machineLayouts = desk.machineLayouts
    if (prev !== null && prev !== machineId) {
      const frameActiveTabs: Record<string, string> = {}
      for (const f of windows) if (f.tabs && f.tabs.length > 1 && f.activeTabId) frameActiveTabs[f.id] = f.activeTabId
      machineLayouts = {
        ...desk.machineLayouts,
        [prev]: {
          tiling: cloneTileTree(desk.tiling),
          focusedWindowId: desk.focusedWindowId,
          ...(Object.keys(frameActiveTabs).length ? { frameActiveTabs } : {}),
        },
      }
    }
    const saved = machineLayouts?.[machineId]
    for (let i = 0; i < windows.length; i += 1) {
      const f = windows[i]!
      if (!f.tabs || f.tabs.length <= 1) continue
      const shown = visibleTabsForFrame(f, machineId)
      if (!shown.length) continue
      const savedActive = saved?.frameActiveTabs?.[f.id]
      let nextActiveTabId = f.activeTabId
      if (savedActive && shown.some(t => t.id === savedActive)) nextActiveTabId = savedActive
      else if (!shown.some(t => t.id === f.activeTabId)) {
        const arranged = f.tabArrangement?.slots.includes(f.activeTabId ?? "") ? shown.find(t => f.tabArrangement!.slots.includes(t.id)) : undefined
        nextActiveTabId = arranged?.id ?? shown[0]!.id
      }
      if (nextActiveTabId !== f.activeTabId) setFrame(i, { ...f, activeTabId: nextActiveTabId })
    }
    const nextDesk: Desk = {
      ...desk,
      activeMachineId: machineId,
      windows,
      ...(machineLayouts !== undefined ? { machineLayouts } : {}),
      ...(saved ? { tiling: cloneTileTree(saved.tiling) } : {}),
    }
    const excluded = excludedFromTiles(nextDesk)
    if (!desktopTilesReconciled(nextDesk, excluded)) {
      reconcileDesktopTiles(nextDesk, excluded)
      windows = nextDesk.windows
      windowsCloned = windows !== desk.windows
    }
    const visible = visibleDeskWindows(nextDesk)
    const focusable = visible.filter(f => !f.minimized)
    const ok = (id: string | null | undefined): id is string => typeof id === "string" && focusable.some(f => f.id === id)
    if (ok(saved?.focusedWindowId)) nextDesk.focusedWindowId = saved.focusedWindowId
    else if (!ok(nextDesk.focusedWindowId)) nextDesk.focusedWindowId = [...focusable].sort((a, b) => (b.z ?? 0) - (a.z ?? 0))[0]?.id ?? null
    for (let i = 0; i < windows.length; i += 1) {
      const f = windows[i]!
      if (f.maximized && !f.minimized && f.id !== nextDesk.focusedWindowId && isFrameVisibleOnDesk(nextDesk, f)) {
        setFrame(i, { ...f, maximized: false })
      }
    }
    nextDesk.windows = windows
    return nextDesk
  }) as [Desk, ...Desk[]]
  return { ...state, desks }
}
