// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Room and workflow sessions behind the Desk's Room windows. The requested
// Desk is drawn at once: a Room window starts from what the Navigator already
// lists and fills in place as the kernel attaches it, so the window strip, the
// Prompt bar and the Desk always show the same Room. Popouts use the same live
// Room and workflow snapshots instead of starting empty attachments. A Room's
// sessions stay attached while the person works on another Desk, so coming back
// shows the Room as it is at once; they are released when its window closes, or
// when no Desk showing it has been visited for `idleDeskMs`. The Desks not yet
// visited on this page are attached once the page has been quiet for
// `bootIdleMs`, so the first switch to them is as quick as any later one.
import { useEffect, useReducer, useRef, useState } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { activeDesk, creatingRoomOf, roomLayoutOf, tabsForFrame, type Desk, type ShellState, type WindowTab } from "@chariox/terminal-os-model"
import type { RoomViewRegistry, RoomViews } from "./room-view-registry.js"
import { installWorkflowWorkbenchStyles } from "./shell-sheets.js"
import { withPressStyles } from "./press-ready.js"

// A Room still being created has no kernel session to open.
const roomKey = (tab: WindowTab) => typeof tab.kernel === "string" && typeof tab.roomId === "string" && creatingRoomOf(tab) === null && (tab.kind === "room" || tab.kind === "workflow") ? JSON.stringify([tab.kernel, tab.roomId]) : null
const roomTabs = (desk: Desk) => desk.windows.flatMap(tabsForFrame).filter(tab => roomKey(tab) !== null)
/** How long the sessions of a Desk the person has left stay attached. Long enough for a break; short enough that a forgotten Desk does not keep the kernel's links busy all day. */
export const idleDeskMs = 30 * 60_000
/** How long after the page opens the Rooms of the other Desks start attaching; the Desk in front has been served by then. */
export const bootIdleMs = 1_000

/** The Desks whose Rooms stay attached: the one in front, and those left less than `idleDeskMs` ago. A Desk not in `leftAt` is not attached. */
export function desksKeptAttached(desks: readonly Desk[], activeId: string, leftAt: ReadonlyMap<string, number>, now: number): Desk[] {
  return desks.filter(desk => desk.id === activeId || (leftAt.get(desk.id) ?? -Infinity) > now - idleDeskMs)
}
let workbench: Promise<typeof import("./workflows/workflow-workbench.js")> | null = null
let loadedWorkbench: typeof import("./workflows/workflow-workbench.js")["default"] | null = null
export const readyWorkflowWorkbench = () => loadedWorkbench
export const loadWorkflowWorkbench = () => workbench ??= withPressStyles(() => import("./workflows/workflow-workbench.js"))().then(module => { installWorkflowWorkbenchStyles(module.workflowWorkbenchStyles); loadedWorkbench = module.default; return module })
  // A failed load is tried again the next time it is wanted.
  .catch(error => { workbench = null; throw error })

/**
 * The workflow canvas, once its code is here; null until then. Not a Suspense boundary: React keeps a boundary's content back for up
 * to 300 ms after it showed its fallback, so a canvas whose code arrived a moment after the window drew came that much later.
 * A failed load reaches the window's error boundary.
 */
export function useWorkflowWorkbench(enabled: boolean): typeof loadedWorkbench {
  const [workbench, setWorkbench] = useState(readyWorkflowWorkbench)
  const [failure, setFailure] = useState<{ readonly error: unknown } | null>(null)
  useEffect(() => {
    if (!enabled || workbench) return
    let current = true
    loadWorkflowWorkbench().then(module => { if (current) setWorkbench(() => module.default) }, error => { if (current) setFailure({ error }) })
    return () => { current = false }
  }, [enabled, workbench])
  if (!enabled) return null
  if (failure) throw failure.error
  return workbench
}

/** Workflows only need the canvas on a Workflow tab or when the Room shows a workflow view. */
export function roomNeedsWorkflowWorkbench(tab: WindowTab): boolean {
  if (tab.kind === "workflow") return true
  const layout = roomLayoutOf(tab)
  return layout.groups.some(group => group.ids.includes("workflows")) || layout.panelSection === "workflows"
}

export function useRoomDeskViews(navigator: Navigator, state: ShellState, now: () => number, registry: RoomViewRegistry, retainedTabs: readonly WindowTab[] = [], onArchived?: (kernelId: string, roomId: string) => void) {
  const entries = registry.entries
  const desk = activeDesk(state)
  // When each Desk was left; the Desk in front is always current. Until the page is idle, a Desk not visited on this page holds no sessions.
  const left = useRef(new Map<string, number>())
  const [bootIdle, markBootIdle] = useReducer(() => true, false)
  const shown = useRef<string | null>(null)
  if (shown.current !== desk.id) {
    if (shown.current !== null) left.current.set(shown.current, now())
    shown.current = desk.id
  }
  left.current.delete(desk.id)
  if (bootIdle) for (const other of state.desks) if (other.id !== desk.id && !left.current.has(other.id)) left.current.set(other.id, now())
  const [rechecks, recheck] = useReducer((count: number) => count + 1, 0)
  const kept = desksKeptAttached(state.desks, desk.id, left.current, now())
  const wantedKeys = new Set<string>()
  const openIfNeeded = (tab: WindowTab) => {
    const key = roomKey(tab)
    if (key === null) return
    wantedKeys.add(key)
    if (!entries.has(key)) {
      registry.open(navigator, tab.kernel as KernelId, tab.roomId as string, typeof tab.agentId === "string" ? tab.agentId : undefined)
    }
  }
  // Opened while rendering, so a window's first frame already has its session; keyed, so another render opens nothing.
  for (const keptDesk of kept) {
    for (const frame of keptDesk.windows) {
      for (const tab of tabsForFrame(frame)) openIfNeeded(tab)
    }
  }
  for (const tab of retainedTabs) openIfNeeded(tab)
  const wantedSignature = [...wantedKeys].join("\u001f")
  const needsWorkbench = roomTabs(desk).some(roomNeedsWorkflowWorkbench)
  useEffect(() => registry.subscribeHolds(recheck), [registry])
  useEffect(() => {
    registry.syncDeskWanted(wantedKeys)
  }, [registry, wantedSignature, rechecks])
  const onArchivedRef = useRef(onArchived)
  onArchivedRef.current = onArchived
  const archiveWatches = useRef(new Map<string, { readonly entry: RoomViews; readonly stop: () => void }>())
  // A Room the kernel refuses to attach because it was archived (here or on another client) has nothing left to show: its windows go.
  useEffect(() => {
    const watched = archiveWatches.current
    for (const [key, watch] of watched) {
      if (entries.get(key) !== watch.entry) {
        watch.stop()
        watched.delete(key)
      }
    }
    for (const [key, entry] of entries) {
      if (watched.get(key)?.entry === entry) continue
      const [kernelId, roomId] = JSON.parse(key) as [string, string]
      const check = () => { if (entry.room.state.get().phase === "archived") onArchivedRef.current?.(kernelId, roomId) }
      check()
      watched.set(key, { entry, stop: entry.room.state.subscribe(check) })
    }
  }, [entries, wantedSignature, state, rechecks, bootIdle])
  useEffect(() => () => {
    for (const watch of archiveWatches.current.values()) watch.stop()
    archiveWatches.current.clear()
  }, [])
  useEffect(() => {
    const timer = setTimeout(markBootIdle, bootIdleMs)
    return () => clearTimeout(timer)
  }, [])
  // Wakes up when the first Desk left behind runs out of time, so its sessions are released without a change in the Desks.
  useEffect(() => {
    const expiries = state.desks.flatMap(candidate => left.current.has(candidate.id) ? [left.current.get(candidate.id)! + idleDeskMs - now()] : []).filter(wait => wait > 0)
    if (expiries.length === 0) return
    const timer = setTimeout(recheck, Math.min(...expiries) + 1)
    return () => clearTimeout(timer)
  }, [state, now, rechecks, bootIdle])
  // A failed import still reaches the normal React error boundary.
  // Started while rendering, not after the first frame: a restored workflow canvas waits on this module before it can draw.
  if (needsWorkbench) void loadWorkflowWorkbench().catch(() => {})
  useEffect(() => () => { for (const entry of entries.values()) entry.stop(); entries.clear() }, [entries])
  return { desks: kept, views: (tab: WindowTab) => entries.get(roomKey(tab) ?? "") }
}
