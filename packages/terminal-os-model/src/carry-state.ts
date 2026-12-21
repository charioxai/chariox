// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Carry changes this client's view and Prompt target; the agent stays on its kernel.
import type { AgentRef } from "@chariox/terminal-domain"
import { clampCarryRect, placeCarryRect, type CarryRect, type CarryViewport } from "./carry-geometry.js"
import { openWindow, selectWindowTab, switchDesk, type ShellState } from "./shell-state.js"
import { revealWindow } from "./window-arrangement.js"
import { selectWindowPromptTarget } from "./prompt-context.js"
import { tabsForFrame, type WindowTab } from "./window-tabs.js"

export interface CarryState {
  readonly target: AgentRef
  readonly tab: WindowTab
  readonly deskId: string
  readonly frameId: string
  readonly mode: "token" | "panel"
  readonly rect: CarryRect
  readonly restoreRect: CarryRect | null
  readonly focused: boolean
}
interface CarryBounds { readonly pointer: { readonly x: number; readonly y: number }; readonly viewport: CarryViewport; readonly workspace: CarryRect }
export type CarryAction =
  | ({ readonly type: "start"; readonly shell: ShellState | null; readonly target: AgentRef; readonly tab: WindowTab } & CarryBounds)
  | ({ readonly type: "toggle" | "maximize" | "resize" } & CarryBounds)
  | { readonly type: "collapse" | "forget" }
  | { readonly type: "focus"; readonly focused: boolean }
  | { readonly type: "move"; readonly rect: CarryRect }
const openPanel = (current: CarryState, bounds: CarryBounds): CarryState => ({ ...current, mode: "panel", focused: true, rect: current.restoreRect ? bounds.workspace : placeCarryRect(bounds.pointer, bounds.viewport, current.rect) })
function findTabSource(desks: ShellState["desks"] | undefined, tabId: string) {
  if (!desks) return undefined
  for (const desk of desks) {
    for (const frame of desk.windows) {
      for (const candidate of tabsForFrame(frame)) {
        if (candidate.id === tabId) return { desk, frame }
      }
    }
  }
  return undefined
}
export function carryTransition(current: CarryState | null, action: CarryAction): CarryState | null {
  if (action.type === "forget") return null
  if (action.type === "start") {
    const { target, tab } = action
    if (current && current.target.kernelId === target.kernelId && current.target.sessionId === target.sessionId && current.target.agentId === target.agentId) return openPanel(current, action)
    const source = findTabSource(action.shell?.desks, tab.id)
    return source ? { target, tab, deskId: source.desk.id, frameId: source.frame.id, mode: "token", rect: placeCarryRect(action.pointer, action.viewport), restoreRect: null, focused: false } : current
  }
  if (!current) return null
  switch (action.type) {
    case "toggle": return current.mode === "token" ? openPanel(current, action) : { ...current, mode: "token" }
    case "collapse": return { ...current, mode: "token" }
    case "focus": return current.focused === action.focused ? current : { ...current, focused: action.focused }
    case "move": return { ...current, rect: action.rect }
    case "resize": return { ...current, rect: current.restoreRect ? action.workspace : clampCarryRect(current.rect, action.viewport) }
    case "maximize": return current.restoreRect ? { ...current, rect: clampCarryRect(current.restoreRect, action.viewport), restoreRect: null } : { ...current, restoreRect: current.rect, rect: action.workspace }
  }
}
export function returnCarriedAgent(current: ShellState, destination: CarryState): ShellState {
  const source = findTabSource(current.desks, destination.tab.id)
  const next = source ? selectWindowTab(revealWindow(switchDesk(current, source.desk.id), source.frame.id), source.frame.id, destination.tab.id)
    : openWindow(current.desks.some(desk => desk.id === destination.deskId) ? switchDesk(current, destination.deskId) : current, { ...destination.tab, id: "" })
  const desk = next.desks.find(desk => desk.id === next.activeDeskId)!, frame = desk.windows.find(frame => frame.id === desk.focusedWindowId)!
  return selectWindowPromptTarget(next, frame.id, frame.activeTabId ?? frame.id, "promptAgentId", destination.target.agentId)
}
