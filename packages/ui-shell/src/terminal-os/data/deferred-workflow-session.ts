// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createStore, heldViewLink, type KernelId, type Navigator, type RoomSession } from "@chariox/terminal-domain"
import { rememberedWorkflows } from "../workflows/remembered-workflows.js"
import type { WorkflowSession, WorkflowState } from "../workflows/workflow-session.js"

export function deferredWorkflowSession(
  navigator: Navigator,
  kernel: KernelId,
  roomId: string,
  room?: RoomSession,
  loadModule: () => Promise<Pick<typeof import("../workflows/workflow-session.js"), "startWorkflowSession">> = () => import("../workflows/workflow-session.js"),
): WorkflowSession {
  const remembered = rememberedWorkflows(navigator, kernel, roomId)
  const state = createStore<WorkflowState>({ session: remembered?.session?.id === roomId ? remembered.session : null, phase: "loading", error: null, kernelLogs: [], providerRuns: new Map() })
  let closed = false
  let inner: WorkflowSession | null = null
  let unsub: (() => void) | null = null
  let loading: Promise<WorkflowSession> | null = null
  const load = (): Promise<WorkflowSession> => {
    if (inner) return Promise.resolve(inner)
    if (closed) return Promise.reject(new Error("This workflow view is closed. Open it again to continue."))
    return loading ??= loadModule().then(({ startWorkflowSession }) => {
      const created = startWorkflowSession(heldViewLink(navigator, kernel), roomId, room, remembered, true)
      if (closed) { void created.close(); throw new Error("This workflow view is closed. Open it again to continue.") }
      inner = created
      state.update(() => created.state.get())
      unsub = created.state.subscribe(() => state.update(() => created.state.get()))
      return created
    }).catch(error => {
      loading = null
      throw error
    })
  }
  return {
    state,
    refresh: () => load().then(s => s.refresh(), error => { if (closed) return; throw error }),
    addAgentNode: workflowId => load().then(s => s.addAgentNode(workflowId)),
    design: op => load().then(s => s.design(op)),
    move: (workflowId, patch) => load().then(s => s.move(workflowId, patch)),
    request: req => load().then(s => s.request(req)),
    query: req => load().then(s => s.query(req)),
    publicationRuntime: (ref, action, port) => load().then(s => s.publicationRuntime(ref, action, port)),
    code: workflowId => load().then(s => s.code(workflowId)),
    close: () => {
      closed = true
      unsub?.(); unsub = null
      void loading?.catch(() => {})
      const target = inner
      inner = null
      return target ? target.close() : Promise.resolve()
    },
  }
}
