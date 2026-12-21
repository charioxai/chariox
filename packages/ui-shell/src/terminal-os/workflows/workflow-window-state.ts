// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { activeDesk, activeTabForFrame, openWindow, revealWindow, selectWindowTab, switchDesk, tabsForFrame, type Desk, type ShellState, type WindowTab } from "@chariox/terminal-os-model"

/** The prototype's window list includes every Desk and every tab, including minimized windows. */
export function workflowWindows(state: ShellState) {
  return state.desks.flatMap(desk => desk.windows.flatMap(frame => tabsForFrame(frame).filter(tab => tab.kind === "workflow").map(tab => ({ desk, frame, tab }))))
}

export function openWorkflowWindow(state: ShellState, tab: WindowTab): ShellState {
  const existing = workflowWindows(state).find(entry => entry.tab.kernel === tab.kernel && entry.tab.roomId === tab.roomId && entry.tab.workflowId === tab.workflowId)
  return existing ? selectWindowTab(revealWindow(switchDesk(state, existing.desk.id), existing.frame.id), existing.frame.id, existing.tab.id) : openWindow(state, { ...tab, id: "", kind: "workflow" })
}

/** The Room the focused window shows: its active tab's, never a Room hidden in another tab of the same window. */
export function selectedWorkflowRoom(state: ShellState): WindowTab | null {
  const desk = activeDesk(state)
  const frame = desk.windows.find(frame => frame.id === desk.focusedWindowId)
  const tab = frame ? activeTabForFrame(frame) : null
  return tab && typeof tab.roomId === "string" ? tab : null
}

/** A workflow window opened before its Room was chosen. */
export const awaitsWorkflowRoom = (tab: WindowTab): boolean => tab.kind === "workflow" && (typeof tab.kernel !== "string" || typeof tab.roomId !== "string")

/** The tab that waited for its Room shows the workflow created there, in place, wherever the person moved the tab meanwhile. */
export function placeNewWorkflow(state: ShellState, tabId: string, workflow: WindowTab): ShellState {
  let deskIndex = -1
  let existing: WindowTab | undefined
  for (let i = 0; i < state.desks.length && !existing; i += 1) {
    for (const frame of state.desks[i]!.windows) {
      const match = tabsForFrame(frame).find(candidate => candidate.id === tabId)
      if (match) { deskIndex = i; existing = match; break }
    }
  }
  if (!existing || !awaitsWorkflowRoom(existing)) return state
  const desks = [...state.desks] as [Desk, ...Desk[]]
  desks[deskIndex] = structuredClone(state.desks[deskIndex]!)
  const next: ShellState = { ...state, desks }
  const tab = desks[deskIndex]!.windows.flatMap(tabsForFrame).find(candidate => candidate.id === tabId)!
  Object.assign(tab, { title: workflow.title, kernel: workflow.kernel, kernelName: workflow.kernelName, roomId: workflow.roomId, workflowId: workflow.workflowId })
  return next
}
