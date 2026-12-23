// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { AppNavigationRequest } from "./app-deep-links.js"
import type { ProgramLaunch } from "./programs/open-program.js"
import { openAppViewWindow } from "./app-view-window-state.js"
import { openProgram } from "./programs/open-program.js"
import { readAppWindowMode, type AppWindowMode, type KernelId } from "@chariox/terminal-domain"
import { dropCreatingRooms, openOrRevealRoomWindow, requestRoomBrowserPage, resolveCreatingRoom, showRoomWorkflowRun, updateCreatingRoom, type RoomBrowserPage, type ShellState, type WindowTab } from "@chariox/terminal-os-model"

/** Window-opening actions, and the state a card hands to a Room it opened, belong to the original Desk, including creation progress. */
export type WindowPopoutAction =
  /** A Room tab: its window comes forward when the Desk shows the Room, else a window opens. */
  | { readonly kind: "room"; readonly tab: WindowTab }
  | { readonly kind: "program"; readonly launch: ProgramLaunch }
  | { readonly kind: "app-view"; readonly kernel: KernelId; readonly installationId: string; readonly name: string; readonly windowMode?: AppWindowMode; readonly navigation?: AppNavigationRequest; readonly roomId?: string }
  | { readonly kind: "update"; readonly creatingId: string; readonly progress: Parameters<typeof updateCreatingRoom>[2] }
  | { readonly kind: "resolve"; readonly creatingId: string; readonly room: Parameters<typeof resolveCreatingRoom>[2] }
  | { readonly kind: "drop"; readonly creatingId: string }
  | { readonly kind: "workflow-run"; readonly kernel: string; readonly roomId: string; readonly workflowId: string; readonly runId: string }
  | { readonly kind: "browser-page"; readonly kernel: string; readonly roomId: string; readonly page: RoomBrowserPage }

export function applyWindowPopoutAction(state: ShellState, action: WindowPopoutAction): ShellState {
  switch (action.kind) {
    case "room": return openOrRevealRoomWindow(state, action.tab)
    case "program": return openProgram(state, action.launch)
    case "app-view": return openAppViewWindow(state, action.kernel, action.installationId, action.name, action.windowMode, action.navigation, action.roomId)
    case "update": return updateCreatingRoom(state, action.creatingId, action.progress)
    case "resolve": return resolveCreatingRoom(state, action.creatingId, action.room)
    case "drop": return dropCreatingRooms(state, action.creatingId)
    case "workflow-run": return showRoomWorkflowRun(state, action.kernel, action.roomId, action.workflowId, action.runId)
    case "browser-page": return requestRoomBrowserPage(state, action.kernel, action.roomId, action.page)
  }
}

export function isWindowPopoutAction(value: unknown): value is WindowPopoutAction {
  if (!value || typeof value !== "object") return false
  const action = value as Record<string, unknown>
  if (action.kind === "room") {
    const tab = action.tab as Record<string, unknown> | null
    return !!tab && typeof tab === "object" && typeof tab.id === "string"
  }
  if (action.kind === "program") {
    const launch = action.launch as Record<string, unknown> | null
    return !!launch && typeof launch === "object" && typeof launch.programId === "string"
  }
  if (action.kind === "app-view") {
    if (![action.kernel, action.installationId, action.name].every(value => typeof value === "string")) return false
    if (action.windowMode !== undefined && readAppWindowMode(action.windowMode) === undefined) return false
    if (action.roomId !== undefined && typeof action.roomId !== "string") return false
    if (action.navigation !== undefined) {
      const nav = action.navigation as Record<string, unknown> | null
      const validNonce = typeof nav?.nonce === "number" || (typeof nav?.nonce === "string" && nav.nonce.length > 0)
      if (!nav || typeof nav !== "object" || typeof nav.route !== "string" || !validNonce || !nav.params || typeof nav.params !== "object" || Array.isArray(nav.params)) return false
    }
    return true
  }
  if (action.kind === "workflow-run") return [action.kernel, action.roomId, action.workflowId, action.runId].every(value => typeof value === "string")
  if (action.kind === "browser-page") {
    const page = action.page as Record<string, unknown> | null
    return typeof action.kernel === "string" && typeof action.roomId === "string" && !!page && typeof page === "object" && typeof page.tabId === "string" && typeof page.generation === "number" && (page.interactionId === undefined || typeof page.interactionId === "string")
  }
  if (typeof action.creatingId !== "string") return false
  if (action.kind === "drop") return true
  if (action.kind === "resolve") {
    const room = action.room as Record<string, unknown> | null
    return !!room && typeof room === "object" && [room.roomId, room.agentId, room.title].every(value => typeof value === "string") && (room.kernelId === undefined || typeof room.kernelId === "string")
  }
  if (action.kind === "update") {
    const progress = action.progress as Record<string, unknown> | null
    const machine = progress?.machine as Record<string, unknown> | null | undefined
    const machineValid = machine === undefined || machine === null || (typeof machine === "object" && typeof machine.step === "string" && typeof machine.name === "string" && typeof machine.brings === "boolean" && (machine.from === undefined || typeof machine.from === "string") && (machine.fromImage === undefined || typeof machine.fromImage === "boolean") && (machine.cancelling === undefined || typeof machine.cancelling === "boolean"))
    return !!progress && typeof progress === "object" && (progress.progress == null || typeof progress.progress === "string") && (progress.failure === undefined || typeof progress.failure === "string") && machineValid
  }
  return false
}
