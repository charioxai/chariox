// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The shortcuts for what the window, pane and view headers offer. Each one presses the same control the header shows,
// so a shortcut and a click always do the same thing, and a hidden header still works.
import { sendAgentPaneCommand, type AgentPaneCommand } from "./agent-pane-commands.js"
import { sendRoomPaneCommand, type RoomPaneCommand } from "./strip-commands.js"
import { sendRoomTerminalCommand, type RoomTerminalCommand } from "./room-terminal-commands.js"
import { tabsForFrame, type ShellState } from "@chariox/terminal-os-model"

function findActiveDesk(state: ShellState): ShellState["desks"][number] {
  for (let i = 0; i < state.desks.length; i++) {
    const candidate = state.desks[i]!
    if (candidate.id === state.activeDeskId) return candidate
  }
  throw new Error(`Shell state has no Desk ${state.activeDeskId}`)
}

function findActiveTabId(frame: ShellState["desks"][number]["windows"][number]): string {
  const tabs = tabsForFrame(frame)
  for (let i = 0; i < tabs.length; i++) {
    const tab = tabs[i]!
    if (tab.id === frame.activeTabId) return tab.id
  }
  return (tabs[0] ?? frame).id
}

function findWindowElement(focusedId: string | null): HTMLElement | null {
  if (!focusedId) return null
  const nodes = document.querySelectorAll<HTMLElement>("[data-window-id]")
  for (let i = 0; i < nodes.length; i++) {
    const el = nodes[i]!
    if (el.dataset.windowId === focusedId) return el
  }
  return null
}

function focusedWindow(state: ShellState): HTMLElement | null {
  return findWindowElement(findActiveDesk(state).focusedWindowId)
}

/** A window by id, or the sub-window of its tab `tabId` when the window shows several tabs side by side. */
export function windowScope(windowId: string, tabId: string): HTMLElement | null {
  const window = [...document.querySelectorAll<HTMLElement>("[data-window-id]")].find(candidate => candidate.dataset.windowId === windowId)
  if (!window) return null
  return [...window.querySelectorAll<HTMLElement>("[data-tab-subwindow]")].find(candidate => candidate.dataset.tabSubwindow === tabId) ?? window
}

/** The focused window, or the sub-window of its selected tab when the window shows several tabs side by side. */
function focusedScope(state: ShellState): HTMLElement | null {
  const desk = findActiveDesk(state)
  const window = findWindowElement(desk.focusedWindowId)
  if (!window) return null
  let frame: (typeof desk.windows)[number] | undefined
  for (let i = 0; i < desk.windows.length; i++) {
    const candidate = desk.windows[i]!
    if (candidate.id === desk.focusedWindowId) {
      frame = candidate
      break
    }
  }
  const tabId = frame ? findActiveTabId(frame) : null
  if (tabId) {
    const nodes = window.querySelectorAll<HTMLElement>("[data-tab-subwindow]")
    for (let i = 0; i < nodes.length; i++) {
      const candidate = nodes[i]!
      if (candidate.dataset.tabSubwindow === tabId) return candidate
    }
  }
  return window
}

function press(scope: ParentNode | null, selector: string): void {
  const control = scope?.querySelector<HTMLElement>(selector)
  if (control && !control.matches(":disabled")) control.click()
}

export const windowControl = (state: ShellState, selector: string) => press(focusedWindow(state), selector)
export const roomControl = (state: ShellState, selector: string) => press(focusedScope(state), selector)
/** The selected agent's pane controls; a carried pane that has the keyboard answers instead. */
export const paneControl = (state: ShellState, selector: string, carriedFocused: boolean) =>
  press(carriedFocused ? document.querySelector(".carry-panel") : focusedScope(state), carriedFocused ? selector : `.pane-active ${selector}`)
/** Runs a command on the focused Room's pane strip. */
export const roomPaneCommand = (state: ShellState, command: RoomPaneCommand) => sendRoomPaneCommand(focusedScope(state), command)
/** The window an agent's call names and the tab it shows there. */
export interface WindowTarget { readonly windowId: string; readonly tabId: string }
/** Runs a command on the named Room window's pane strip. */
export const roomPaneCommandIn = (command: RoomPaneCommand, target: WindowTarget) => sendRoomPaneCommand(windowScope(target.windowId, target.tabId), command)
/** Runs a command on the named Room window's Terminal view. */
export const roomTerminalCommandIn = (command: RoomTerminalCommand, target: WindowTarget) => sendRoomTerminalCommand(windowScope(target.windowId, target.tabId), command)
/** Runs a command on the active agent pane of the named Room window. */
export const agentPaneCommandIn = (command: AgentPaneCommand, target: WindowTarget) => sendAgentPaneCommand(windowScope(target.windowId, target.tabId), command)
