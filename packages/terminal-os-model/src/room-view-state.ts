// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A Room or Workflow window shows one permanent main view and the secondary views beside it, grouped as tabs
// (room-views.ts). The arrangement is client state kept on the window's tab; the Room's list of opened catalog
// views is shared by every window of the same Room, on every Desk.
import type { RoomBrowserBinding, RoomBrowserRegion } from "@chariox/terminal-domain"
import { updateActiveDeskTab, type Desk, type ShellState } from "./shell-state.js"
import { tabsForFrame, type WindowFrame, type WindowTab } from "./window-tabs.js"
import { bringTabForward, latestWindowTab } from "./window-arrangement.js"
import { selectWindowPromptTarget } from "./prompt-context.js"
import { isRoomTab, roomCatalogViews, roomOpenViews, type RoomCatalogView } from "./room-catalog.js"
import {
  arrangeRoomViews, closeRoomView, dropRoomView, mainRoomView, resizeRoomViewPair, roomViewDropIntent, roomViewLayout, toggleSecondaryViewsFullScreen,
  type DropOptions, type RoomWindow, type ViewGroup,
} from "./room-views.js"

const isCatalogView = (value: unknown): value is RoomCatalogView => roomCatalogViews.some(view => view === value)

/** The Sub-agents view: one status panel per sub-agent of the Room agent. It is a view of the window only while the Room agent has sub-agents, live or finished (`setRoomSubAgents`). */
export const subAgentsView = "subagents"

/** What the window last knew of one sub-agent. After a page load it stands in for the kernel's answer, so the view, its count and its panels are there from the first frame. */
export interface RememberedSubAgent {
  readonly id: string
  readonly name: string
  readonly roomId?: string
  readonly roomName?: string
  readonly startedBy?: string
  readonly word: "running" | "waiting" | "needs you" | "idle" | "done" | "cancelled" | "error" | "unreachable"
}

const words: readonly string[] = ["running", "waiting", "needs you", "idle", "done", "cancelled", "error", "unreachable"]
const isRemembered = (value: unknown): value is RememberedSubAgent => {
  const row = value as Record<string, unknown> | null
  return typeof row === "object" && row !== null && typeof row.id === "string" && typeof row.name === "string" && typeof row.word === "string" && words.includes(row.word)
    && [row.roomId, row.roomName, row.startedBy].every(field => field === undefined || typeof field === "string")
}

/** The sub-agents the window last saw, in the order of the Sub-agents view; nothing when it saw none or the saved value is not a list of them. */
export const rememberedSubAgents = (tab: WindowTab): readonly RememberedSubAgent[] => Array.isArray(tab.subAgents) && tab.subAgents.every(isRemembered) ? tab.subAgents : []

export function sameRememberedSubAgents(left: readonly RememberedSubAgent[], right: readonly RememberedSubAgent[]): boolean {
  return left.length === right.length && left.every((row, index) => {
    const other = right[index]!
    return row.id === other.id && row.name === other.name && row.word === other.word
      && row.roomId === other.roomId && row.roomName === other.roomName && row.startedBy === other.startedBy
  })
}

/** Every view the window can show, in the order of its side panel rows. */
export function roomViewIds(tab: WindowTab): readonly string[] {
  const subAgents = rememberedSubAgents(tab).length > 0 ? [subAgentsView] : []
  return tab.kind === "workflow"
    ? ["workflow", "agents", "collaborators", ...subAgents, ...roomOpenViews(tab)]
    : ["agents", "workflows", "collaborators", ...subAgents, ...roomOpenViews(tab)]
}

export interface RoomViewLayout {
  readonly main: string
  /** The secondary tiles, top to bottom; each group has at least one view and an active one. */
  readonly groups: readonly (ViewGroup & { readonly active: string })[]
  /** The view the person is on: the main view or the active tab of the focused group. */
  readonly panelSection: string
  /** Whether the secondary views fill the window without the main view. */
  readonly fullScreen: boolean
  readonly sizes: Readonly<Record<string, number>>
}

const stringList = (value: unknown): string[] => (Array.isArray(value) ? value.filter((id): id is string => typeof id === "string") : [])

function windowOf(tab: WindowTab): RoomWindow {
  const groups = Array.isArray(tab.secondaryViewGroups) ? tab.secondaryViewGroups : []
  const sizes = typeof tab.viewSplitSizes === "object" && tab.viewSplitSizes !== null ? Object.entries(tab.viewSplitSizes).filter((entry): entry is [string, number] => typeof entry[1] === "number") : []
  return {
    ...(typeof tab.kind === "string" ? { kind: tab.kind } : {}),
    ...(typeof tab.panelSection === "string" ? { panelSection: tab.panelSection } : {}),
    ...(typeof tab.secondaryFocusedView === "string" ? { secondaryFocusedView: tab.secondaryFocusedView } : {}),
    secondaryViewsFullScreen: tab.secondaryViewsFullScreen === true,
    secondaryViewGroups: groups.map(group => {
      const ids = stringList((group as { ids?: unknown }).ids)
      const active = (group as { active?: unknown }).active
      return typeof active === "string" ? { ids, active } : { ids }
    }),
    viewSplitSizes: Object.fromEntries(sizes),
  }
}

function layoutOf(win: RoomWindow, tab: WindowTab): RoomViewLayout {
  roomViewLayout(win, roomViewIds(tab).map(id => ({ id })))
  const groups = (win.secondaryViewGroups ?? []).map(group => ({ ids: group.ids, active: group.active ?? group.ids[0]! }))
  return { main: mainRoomView(win), groups, panelSection: win.panelSection ?? mainRoomView(win), fullScreen: win.secondaryViewsFullScreen === true, sizes: win.viewSplitSizes ?? {} }
}

/** What the window shows, read from its saved arrangement and made consistent with the views it can show now. Never changes the tab. */
export const roomLayoutOf = (tab: WindowTab): RoomViewLayout => layoutOf(windowOf(tab), tab)

function store(tab: WindowTab, win: RoomWindow): void {
  roomViewLayout(win, roomViewIds(tab).map(id => ({ id })))
  tab.panelSection = win.panelSection
  tab.secondaryViewGroups = win.secondaryViewGroups
  tab.secondaryViewsFullScreen = win.secondaryViewsFullScreen === true
  tab.viewSplitSizes = win.viewSplitSizes
  if (win.secondaryFocusedView === undefined) delete tab.secondaryFocusedView
  else tab.secondaryFocusedView = win.secondaryFocusedView
}

/** Changes the window's arrangement in place; the change reports false when nothing applies. */
function change(tab: WindowTab, edit: (win: RoomWindow) => boolean | void): boolean {
  const win = windowOf(tab)
  roomViewLayout(win, roomViewIds(tab).map(id => ({ id })))
  if (edit(win) === false) return false
  store(tab, win)
  return true
}

/** Selects a view: the main view, or a secondary one that joins the focused group as its active tab. */
export const selectRoomViewOn = (tab: WindowTab, id: string): boolean => change(tab, win => { if (!roomViewIds(tab).includes(id)) return false; win.panelSection = id })

function windowTab(state: ShellState, windowId: string, tabId: string): WindowTab | null {
  const desk = state.desks.find(candidate => candidate.id === state.activeDeskId)
  const frame = desk?.windows.find(candidate => candidate.id === windowId)
  return frame ? tabsForFrame(frame).find(tab => tab.id === tabId && isRoomTab(tab)) ?? null : null
}

/** Applies an edit to one window with structural sharing (0 structuredClone calls); the same state comes back when the edit does not apply. */
function editWindow(state: ShellState, windowId: string, tabId: string, edit: (win: RoomWindow, tab: WindowTab) => boolean | void): ShellState {
  return updateActiveDeskTab(state, windowId, tabId, current => {
    if (!isRoomTab(current)) return null
    const draft: WindowTab = { ...current }
    return change(draft, win => edit(win, draft)) ? draft : null
  })
}

export function selectRoomView(state: ShellState, windowId: string, tabId: string, id: string): ShellState {
  return editWindow(state, windowId, tabId, (win, tab) => { if (!roomViewIds(tab).includes(id)) return false; win.panelSection = id })
}

/** Shows the chosen sub-agent and keeps that selection in the window across reloads. */
export function selectRoomSubAgent(state: ShellState, windowId: string, tabId: string, agentId: string): ShellState {
  const current = windowTab(state, windowId, tabId)
  if (!current || !rememberedSubAgents(current).some(agent => agent.id === agentId)) return state
  if (current.focusedSubAgentId === agentId && roomLayoutOf(current).panelSection === subAgentsView) return state
  return updateActiveDeskTab(state, windowId, tabId, tab => {
    const draft: WindowTab = { ...tab, focusedSubAgentId: agentId }
    change(draft, win => { win.panelSection = subAgentsView })
    return draft
  })
}

/** Keeps the Sub-agents view and the sub-agents it lists while the Room agent has any, finished ones included. An empty list takes the view out: its tile goes with it and the window returns to its main view, as when a view is closed. */
export function setRoomSubAgents(state: ShellState, windowId: string, tabId: string, agents: readonly RememberedSubAgent[]): ShellState {
  const current = windowTab(state, windowId, tabId)
  const before = rememberedSubAgents(current ?? { id: "" })
  if (!current || sameRememberedSubAgents(before, agents)) return state
  return updateActiveDeskTab(state, windowId, tabId, tab => {
    const draft: WindowTab = { ...tab }
    if (agents.length > 0) draft.subAgents = agents.map(row => ({ ...row }))
    else delete draft.subAgents
    if (!agents.some(agent => agent.id === draft.focusedSubAgentId)) delete draft.focusedSubAgentId
    change(draft, () => {})
    return draft
  })
}

/** Choosing another graph clears the old graph's node target and brings the workflow forward, unless it is already on screen. */
export function selectRoomWorkflow(state: ShellState, windowId: string, tabId: string, workflowId: string): ShellState {
  const current = windowTab(state, windowId, tabId)
  if (!current) return state
  const view = current.kind === "workflow" ? "workflow" : "workflows"
  const layout = roomLayoutOf(current)
  const onScreen = view === layout.main || layout.groups.some(group => group.active === view)
  const shown = onScreen ? state : selectRoomView(state, windowId, tabId, view)
  return updateActiveDeskTab(shown, windowId, tabId, tab => ({ ...tab, workflowId, selectedNodeId: null }))
}

/** The workflow surface (Canvas, Runs, Live, Code) a window shows. A tab remembers it, so a stripe can address it and a reload keeps it. */
export function setWorkflowSurface(state: ShellState, windowId: string, tabId: string, surface: string): ShellState {
  if (!windowTab(state, windowId, tabId)) return state
  return updateActiveDeskTab(state, windowId, tabId, tab => ({ ...tab, workflowSurface: surface }))
}

/** Opens one run of a workflow: its graph brought forward on the Runs surface, the run marked. */
export function showWorkflowRun(state: ShellState, windowId: string, tabId: string, workflowId: string, runId: string): ShellState {
  const selected = setWorkflowSurface(selectRoomWorkflow(state, windowId, tabId, workflowId), windowId, tabId, "runs")
  return updateActiveDeskTab(selected, windowId, tabId, tab => ({ ...tab, workflowRunId: runId }))
}

const roomTabOf = (kernel: string, roomId: string) => (tab: WindowTab) => tab.kind === "room" && tab.kernel === kernel && tab.roomId === roomId

/** Opens one run in the window the active Desk used last for its Room, brought forward; a Room with no window there is left as it is. */
export function showRoomWorkflowRun(state: ShellState, kernel: string, roomId: string, workflowId: string, runId: string): ShellState {
  const shown = latestWindowTab(state, roomTabOf(kernel, roomId))
  return shown ? bringTabForward(showWorkflowRun(state, shown.frame.id, shown.tab.id, workflowId, runId), shown.frame.id, shown.tab.id) : state
}

/** The page of a Room's Browser a card asks about. */
export interface RoomBrowserPage { readonly tabId: string; readonly generation: number; readonly interactionId?: string; readonly roomBrowser?: { readonly binding: RoomBrowserBinding; readonly region: RoomBrowserRegion } }

/** Asks the window the active Desk used last for a Room to show a page of its Browser, and brings it forward; the window takes the request when its Browser is on screen. A Room with no window there is left as it is. */
export function requestRoomBrowserPage(state: ShellState, kernel: string, roomId: string, page: RoomBrowserPage): ShellState {
  const shown = latestWindowTab(state, roomTabOf(kernel, roomId))
  if (!shown) return state
  const asked = updateActiveDeskTab(state, shown.frame.id, shown.tab.id, tab => ({ ...tab, browserPage: { ...page } }))
  return bringTabForward(asked, shown.frame.id, shown.tab.id)
}

/** The window has revealed the conversation line (a search hit) it was asked to show. */
export function takeRoomRevealHit(state: ShellState, windowId: string, tabId: string): ShellState {
  if (windowTab(state, windowId, tabId)?.revealHit === undefined) return state
  return updateActiveDeskTab(state, windowId, tabId, tab => {
    const { revealHit: _taken, ...rest } = tab
    return rest
  })
}

/** The window has taken the page it was asked to show. */
export function takeRoomBrowserPage(state: ShellState, windowId: string, tabId: string): ShellState {
  if (!windowTab(state, windowId, tabId)?.browserPage) return state
  return updateActiveDeskTab(state, windowId, tabId, tab => {
    const { browserPage: _taken, ...rest } = tab
    return rest
  })
}

function everywhere(state: ShellState, windowId: string, tabId: string, edit: (tab: WindowTab, home: boolean) => void): ShellState {
  const current = windowTab(state, windowId, tabId)
  if (!current) return state
  const sameRoom = (tab: WindowTab) => isRoomTab(tab) && tab.kernel === current.kernel && tab.roomId === current.roomId
  let desks: [Desk, ...Desk[]] | null = null
  for (let d = 0; d < state.desks.length; d++) {
    const desk = state.desks[d]!
    const isActive = desk.id === state.activeDeskId
    let windows: WindowFrame[] | null = null
    for (let f = 0; f < desk.windows.length; f++) {
      const frame = desk.windows[f]!
      if (frame.tabs) {
        let tabs: WindowTab[] | null = null
        for (let t = 0; t < frame.tabs.length; t++) {
          const tab = frame.tabs[t]!
          if (!sameRoom(tab)) continue
          const draft: WindowTab = { ...tab }
          edit(draft, isActive && frame.id === windowId && tab.id === tabId)
          if (!tabs) tabs = [...frame.tabs]
          tabs[t] = draft
        }
        if (tabs) {
          if (!windows) windows = [...desk.windows]
          windows[f] = { ...frame, tabs }
        }
      } else if (sameRoom(frame)) {
        const draft: WindowFrame = { ...frame }
        edit(draft, isActive && frame.id === windowId && frame.id === tabId)
        if (!windows) windows = [...desk.windows]
        windows[f] = draft
      }
    }
    if (windows) {
      if (!desks) desks = [...state.desks] as [Desk, ...Desk[]]
      desks[d] = { ...desk, windows }
    }
  }
  return desks ? { ...state, desks } : state
}

/** Opens a catalog view in the Room and shows it in this window, beside the others as a tab; opening one that is open only shows it. */
export function openRoomView(state: ShellState, windowId: string, tabId: string, id: RoomCatalogView): ShellState {
  if (!isCatalogView(id) || !windowTab(state, windowId, tabId)) return state
  return everywhere(state, windowId, tabId, (tab, home) => {
    tab.openViews = roomCatalogViews.filter(view => view === id || roomOpenViews(tab).includes(view))
    if (home) selectRoomViewOn(tab, id)
  })
}

/** Takes a catalog view out of the Room: from its list and from the layout of every window. */
export function removeRoomView(state: ShellState, windowId: string, tabId: string, id: RoomCatalogView): ShellState {
  const current = windowTab(state, windowId, tabId)
  if (!current || !roomOpenViews(current).includes(id)) return state
  return everywhere(state, windowId, tabId, tab => {
    tab.openViews = roomOpenViews(tab).filter(view => view !== id)
    change(tab, win => { closeRoomView(win, id) })
  })
}

/** Closes the active view of a tile (the tile with its last one); the view stays in the Room's list. */
export function closeRoomViewTile(state: ShellState, windowId: string, tabId: string, id: string): ShellState {
  return editWindow(state, windowId, tabId, win => {
    if (id === mainRoomView(win) || !win.secondaryViewGroups?.some(group => group.ids.includes(id))) return false
    closeRoomView(win, id)
  })
}

export function arrangeRoomViewTiles(state: ShellState, windowId: string, tabId: string): ShellState {
  return editWindow(state, windowId, tabId, win => { if (!win.secondaryViewGroups?.length) return false; arrangeRoomViews(win) })
}

/** Drops a view (a tab, or its whole tile) on a tile: it combines into that tile's tabs, or splits below its own. */
export function moveRoomView(state: ShellState, windowId: string, tabId: string, source: string, tile: number, options: DropOptions = {}): ShellState {
  return editWindow(state, windowId, tabId, win => { if (roomViewDropIntent(win, source, tile, options) === null) return false; dropRoomView(win, source, tile, options) })
}

/** Shows one agent of a Room tab as choosing it from outside the window asks: the Agents view in front, no secondary view filling the
 * window over the panes, and the composer addressed to that agent. The tiles keep their places. */
export function showRoomAgent(state: ShellState, windowId: string, tabId: string, agentId: string): ShellState {
  const tab = windowTab(state, windowId, tabId)
  if (!tab) return state
  const uncovered = roomLayoutOf(tab).fullScreen ? toggleRoomViewsFullScreen(state, windowId, tabId) : state
  return selectWindowPromptTarget(selectRoomView(uncovered, windowId, tabId, "agents"), windowId, tabId, "promptAgentId", agentId)
}

export function toggleRoomViewsFullScreen(state: ShellState, windowId: string, tabId: string): ShellState {
  return editWindow(state, windowId, tabId, win => { if (!win.secondaryViewGroups?.length) return false; toggleSecondaryViewsFullScreen(win) })
}

/** Divides what two neighbouring panes share (keys as in the layout: main, secondary, view-<id>, column-<n>). */
export function resizeRoomViews(state: ShellState, windowId: string, tabId: string, first: string, second: string, ratio: number): ShellState {
  return editWindow(state, windowId, tabId, win => { resizeRoomViewPair(win, first, second, ratio) })
}
