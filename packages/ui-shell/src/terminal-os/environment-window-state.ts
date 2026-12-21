// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelId } from "@chariox/terminal-domain"
import { activeDesk, openWindow, revealWindow, selectWindowTab, tabsForFrame, type ShellState } from "@chariox/terminal-os-model"

/** The Environment belongs to a Project, not to one kernel: `kernel` is only where the window starts. */
export function openEnvironmentWindow(state: ShellState, kernel: KernelId, project: { readonly id: string; readonly name: string }): ShellState {
  for (const frame of activeDesk(state).windows) {
    const tab = tabsForFrame(frame).find(tab => tab.kind === "environment" && tab.projectId === project.id)
    if (tab) return selectWindowTab(revealWindow(state, frame.id), frame.id, tab.id)
  }
  return openWindow(state, { id: "", kind: "environment", kernel, projectId: project.id, title: `${project.name} Environment` })
}
