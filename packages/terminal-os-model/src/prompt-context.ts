// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { AgentRef, KernelId, PromptContext } from "@chariox/terminal-domain"
import { creatingRoomOf, type CreatingRoom } from "./creating-room.js"
import { activeDesk, updatedActiveDesk, type ShellState } from "./shell-state.js"
import { roomLayoutOf } from "./room-view-state.js"
import { activeTabForFrame, tabsForFrame, type WindowFrame, type WindowTab } from "./window-tabs.js"

function focusedVisibleFrame(state: ShellState): WindowFrame | undefined {
  const desk = activeDesk(state)
  const focusedId = desk.focusedWindowId
  if (!focusedId) return undefined
  for (let i = 0; i < desk.windows.length; i += 1) {
    const frame = desk.windows[i]!
    if (frame.id === focusedId) return frame.minimized ? undefined : frame
  }
  return undefined
}

function findWindowTab(windows: readonly WindowFrame[], windowId: string, tabId: string): WindowTab | undefined {
  for (let i = 0; i < windows.length; i += 1) {
    const frame = windows[i]!
    if (frame.id !== windowId) continue
    const tabs = tabsForFrame(frame)
    for (let j = 0; j < tabs.length; j += 1) {
      const tab = tabs[j]!
      if (tab.id === tabId) return tab
    }
    return undefined
  }
  return undefined
}

/** The pending Room focused by the person owns its composer before the kernel names it. */
export function shellCreatingRoom(state: ShellState): CreatingRoom | null {
  const frame = focusedVisibleFrame(state)
  if (!frame) return null
  const tab = activeTabForFrame(frame)
  return tab ? creatingRoomOf(tab) : null
}

/** The person's window focus, never the kernel's shared focused_agent_id. */
export function shellPromptContext(state: ShellState, remembered: AgentRef | null = null): PromptContext {
  const frame = focusedVisibleFrame(state)
  const tab = frame ? activeTabForFrame(frame) : null
  const feature = tab?.kind === "feature" && typeof tab.feature === "object" && tab.feature !== null ? String((tab.feature as { id?: unknown }).id) : null
  // A Browser window keeps the agent last focused: a prompt or a note about a page goes to it. With nothing in front the
  // composer proposes the default assistant (row 1135), so no remembered agent applies there.
  // A pending Room keeps its draft in New Room until the kernel names it. Every other non-Room window resolves to New Room.
  if (!frame) return { explicit: null, carried: null, window: null }
  if (feature === "browser") return { explicit: null, carried: null, window: null, remembered }
  if (!tab || creatingRoomOf(tab)) return { explicit: null, carried: null, window: null }
  const room = typeof tab.kernel === "string" && typeof tab.roomId === "string" ? { kernelId: tab.kernel as KernelId, sessionId: tab.roomId } : null
  if (room && (tab.kind === "workflow" || tab.kind === "room")) {
    const panelSection = roomLayoutOf(tab).panelSection
    if ((tab.kind === "workflow" && panelSection !== "agents") || (tab.kind === "room" && panelSection === "workflows")) {
      return {
        explicit: null, carried: null,
        window: { kind: "workflow", room, ...(typeof tab.workflowId === "string" ? { workflowId: tab.workflowId } : {}), selectedNodeId: typeof tab.selectedNodeId === "string" ? tab.selectedNodeId : null },
      }
    }
    return {
      explicit: null, carried: null,
      window: { kind: "room", room, activeAgentId: tab.promptAgentId === null ? null : typeof tab.promptAgentId === "string" ? tab.promptAgentId : typeof tab.agentId === "string" ? tab.agentId : null },
    }
  }
  return {
    explicit: null, carried: null,
    window: { kind: "program", name: String(tab.title ?? "This window") },
  }
}

export function selectWindowPromptTarget(state: ShellState, windowId: string, tabId: string, field: "promptAgentId" | "selectedNodeId", id: string | null): ShellState {
  // A press or focus in the pane of the agent that is already the target changes nothing: the same state, so the shell neither re-renders nor saves.
  // Unset and null differ (unset falls back to the tab's agentId, null clears it), so only the same stored value is no change.
  const held = findWindowTab(activeDesk(state).windows, windowId, tabId)
  if (!held || held[field] === id) return state
  return updatedActiveDesk(state, desk => {
    const tab = findWindowTab(desk.windows, windowId, tabId)
    if (tab) tab[field] = id
  })
}

/** A Room the kernel renamed: its window follows the new name. */
export function retitleWindowTab(state: ShellState, windowId: string, tabId: string, title: string): ShellState {
  const held = findWindowTab(activeDesk(state).windows, windowId, tabId)
  if (!held || held.title === title) return state
  return updatedActiveDesk(state, desk => {
    const tab = findWindowTab(desk.windows, windowId, tabId)
    if (tab) tab.title = title
  })
}
