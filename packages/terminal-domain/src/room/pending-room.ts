// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Room a window shows while the kernel is still creating it: the Room's layout with the first agent
// the person chose, and nothing the kernel has not said. It reads nothing and holds no link.
import type { KernelId } from "../platform/kernel-link.js"
import { createStore } from "../store.js"
import type { RoomAgent } from "./room-state.js"
import type { RoomSession, RoomState } from "./room-session.js"

export function pendingRoom(title: string, agent: Pick<RoomAgent, "provider" | "model" | "effort" | "mode" | "permission">, kernelId: KernelId, roomId: string): RoomSession {
  const state = createStore<RoomState>({
    refreshing: false, phase: "loading" as const, title, setup: [], viewerOwnsRoom: false, collaborators: null, error: null, transcripts: {}, interactions: [], decisions: [], sudoWindows: [],
    agents: [{ id: "", name: "", provider: agent.provider, model: agent.model, effort: agent.effort, mode: agent.mode, permission: agent.permission, status: "idle" as const, unread: false, hidden: false, banners: [] }],
  })
  const nothing = async () => {}
  const unavailable = async (): Promise<never> => { throw new Error("The Room is being created.") }
  return { kernelId, roomId, stops: createStore({ waits: [] as readonly string[], wakes: [] as readonly string[] }), answerInteraction: unavailable, controlSudo: unavailable, cancelWait: unavailable, cancelWake: unavailable, respondToInteraction: unavailable, grantAppFile: unavailable, acceptAppHostAction: unavailable, saveAppFileExport: unavailable, inspectAppConfirmationInput: unavailable, revokeSudo: unavailable, retrySetup: unavailable, dismissSetup: unavailable, readImage: unavailable, readVisual: unavailable, state, followAgents: () => ({ update: () => {}, release: () => {} }), showing: () => {}, pageOlder: nothing, holdPlace: () => () => {}, loadBlob: nothing, refresh: nothing, opened: nothing, refreshHistory: nothing, knownSessionStateReadOrder: () => 0, knownSessionState: () => null, attachment: () => null, sessionState: async () => null, presentOutput: async () => ({ acknowledged: false, reason: "The Room is being created." }), close: nothing }
}
