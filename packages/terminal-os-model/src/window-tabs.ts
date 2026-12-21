// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A window frame holds window tabs; a frame with no `tabs` is a standalone tab.
// Window tabs are client concepts: they may mix kernels, and browser tabs are
// the content of a Browser program window, never window tabs. Content fields
// beyond `id` are opaque to the model.

/** A saved side-by-side layout: `left` rows then `right` rows of slots, each holding a tab id or nothing. */
export interface TabArrangement {
  preset: string
  left: number
  right: number
  slots: (string | null)[]
}

export interface FrameGeometry {
  x?: number
  y?: number
  w?: number
  h?: number
  z?: number
  minimized?: boolean
  maximized?: boolean
  restoreRect?: unknown
  /** The tabs the window shows side by side (see tab-arrangement.ts). */
  tabArrangement?: TabArrangement
  headerAutoHide?: boolean
}

export interface WindowTab {
  id: string
  [content: string]: unknown
}

/** A rectangle as fractions of the Desktop, so it survives any viewport size. */
export interface UnitRect {
  x: number
  y: number
  w: number
  h: number
}

export interface WindowFrame extends WindowTab, FrameGeometry {
  tabs?: WindowTab[]
  activeTabId?: string
  /** Present when the window floats above the tiles instead of taking a tile. */
  float?: UnitRect
}

/** Floating windows hold no tile. */
export function floatingWindowIds(windows: readonly WindowFrame[]): Set<string> {
  const ids = new Set<string>()
  for (let i = 0; i < windows.length; i += 1) {
    const frame = windows[i]!
    if (frame.float !== undefined) ids.add(frame.id)
  }
  return ids
}

export interface WindowsChange {
  windows: WindowFrame[]
  target: WindowFrame
}

export interface DetachedWindow {
  windows: WindowFrame[]
  detached: WindowFrame
}

const frameOnlyKeys = new Set(["float", "tabs", "activeTabId", "x", "y", "w", "h", "z", "minimized", "maximized", "restoreRect", "tabArrangement", "headerAutoHide"])

export const tabsForFrame = (frame: WindowFrame): WindowTab[] => frame.tabs ?? [frame]

export const activeTabForFrame = (frame: WindowFrame): WindowTab => {
  const tabs = frame.tabs
  if (!tabs) return frame
  const activeId = frame.activeTabId
  for (let i = 0; i < tabs.length; i += 1) {
    const tab = tabs[i]!
    if (tab.id === activeId) return tab
  }
  return tabs[0] ?? frame
}

export function standaloneTabForFrame(frame: WindowFrame): WindowTab {
  const tab: Record<string, unknown> = {}
  for (const key in frame) {
    if (Object.hasOwn(frame, key) && !frameOnlyKeys.has(key)) tab[key] = frame[key]
  }
  return tab as WindowTab
}

export function ensureTabsForFrame(frame: WindowFrame): WindowTab[] {
  if (!frame.tabs) {
    const tab = standaloneTabForFrame(frame)
    frame.tabs = [tab]
    frame.activeTabId = tab.id
  }
  return frame.tabs
}

function unusedFrameId(windows: readonly WindowFrame[], tabId: string): string {
  const reserved = new Set<string>()
  for (let i = 0; i < windows.length; i += 1) {
    const frame = windows[i]!
    reserved.add(frame.id)
    if (frame.tabs) {
      for (let j = 0; j < frame.tabs.length; j += 1) reserved.add(frame.tabs[j]!.id)
    }
  }
  const base = `frame-${tabId}`
  let id = base
  for (let suffix = 2; reserved.has(id); suffix++) id = `${base}-${suffix}`
  return id
}

// Older builds could detach the original tab with the ID of its surviving frame.
// Keep tab identities and contents intact; only disambiguate the window container.
export function repairWindowFrameIds(desks: readonly { windows: WindowFrame[] }[]): void {
  const windows = desks.flatMap(desk => desk.windows)
  const seen = new Set<string>()
  for (const frame of windows) {
    if (seen.has(frame.id)) {
      const originalId = frame.id
      ensureTabsForFrame(frame)
      frame.id = unusedFrameId(windows, originalId)
    }
    seen.add(frame.id)
  }
}

export function mergeFrames(windows: WindowFrame[], sourceFrameId: string, targetFrameId: string): WindowsChange | null {
  if (sourceFrameId === targetFrameId) return null
  const source = windows.find(frame => frame.id === sourceFrameId)
  const target = windows.find(frame => frame.id === targetFrameId)
  if (!source || !target) return null
  const sourceTabs = source.tabs ? [...source.tabs] : [standaloneTabForFrame(source)]
  const activeTabId = activeTabForFrame(source).id || sourceTabs[0]?.id
  ensureTabsForFrame(target).push(...sourceTabs)
  target.activeTabId = activeTabId || target.activeTabId
  return { windows: windows.filter(frame => frame.id !== sourceFrameId), target }
}

export function moveTab(windows: WindowFrame[], sourceFrameId: string, tabId: string, targetFrameId: string, beforeTabId: string | null = null): WindowsChange | null {
  const source = windows.find(frame => frame.id === sourceFrameId)
  const target = windows.find(frame => frame.id === targetFrameId)
  if (!source || !target) return null

  if (source === target) {
    if (!source.tabs) return { windows, target: source }
    const sourceIndex = source.tabs.findIndex(tab => tab.id === tabId)
    if (sourceIndex < 0) return null
    const [tab] = source.tabs.splice(sourceIndex, 1) as [WindowTab]
    const targetIndex = beforeTabId ? source.tabs.findIndex(item => item.id === beforeTabId) : source.tabs.length
    source.tabs.splice(targetIndex < 0 ? source.tabs.length : targetIndex, 0, tab)
    source.activeTabId = tab.id
    return { windows, target: source }
  }

  const sourceIndex = tabsForFrame(source).findIndex(tab => tab.id === tabId)
  if (sourceIndex < 0) return null
  const tab = source.tabs ? source.tabs[sourceIndex]! : standaloneTabForFrame(source)
  let nextWindows = windows
  if (source.tabs) {
    source.tabs.splice(sourceIndex, 1)
    if (!source.tabs.length) nextWindows = nextWindows.filter(frame => frame.id !== source.id)
    else if (source.activeTabId === tabId) source.activeTabId = source.tabs[Math.min(sourceIndex, source.tabs.length - 1)]!.id
  } else {
    nextWindows = nextWindows.filter(frame => frame.id !== source.id)
  }

  const targetTabs = ensureTabsForFrame(target)
  const targetIndex = beforeTabId ? targetTabs.findIndex(item => item.id === beforeTabId) : targetTabs.length
  targetTabs.splice(targetIndex < 0 ? targetTabs.length : targetIndex, 0, tab)
  target.activeTabId = tab.id
  return { windows: nextWindows, target }
}

export function detachTab(windows: WindowFrame[], sourceFrameId: string, tabId: string, geometry: FrameGeometry): DetachedWindow | null {
  const source = windows.find(frame => frame.id === sourceFrameId)
  if (!source) return null
  if (!source.tabs) {
    Object.assign(source, geometry)
    return { windows, detached: source }
  }

  const tabIndex = source.tabs.findIndex(tab => tab.id === tabId)
  if (tabIndex < 0) return null
  const [tab] = source.tabs.splice(tabIndex, 1) as [WindowTab]
  let nextWindows = windows
  if (!source.tabs.length) nextWindows = nextWindows.filter(frame => frame.id !== source.id)
  else if (source.activeTabId === tabId) source.activeTabId = source.tabs[Math.min(tabIndex, source.tabs.length - 1)]!.id

  const detached: WindowFrame = nextWindows.some(frame => frame.id === tab.id)
    ? { id: unusedFrameId(nextWindows, tab.id), tabs: [tab], activeTabId: tab.id, ...geometry }
    : Object.assign(tab, geometry)
  delete tab.tabs
  delete tab.activeTabId
  delete tab.restoreRect
  nextWindows.push(detached)
  return { windows: nextWindows, detached }
}
