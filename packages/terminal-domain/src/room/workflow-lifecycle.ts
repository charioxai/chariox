// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { RoomChange } from "../requests/room-lifecycle.js"

type WorkflowLifecycleOp =
  | { readonly kind: "workflow_update"; readonly workflow_id: string; readonly patch: { readonly alias: string } }
  | { readonly kind: "workflow_remove"; readonly workflow_id: string }

export async function changeWorkflow(workflowId: string, change: RoomChange, design: (operation: WorkflowLifecycleOp) => Promise<void>): Promise<{ readonly changed: true } | { readonly changed: false; readonly reason: string }> {
  if (change.kind === "archive") return { changed: false, reason: "This machine does not support archiving workflows." }
  try {
    await design(change.kind === "rename" ? { kind: "workflow_update", workflow_id: workflowId, patch: { alias: change.alias } } : { kind: "workflow_remove", workflow_id: workflowId })
    return { changed: true }
  } catch (error) {
    return { changed: false, reason: error instanceof Error ? error.message : String(error) }
  }
}
