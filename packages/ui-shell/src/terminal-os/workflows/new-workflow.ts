// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import type { WindowTab } from "@chariox/terminal-os-model"
import type { WorkflowSession } from "../data/workflow-session.js"

/** The Room a new workflow is created in: the focused Room's, or the one the person picked on the new workflow's canvas. */
export type WorkflowRoom = { readonly kernelId: KernelId; readonly id: string }

/** Whether the Room's machine answers now, so a workflow can be created in it. */
export const workflowRoomReady = (navigator: Navigator, room: WorkflowRoom): boolean => navigator.kernels.get().byId[room.kernelId]?.link?.state === "ready"

/**
 * Creates a kernel workflow in `room`. The tab is returned as soon as the Room's own workflow session has the request; the
 * kernel's answer reaches the open window through that same session (its `creatingWorkflow`), so there is no extra link and
 * nothing to wait for.
 */
export async function newWorkflow(navigator: Navigator, room: WorkflowRoom, workflowsOf: (kernelId: KernelId, roomId: string) => WorkflowSession): Promise<WindowTab> {
  if (!workflowRoomReady(navigator, room)) throw new Error("This Room's machine is not reachable. Try again when it is back.")
  const workflows = workflowsOf(room.kernelId, room.id)
  // A Room window only shows once its workflows are loaded, so this wait is for a Room that is not on a Desk yet.
  if (workflows.state.get().phase === "loading") await workflows.refresh()
  const state = workflows.state.get()
  if (state.phase !== "ready" || !state.session) throw new Error(state.error || "This Room's workflows are not ready. Reopen the Room.")
  const names = new Set(state.session.workflows?.map(workflow => workflow.alias))
  let index = 1
  while (names.has(`workflow-${index}`)) index++
  const id = crypto.randomUUID(), title = `workflow-${index}`
  // A refusal is shown in the window that opens for this workflow.
  void workflows.design({ kind: "workflow_create", workflow: { id, alias: title } }).catch(() => {})
  return { id: "", kind: "workflow", title, kernel: room.kernelId, kernelName: navigator.kernels.get().byId[room.kernelId]?.name, roomId: room.id, workflowId: id }
}
