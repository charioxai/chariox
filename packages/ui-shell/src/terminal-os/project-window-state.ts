// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelId, OutlineProject } from "@chariox/terminal-domain"
import { activeDesk, openWindow, revealWindow, selectWindowTab, tabsForFrame, type ShellState } from "@chariox/terminal-os-model"

export function openProjectWindow(state: ShellState, kernel: KernelId, project: OutlineProject): ShellState {
  for (const frame of activeDesk(state).windows) {
    const tab = tabsForFrame(frame).find(tab => tab.kind === "project" && tab.kernel === kernel && tab.projectId === project.id)
    if (tab) return selectWindowTab(revealWindow(state, frame.id), frame.id, tab.id)
  }
  return openWindow(state, { id: "", kind: "project", kernel, projectId: project.id, title: project.id === null ? "Default" : project.name })
}
