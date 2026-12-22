// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { activeDesk, activeTabForFrame, bringTabForward, openWindow, switchDesk, tabsForFrame, type Desk, type ShellState, type WindowFrame, type WindowTab } from "@chariox/terminal-os-model"

/** The prototype's window list includes every Desk and every tab, including minimized windows. */
export function workflowWindows(state: ShellState) {
  return state.desks.flatMap(desk => desk.windows.flatMap(frame => tabsForFrame(frame).filter(tab => tab.kind === "workflow").map(tab => ({ desk, frame, tab }))))
}

export function openWorkflowWindow(state: ShellState, tab: WindowTab): ShellState {
  const existing = workflowWindows(state).find(entry => entry.tab.kernel === tab.kernel && entry.tab.roomId === tab.roomId && entry.tab.workflowId === tab.workflowId)
  return existing ? bringTabForward(switchDesk(state, existing.desk.id), existing.frame.id, existing.tab.id) : openWindow(state, { ...tab, id: "", kind: "workflow" })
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
  let frameIndex = -1
  let tabIndex = -1
  let existing: WindowTab | undefined
  for (let i = 0; i < state.desks.length && !existing; i += 1) {
    const frames = state.desks[i]!.windows
    for (let j = 0; j < frames.length; j += 1) {
      const frame = frames[j]!
      if (frame.tabs) {
        const k = frame.tabs.findIndex(candidate => candidate.id === tabId)
        if (k !== -1) { deskIndex = i; frameIndex = j; tabIndex = k; existing = frame.tabs[k]; break }
      } else if (frame.id === tabId) {
        deskIndex = i; frameIndex = j; existing = frame; break
      }
    }
  }
  if (!existing || !awaitsWorkflowRoom(existing)) return state
  const placed: WindowTab = {
    ...existing,
    title: workflow.title,
    kernel: workflow.kernel,
    kernelName: workflow.kernelName,
    roomId: workflow.roomId,
    workflowId: workflow.workflowId,
  }
  const currentDesk = state.desks[deskIndex]!
  const currentFrame = currentDesk.windows[frameIndex]!
  let nextFrame: WindowFrame
  if (tabIndex !== -1 && currentFrame.tabs) {
    const tabs = [...currentFrame.tabs]
    tabs[tabIndex] = placed
    nextFrame = { ...currentFrame, tabs }
  } else {
    nextFrame = placed as WindowFrame
  }
  const windows = [...currentDesk.windows]
  windows[frameIndex] = nextFrame
  const desks = [...state.desks] as [Desk, ...Desk[]]
  desks[deskIndex] = { ...currentDesk, windows }
  return { ...state, desks }
}
