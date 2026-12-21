// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A Room window that is open while its Room is still being created: the window shows the Room's final
// layout with the choices the person made, and the kernel's answer then names the Room.
import { tabsForFrame, type WindowTab } from "./window-tabs.js"
import type { Desk, ShellState } from "./shell-state.js"
import { closeWindowTab } from "./window-arrangement.js"

/** Setup progress shown inside a Room pane opened for a new machine. */
export interface CreatingMachineProgress {
  readonly step: "preparing" | "starting" | "installing" | "bringing" | "room"
  readonly name: string
  readonly brings: boolean
  readonly from?: string
  readonly fromImage?: boolean
  readonly cancelling?: boolean
}

/** What the person chose for the new Room's first agent, carried by the window until the kernel names the Room. */
export interface CreatingRoom {
  readonly id: string
  readonly provider: string
  readonly model: string
  readonly effort: string
  readonly mode: "build" | "plan"
  readonly permission: "required" | "yolo"
  /** The Project's name when the popup knew it (Auto or an existing one); null for a new Project the kernel has not named. */
  readonly project: string | null
  readonly progress?: string | null
  readonly failure?: string
  readonly machine?: CreatingMachineProgress | null
}

export const creatingRoomOf = (tab: WindowTab): CreatingRoom | null => {
  const creating = tab.creating as CreatingRoom | undefined
  return creating && typeof creating.id === "string" ? creating : null
}

function locate(state: ShellState, match: (tab: WindowTab) => boolean): { deskId: string; windowId: string; tabId: string }[] {
  return state.desks.flatMap(desk => desk.windows.flatMap(frame => tabsForFrame(frame).filter(match).map(tab => ({ deskId: desk.id, windowId: frame.id, tabId: tab.id }))))
}

function cloneDesks(state: ShellState, deskIds: ReadonlySet<string>): ShellState {
  const desks = state.desks.map(desk => (deskIds.has(desk.id) ? structuredClone(desk) : desk)) as [Desk, ...Desk[]]
  return { ...state, desks }
}

/** Progress belongs to this pending creation, even if the person changes Desks or tabs. */
export function updateCreatingRoom(state: ShellState, creatingId: string, progress: { readonly progress?: string | null; readonly failure?: string; readonly machine?: CreatingMachineProgress | null }): ShellState {
  const found = locate(state, tab => creatingRoomOf(tab)?.id === creatingId)
  if (found.length === 0) return state
  const next = cloneDesks(state, new Set(found.map(entry => entry.deskId)))
  for (const { deskId, windowId, tabId } of found) {
    const frame = next.desks.find(desk => desk.id === deskId)?.windows.find(candidate => candidate.id === windowId)
    const tab = frame ? tabsForFrame(frame).find(candidate => candidate.id === tabId) : undefined
    if (tab) tab.creating = { ...creatingRoomOf(tab)!, ...progress }
  }
  return next
}

/** The Room the kernel created takes the place of the window that waited for it, unless the person has opened that Room meanwhile: then the open window stays and the one that waited is closed. */
export function resolveCreatingRoom(state: ShellState, creatingId: string, room: { readonly kernelId?: string; readonly roomId: string; readonly agentId: string; readonly title: string }): ShellState {
  const kernels = new Set<unknown>()
  const found = locate(state, tab => { if (creatingRoomOf(tab)?.id !== creatingId) return false; kernels.add(room.kernelId ?? tab.kernel); return true })
  if (found.length === 0) return state
  if (locate(state, tab => tab.kind === "room" && creatingRoomOf(tab) === null && kernels.has(tab.kernel) && tab.roomId === room.roomId).length > 0) return dropCreatingRooms(state, creatingId)
  const next = cloneDesks(state, new Set(found.map(entry => entry.deskId)))
  for (const { deskId, windowId, tabId } of found) {
    const frame = next.desks.find(desk => desk.id === deskId)?.windows.find(candidate => candidate.id === windowId)
    const tab = frame ? tabsForFrame(frame).find(candidate => candidate.id === tabId) : undefined
    if (!tab) continue
    delete tab.creating
    Object.assign(tab, { ...(room.kernelId ? { kernel: room.kernelId } : {}), roomId: room.roomId, agentId: room.agentId, title: room.title })
  }
  return next
}

/** Closes the windows that waited for a Room that was not created, or that a reload left without its answer. */
export function dropCreatingRooms(state: ShellState, creatingId?: string): ShellState {
  let next = state
  for (const { deskId, windowId, tabId } of locate(state, tab => { const creating = creatingRoomOf(tab); return creating !== null && (creatingId === undefined || creating.id === creatingId) })) {
    const closed = closeWindowTab({ ...next, activeDeskId: deskId } as ShellState, windowId, tabId)
    next = { ...closed, activeDeskId: next.activeDeskId }
  }
  return next
}
