// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A Room window shows one permanent main view and secondary views grouped into
// tab groups. The window record is client state; kernel content is keyed by id.

export interface ViewGroup {
  ids: string[]
  active?: string
}

export interface RoomWindow {
  kind?: string
  panelSection?: string
  secondaryViewGroups?: ViewGroup[]
  secondaryFocusedView?: string
  secondaryViewsFullScreen?: boolean
  /** Relative sizes of the layout's panes, by pane key; a missing key is 1. */
  viewSplitSizes?: Record<string, number>
}

export interface DropOptions {
  wholeGroup?: boolean
  split?: boolean
}

export type DropIntent = { type: "split" | "bundle"; tile: number }

// The main view is permanent. Only secondary views participate in tab groups.
export const mainRoomView = (win: RoomWindow): string => (win.kind === "workflow" ? "workflow" : "agents")
export const viewGroup = (win: RoomWindow, id: string | undefined): ViewGroup | undefined => win.secondaryViewGroups?.find(group => id !== undefined && group.ids.includes(id))

export function roomViewLayout(win: RoomWindow, views: readonly { id: string }[]): ViewGroup[] | null {
  const main = mainRoomView(win)
  const available = new Set<string>()
  for (const view of views) available.add(view.id)
  const existing = win.secondaryViewGroups ?? []
  const seen = new Set([main])
  const groups: ViewGroup[] = []
  let panelGroup: ViewGroup | undefined
  let focusedGroup: ViewGroup | undefined
  const panelTarget = win.panelSection !== undefined && available.has(win.panelSection) ? win.panelSection : main
  const focusedTarget = win.secondaryFocusedView
  for (const group of existing) {
    const ids: string[] = []
    let activeValid = false
    let hasPanel = false
    let hasFocused = false
    for (const id of group.ids) {
      if (seen.has(id) || !available.has(id)) continue
      seen.add(id)
      ids.push(id)
      if (id === group.active) activeValid = true
      if (id === panelTarget) hasPanel = true
      if (id === focusedTarget) hasFocused = true
    }
    if (!ids.length) continue
    const next: ViewGroup = { ids, active: activeValid ? group.active : ids[0] }
    groups.push(next)
    if (hasPanel && !panelGroup) panelGroup = next
    if (hasFocused && !focusedGroup) focusedGroup = next
  }
  win.secondaryViewGroups = groups
  win.panelSection = panelTarget
  if (win.panelSection !== main) {
    let group = panelGroup
    if (!group) {
      group = focusedGroup ?? groups[0]
      if (group) group.ids.push(win.panelSection)
      else {
        group = { ids: [win.panelSection] }
        groups.push(group)
      }
    }
    group.active = win.panelSection
    win.secondaryFocusedView = win.panelSection
  }
  if (!groups.length || win.panelSection === main) win.secondaryViewsFullScreen = false
  return groups.length ? groups : null
}

export function toggleSecondaryViewsFullScreen(win: RoomWindow): void {
  const first = win.secondaryViewGroups?.[0]
  if (!first) return
  win.secondaryViewsFullScreen = !win.secondaryViewsFullScreen
  if (win.secondaryViewsFullScreen && win.panelSection === mainRoomView(win)) {
    win.panelSection = viewGroup(win, win.secondaryFocusedView)?.active ?? first.active
  }
}

export function arrangeRoomViews(win: RoomWindow): void {
  win.secondaryViewGroups = (win.secondaryViewGroups ?? []).flatMap(group => group.ids.map(id => ({ ids: [id], active: id })))
}

export function closeRoomView(win: RoomWindow, id: string): boolean {
  if (id === mainRoomView(win)) return false
  const group = viewGroup(win, id)
  if (group) {
    group.ids = group.ids.filter(member => member !== id)
    if (group.active === id) group.active = group.ids[0]
    win.secondaryViewGroups = win.secondaryViewGroups?.filter(item => item.ids.length)
  }
  const next = group?.active ?? win.secondaryViewGroups?.[0]?.active ?? mainRoomView(win)
  if (win.panelSection === id) win.panelSection = next
  if (win.secondaryFocusedView === id) win.secondaryFocusedView = next
  return true
}

function dropIntentFor(win: RoomWindow, source: string, from: ViewGroup | undefined, tile: number, { wholeGroup = false, split = false }: DropOptions = {}): DropIntent | null {
  const into = win.secondaryViewGroups?.[tile]
  if (source === mainRoomView(win) || !from || !into || !Number.isInteger(tile)) return null
  if (split) return !wholeGroup && from.ids.length > 1 ? { type: "split", tile } : null
  return from !== into ? { type: "bundle", tile } : null
}

// Targets are current groups, never reserved slots or a view's former position.
export function roomViewDropIntent(win: RoomWindow, source: string, tile: number, options: DropOptions = {}): DropIntent | null {
  return dropIntentFor(win, source, viewGroup(win, source), tile, options)
}

export function dropRoomView(win: RoomWindow, source: string, tile: number, options: DropOptions = {}): boolean {
  const from = viewGroup(win, source)
  const intent = dropIntentFor(win, source, from, tile, options)
  const groups = win.secondaryViewGroups
  if (!intent || !groups || !from) return false
  const into = groups[tile]!
  let moving: string[]
  if (options.wholeGroup) {
    moving = from.ids
    from.ids = []
    from.active = undefined
  } else {
    moving = [source]
    from.ids = from.ids.filter(id => id !== source)
    if (from.active === undefined || from.active === source || !from.ids.includes(from.active)) from.active = from.ids[0]
  }
  if (intent.type === "split") groups.splice(tile + 1, 0, { ids: moving, active: source })
  else {
    into.ids.push(...moving)
    into.active = source
  }
  win.secondaryViewGroups = groups.filter(group => group.ids.length)
  win.panelSection = source
  win.secondaryFocusedView = source
  return true
}

export const roomViewSize = (win: RoomWindow, key: string): number => {
  const value = win.viewSplitSizes?.[key]
  return value !== undefined && Number.isFinite(value) && value > 0 ? value : 1
}

export const minimumViewRatio = 0.125
export const maximumViewRatio = 0.875

/** Divides what two neighbouring panes share between them; returns the ratio the first one got. */
export function resizeRoomViewPair(win: RoomWindow, first: string, second: string, ratio: number): number {
  const total = roomViewSize(win, first) + roomViewSize(win, second)
  const next = Math.max(minimumViewRatio, Math.min(maximumViewRatio, ratio))
  win.viewSplitSizes ??= {}
  win.viewSplitSizes[first] = total * next
  win.viewSplitSizes[second] = total * (1 - next)
  return next
}
