// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// ShellStateV1: what the Web terminal keeps of the person's arrangement. It is
// private to that person and lives in client storage, never in Cloud or a kernel.
// Each person has their own entry, so people sharing a browser keep their own
// Desks. A saved state also names the person it belongs to, and a state that
// does not match the entry it was found under is never restored.

import { dropCreatingRooms } from "./creating-room.js"
import type { ClientStorage, ClientStorageKey, ClientStorageWrite } from "@chariox/terminal-domain"

import { minimumTileArea, reconcileDesktopTiles, tileLeaves, type TileNode } from "./desktop-tiling.js"
import { excludedFromTiles, type MachineDeskLayout } from "./machine-windows.js"
import { initialShellState, type Desk, type DeskId, type ShellState } from "./shell-state.js"
import { clampFloatRect } from "./window-arrangement.js"
import { floatingWindowIds, repairWindowFrameIds, tabsForFrame, type WindowFrame, type WindowTab } from "./window-tabs.js"

export const shellStateStorageName = "chariox.os.v1.shell"

/** Who a saved state belongs to: the control plane's stable id for the signed-in person. */
export type ShellPrincipal = string

export type ShellRestore =
  | { readonly kind: "restored"; readonly state: ShellState }
  | { readonly kind: "empty"; readonly state: ShellState }
  | { readonly kind: "foreign"; readonly state: ShellState }
  | { readonly kind: "unreadable"; readonly state: ShellState; readonly reason: string }

export function shellStateStorageKey(principal: ShellPrincipal): ClientStorageKey<string> {
  return { name: `${shellStateStorageName}:${encodeURIComponent(principal)}`, parse: stored => stored, serialize: value => value }
}

export function encodeShellState(state: ShellState, principal: ShellPrincipal): string {
  return JSON.stringify({ version: 1, principal, state })
}

export function loadShellState(storage: ClientStorage, principal: ShellPrincipal): ShellRestore {
  const stored = storage.read(shellStateStorageKey(principal))
  return stored === undefined ? { kind: "empty", state: initialShellState() } : decodeShellState(stored, principal)
}

export function saveShellState(storage: ClientStorage, principal: ShellPrincipal, state: ShellState): ClientStorageWrite {
  return storage.write(shellStateStorageKey(principal), encodeShellState(withoutConversationText(state), principal))
}

const hasRevealLine = (tab: WindowTab): boolean => (tab.revealHit as { line?: unknown } | undefined)?.line !== undefined
const hasOneTimeAppNav = (tab: WindowTab): boolean => tab.appNavOneTime === true
const hasTransientTabData = (tab: WindowTab): boolean => hasRevealLine(tab) || hasOneTimeAppNav(tab)

function frameHasRevealLine(frame: WindowFrame): boolean {
  if (frame.tabs) {
    for (let i = 0; i < frame.tabs.length; i += 1) {
      if (hasTransientTabData(frame.tabs[i]!)) return true
    }
  } else if (hasTransientTabData(frame)) {
    return true
  }
  const requests = (frame.popout as { requests?: unknown } | undefined)?.requests
  if (Array.isArray(requests)) {
    for (let i = 0; i < requests.length; i += 1) {
      const tab = (requests[i] as { action?: { tab?: unknown } } | null)?.action?.tab
      if (tab && typeof tab === "object" && hasTransientTabData(tab as WindowTab)) return true
    }
  }
  return false
}

function stripTabRevealLine(tab: WindowTab): WindowTab {
  if (!hasTransientTabData(tab)) return tab
  const next: Record<string, unknown> = { ...tab }
  if (hasRevealLine(tab)) {
    const { line: _, ...restHit } = tab.revealHit as Record<string, unknown>
    next.revealHit = restHit
  }
  if (hasOneTimeAppNav(tab)) {
    const persistRoute = typeof tab.appPersistRoute === "string" && tab.appPersistRoute.length > 0 ? tab.appPersistRoute : undefined
    const persistParams = tab.appPersistParams && typeof tab.appPersistParams === "object" && !Array.isArray(tab.appPersistParams)
      ? tab.appPersistParams
      : undefined
    delete next.appNavOneTime
    delete next.appPersistRoute
    delete next.appPersistParams
    if (persistRoute) {
      next.appRoute = persistRoute
      if (persistParams) next.appParams = persistParams
      else delete next.appParams
    } else {
      delete next.appRoute
      delete next.appParams
      delete next.appNavNonce
    }
  }
  return next as WindowTab
}

function stripFrameRevealLines(frame: WindowFrame): WindowFrame {
  if (!frameHasRevealLine(frame)) return frame
  let nextFrame: WindowFrame = frame
  if (frame.tabs) {
    let tabs: WindowTab[] | null = null
    for (let i = 0; i < frame.tabs.length; i += 1) {
      const tab = frame.tabs[i]!
      const stripped = stripTabRevealLine(tab)
      if (stripped !== tab) {
        if (!tabs) tabs = [...frame.tabs]
        tabs[i] = stripped
      }
    }
    if (tabs) nextFrame = { ...nextFrame, tabs }
  } else if (hasTransientTabData(frame)) {
    nextFrame = stripTabRevealLine(frame) as WindowFrame
  }
  const popout = frame.popout as { requests?: unknown } | undefined
  const requests = popout?.requests
  if (Array.isArray(requests)) {
    let nextRequests: unknown[] | null = null
    for (let i = 0; i < requests.length; i += 1) {
      const entry = requests[i] as { action?: { tab?: unknown } } | null
      const tab = entry?.action?.tab
      if (tab && typeof tab === "object" && hasTransientTabData(tab as WindowTab)) {
        if (!nextRequests) nextRequests = [...requests]
        nextRequests[i] = { ...entry, action: { ...entry!.action, tab: stripTabRevealLine(tab as WindowTab) } }
      }
    }
    if (nextRequests) nextFrame = { ...nextFrame, popout: { ...popout, requests: nextRequests } }
  }
  return nextFrame
}

/** A search hit waiting to be revealed keeps its place (sequence) and query when stored; its line is conversation text and never is. */
function withoutConversationText(state: ShellState): ShellState {
  let desks: [Desk, ...Desk[]] | null = null
  for (let i = 0; i < state.desks.length; i += 1) {
    const desk = state.desks[i]!
    let windows: WindowFrame[] | null = null
    for (let j = 0; j < desk.windows.length; j += 1) {
      const frame = desk.windows[j]!
      const stripped = stripFrameRevealLines(frame)
      if (stripped !== frame) {
        if (!windows) windows = [...desk.windows]
        windows[j] = stripped
      }
    }
    if (windows) {
      if (!desks) desks = [...state.desks] as [Desk, ...Desk[]]
      desks[i] = { ...desk, windows }
    }
  }
  return desks ? { ...state, desks } : state
}

export function decodeShellState(stored: string, principal: ShellPrincipal): ShellRestore {
  const unreadable = (reason: string): ShellRestore => ({ kind: "unreadable", state: initialShellState(), reason })
  let envelope: unknown
  try {
    envelope = JSON.parse(stored)
  } catch {
    return unreadable("the saved text is not JSON")
  }
  if (!isRecord(envelope)) return unreadable("the saved value is not an object")
  if (envelope.version !== 1) return unreadable(`version ${String(envelope.version)} is not supported`)
  if (typeof envelope.principal !== "string" || envelope.principal === "") return unreadable("it names no owner")
  if (envelope.principal !== principal) return { kind: "foreign", state: initialShellState() }
  const state = shellStateFrom(envelope.state)
  // A window that waited for its Room when the page went away has no answer coming.
  return typeof state === "string" ? unreadable(state) : { kind: "restored", state: dropCreatingRooms(state) }
}

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
const isId = (value: unknown): value is string => typeof value === "string" && value !== ""

function shellStateFrom(value: unknown): ShellState | string {
  if (!isRecord(value) || value.version !== 1) return "the Desks have the wrong shape"
  if (!Array.isArray(value.desks) || value.desks.length === 0) return "it has no Desk"
  const desks: Desk[] = []
  for (const candidate of value.desks) {
    const desk = deskFrom(candidate)
    if (typeof desk === "string") return desk
    desks.push(desk)
  }
  const deskIds = new Set<string>()
  for (const desk of desks) {
    if (deskIds.has(desk.id)) return "two Desks share an id"
    deskIds.add(desk.id)
  }
  const [first, ...rest] = desks as [Desk, ...Desk[]]
  repairWindowFrameIds(desks)
  for (const desk of desks) {
    const seenLeaves = new Set<string>()
    for (const leaf of tileLeaves(desk.tiling)) {
      if (seenLeaves.has(leaf.id)) return `Desk ${desk.id}: its tiling names one window twice`
      seenLeaves.add(leaf.id)
    }
    // The Desktop draws only the tiling, so it has to hold exactly the visible windows.
    reconcileDesktopTiles(desk, excludedFromTiles(desk))
  }
  const activeDeskId = desks.find(desk => desk.id === value.activeDeskId)?.id ?? first.id
  return { version: 1, desks: [first, ...rest], activeDeskId }
}

function validTiling(value: unknown): TileNode | null | string {
  const tiling = value === null || value === undefined ? null : tileFrom(value, 0)
  if (typeof tiling === "string") return tiling
  return tileLeaves(tiling).some(leaf => !Number.isFinite(leaf.w * leaf.h) || leaf.w <= 0 || leaf.h <= 0 || leaf.w * leaf.h < minimumTileArea - 1e-9)
    ? "its tiling hides a window"
    : tiling
}

function machineLayoutsFrom(value: unknown, ids: ReadonlySet<string>): Record<string, MachineDeskLayout> | undefined {
  if (!isRecord(value)) return undefined
  const out: Record<string, MachineDeskLayout> = {}
  for (const [machineId, entry] of Object.entries(value)) {
    if (!isId(machineId) || !isRecord(entry)) continue
    const tiling = validTiling(entry.tiling)
    if (typeof tiling === "string") continue
    const focused = typeof entry.focusedWindowId === "string" && ids.has(entry.focusedWindowId) ? entry.focusedWindowId : null
    const frameActiveTabs: Record<string, string> = {}
    if (isRecord(entry.frameActiveTabs)) {
      for (const [frameId, tabId] of Object.entries(entry.frameActiveTabs)) if (ids.has(frameId) && isId(tabId)) frameActiveTabs[frameId] = tabId
    }
    out[machineId] = { tiling, focusedWindowId: focused, ...(Object.keys(frameActiveTabs).length ? { frameActiveTabs } : {}) }
  }
  return Object.keys(out).length ? out : undefined
}

function deskFrom(value: unknown): Desk | string {
  if (!isRecord(value) || !isId(value.id)) return "a Desk has no id"
  if (!Array.isArray(value.windows)) return `Desk ${value.id} has no window list`
  const windows: WindowFrame[] = []
  for (const candidate of value.windows) {
    const frame = frameFrom(candidate)
    if (typeof frame === "string") return `Desk ${value.id}: ${frame}`
    windows.push(frame)
  }
  const tiling = validTiling(value.tiling)
  if (typeof tiling === "string") return `Desk ${value.id}: ${tiling}`
  const ids = new Set<string>()
  for (const frame of windows) ids.add(frame.id)
  const focused = typeof value.focusedWindowId === "string" && ids.has(value.focusedWindowId) ? value.focusedWindowId : null
  const activeMachineId = isId(value.activeMachineId) ? value.activeMachineId : undefined
  const machineLayouts = machineLayoutsFrom(value.machineLayouts, ids)
  return {
    id: value.id as DeskId,
    windows,
    tiling,
    focusedWindowId: focused,
    ...(activeMachineId !== undefined ? { activeMachineId } : {}),
    ...(machineLayouts !== undefined ? { machineLayouts } : {}),
  }
}

// A float that is not four finite fractions is dropped, which tiles the window again.
function floatFrom(value: unknown): WindowFrame["float"] {
  if (!isRecord(value)) return undefined
  const { x, y, w, h } = value
  return typeof x === "number" && Number.isFinite(x)
    && typeof y === "number" && Number.isFinite(y)
    && typeof w === "number" && Number.isFinite(w)
    && typeof h === "number" && Number.isFinite(h)
    ? clampFloatRect({ x, y, w, h })
    : undefined
}

// A tab arrangement that does not fit its own rows is dropped, which shows the window's tabs one at a time again.
function tabArrangementFrom(value: unknown): WindowFrame["tabArrangement"] {
  if (!isRecord(value) || typeof value.preset !== "string") return undefined
  const { preset, left, right, slots } = value
  const rows = (count: unknown): count is number => Number.isInteger(count) && (count as number) >= 1 && (count as number) <= 4
  if (!rows(left) || !rows(right) || !Array.isArray(slots) || slots.length !== left + right) return undefined
  return slots.every(slot => slot === null || isId(slot)) ? { preset, left, right, slots: slots as (string | null)[] } : undefined
}

function frameFrom(value: unknown): WindowFrame | string {
  if (!isRecord(value) || !isId(value.id)) return "a window has no id"
  const { float, tabArrangement, ...rest } = value
  const checkedFloat = floatFrom(float)
  const checkedArrangement = tabArrangementFrom(tabArrangement)
  const frame = { ...rest, ...(checkedFloat ? { float: checkedFloat } : {}), ...(checkedArrangement ? { tabArrangement: checkedArrangement } : {}) }
  return tabbedFrameFrom(frame as Record<string, unknown> & { id: string })
}

function tabbedFrameFrom(value: Record<string, unknown> & { id: string }): WindowFrame | string {
  if (value.tabs === undefined) return value as WindowFrame
  if (!Array.isArray(value.tabs) || !value.tabs.every(tab => isRecord(tab) && isId(tab.id))) return `window ${value.id} has a malformed tab list`
  const tabs = value.tabs as WindowTab[]
  if (tabs.length === 0) return `window ${value.id} has no tab`
  const activeTabId = tabs.some(tab => tab.id === value.activeTabId) ? (value.activeTabId as string) : tabs[0]!.id
  return { ...value, tabs, activeTabId } as WindowFrame
}

// A split tree deeper than any the tiling rules produce would only come from damage.
const deepestSavedTile = 16

function tileFrom(value: unknown, depth: number): TileNode | string {
  if (!isRecord(value) || depth > deepestSavedTile) return "its tiling is malformed"
  if (isId(value.id)) return { id: value.id }
  if ((value.axis !== "x" && value.axis !== "y") || (value.ratio !== undefined && (typeof value.ratio !== "number" || !Number.isFinite(value.ratio)))) return "its tiling is malformed"
  const first = tileFrom(value.first, depth + 1)
  if (typeof first === "string") return first
  const second = tileFrom(value.second, depth + 1)
  if (typeof second === "string") return second
  return value.ratio === undefined ? { axis: value.axis, first, second } : { axis: value.axis, ratio: value.ratio, first, second }
}
