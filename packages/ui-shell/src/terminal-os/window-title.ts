// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { OutlineKernel } from "@chariox/terminal-domain"
import { activeTabForFrame, type WindowFrame, type WindowTab } from "@chariox/terminal-os-model"

import { programs } from "./programs/open-program.js"

export const windowTitle = (frame: WindowFrame) => String(activeTabForFrame(frame).title ?? activeTabForFrame(frame).id)

const programIcon = (tab: WindowTab): string => {
  const id = tab.kind === "feature" && typeof tab.feature === "object" && tab.feature !== null ? (tab.feature as { id?: unknown }).id : null
  return programs.find(program => program.id === id)?.icon ?? "desktop"
}

/** The prototype's kind icon: a Room window shows the room glyph, a Workflow its graph, a program its own. */
export const windowIcon = (tab: WindowTab): string => tab.kind === "room" ? "room" : tab.kind === "workflow" ? "workflow" : tab.kind === "project" ? "folder" : tab.kind === "environment" ? "settings" : tab.kind === "app-view" ? "extensions" : programIcon(tab)


export function roomContextLabel(kernel: OutlineKernel | undefined, roomId: string, title: string): string {
  const project = kernel?.projects.find(project => project.rooms.some(entry => entry.room.id === roomId))
  return project ? `${title}. Project ${project.name}` : title
}
