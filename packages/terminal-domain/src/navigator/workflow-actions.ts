// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What the person does about a workflow's owner, from any view of its Room: one kernel request on the Room's kernel.
import type { RoomRef } from "../prompt-target.js"
import type { KernelId } from "../platform/kernel-link.js"
import { setWorkflowResponsibleRequest } from "@chariox/kernel-transport/workflow-requests"
import type { ResponsibleTarget } from "../room/workflow-responsible.js"

export interface WorkflowActions {
  /** Resolves once the kernel has confirmed; a target it refuses rejects with the kernel's reason. */
  setResponsible(room: RoomRef, workflowId: string, target: ResponsibleTarget): Promise<void>
}

export function startWorkflowActions(request: (kernelId: KernelId, request: Record<string, unknown>) => Promise<Record<string, unknown>>): WorkflowActions {
  return {
    async setResponsible(room, workflowId, target) {
      const response = await request(room.kernelId, setWorkflowResponsibleRequest(room.sessionId, workflowId, target))
      if (!("WorkflowResponsibleSet" in response)) throw new Error("The machine did not confirm the change. Refresh the Room.")
    },
  }
}
