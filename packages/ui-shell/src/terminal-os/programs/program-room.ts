// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Room a kernel program (Browser, Extensions) works in. The kernel's browser and App list are the
// kernel's own; the Room only names the person's session on it, so a program takes the Room being worked in.
import { roomsOf, type KernelId, type RoomsState } from "@chariox/terminal-domain"
import { activeDesk, activeTabForFrame, creatingRoomOf, type ShellState } from "@chariox/terminal-os-model"

function programWindow(state: ShellState, kernelId: KernelId) {
  const desk = activeDesk(state)
  const open = desk.windows.flatMap(frame => {
    const tab = activeTabForFrame(frame)
    return tab.kind === "room" && tab.kernel === kernelId && typeof tab.roomId === "string" && !creatingRoomOf(tab) ? [{ frame, tab, roomId: tab.roomId }] : []
  })
  // With the program itself in front, the Room the person was just in is the most recently focused one.
  return open.find(entry => entry.frame.id === desk.focusedWindowId) ?? open.reduce<(typeof open)[number] | null>((latest, entry) => latest && (latest.frame.z ?? 0) >= (entry.frame.z ?? 0) ? latest : entry, null)
}

export function openProgramRoom(state: ShellState, kernelId: KernelId): string | null {
  return programWindow(state, kernelId)?.roomId ?? null
}

/** The Room of the focused Room window on the kernel, else of the Room window there focused last, else the kernel's first listed Room. */
export function programRoom(state: ShellState, rooms: RoomsState, kernelId: KernelId): string | null {
  return openProgramRoom(state, kernelId) ?? roomsOf(rooms, kernelId).rooms[0]?.id ?? null
}

/** The agent selected in that Room window, the one its Prompt bar talks to; null when none is chosen there (or no Room window is open). */
export function programAgentId(state: ShellState, kernelId: KernelId): string | null {
  const tab = programWindow(state, kernelId)?.tab
  if (!tab || tab.promptAgentId === null) return null
  return typeof tab.promptAgentId === "string" ? tab.promptAgentId : typeof tab.agentId === "string" ? tab.agentId : null
}
