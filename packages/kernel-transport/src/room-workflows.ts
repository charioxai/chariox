// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// Mirrors the OSS kernel-client room-workflows contract.
/** Protocol 491: public room-local inventory; independent of trigger admission. */
export type RoomWorkflowInventory = {
  session_id: string
  home_kernel_id: string
  revision: string
  workflow_count: number
  workflows: RoomWorkflowSummary[]
}
export type RoomWorkflowSummary = {
  workflow_id: string
  workflow_revision: number
  label: string
  state: "idle" | "running" | "paused" | "mixed"
  running_count: number
  paused_count: number
  queued_count: number
  runs: RoomWorkflowRunSummary[]
  endpoints: RoomWorkflowEndpointSummary[]
}
export type RoomWorkflowRunSummary = {
  created_before_ownership_tracking?: boolean
  run_id: string
  endpoint_id: string
  status: "Created" | "Running" | "Waiting" | "Completing" | "Paused" | "Completed" | "Failed" | "Stopped"
  can_pause: boolean
  can_resume: boolean
  can_stop: boolean
}
export type RoomWorkflowEndpointSummary = {
  endpoint_id: string
  label: string
  entry_node_id: string
  can_start: boolean
  start_disabled_reason?: string | null
}
export type RoomWorkflowRunAction = "pause" | "resume" | "stop"
export type RoomWorkflowRunsControlled = {
  inventory: RoomWorkflowInventory
  results: { run_id: string; outcome: "applied" | "unchanged" | "failed"; error?: string | null }[]
}


export const ROOM_WORKFLOWS_MIN_PROTOCOL = 491

export function roomWorkflowRows(inventory: RoomWorkflowInventory) {
  const rows: Array<{ readonly key: string; readonly workflow: RoomWorkflowSummary; readonly endpoint: RoomWorkflowEndpointSummary }> = []
  for (const workflow of inventory.workflows) {
    const prefix = `${workflow.workflow_id.length}:${workflow.workflow_id}|`
    for (const endpoint of workflow.endpoints) {
      rows.push({ key: `${prefix}${endpoint.endpoint_id}`, workflow, endpoint })
    }
  }
  return rows
}

export function roomWorkflowRunTargets(workflow: RoomWorkflowSummary, action: RoomWorkflowRunAction): string[] {
  const field = `can_${action}` as const
  const targets: string[] = []
  for (const run of workflow.runs) {
    if (run[field]) targets.push(run.run_id)
  }
  return targets
}

export function controlRoomWorkflowRunsRequest(sessionId: string, workflowId: string, action: RoomWorkflowRunAction, runIds: readonly string[]) {
  return { ControlRoomWorkflowRuns: { session_id: sessionId, workflow_id: workflowId, action, run_ids: [...runIds] } }
}

export function roomWorkflowInventoryPayload(value: unknown, sessionId?: string | null): RoomWorkflowInventory | null {
  if (!value || typeof value !== "object") return null
  const inventory = value as Partial<RoomWorkflowInventory>
  if (typeof inventory.session_id !== "string" || !inventory.session_id || (sessionId && inventory.session_id !== sessionId)
    || typeof inventory.home_kernel_id !== "string" || !inventory.home_kernel_id || typeof inventory.revision !== "string"
    || !Number.isInteger(inventory.workflow_count) || (inventory.workflow_count ?? -1) < 0 || !Array.isArray(inventory.workflows)) return null
  if (!inventory.workflows.every(workflow => workflow && typeof workflow.workflow_id === "string" && typeof workflow.label === "string"
    && Array.isArray(workflow.endpoints) && Array.isArray(workflow.runs)
    && workflow.endpoints.every(endpoint => endpoint && typeof endpoint.endpoint_id === "string" && typeof endpoint.label === "string" && typeof endpoint.can_start === "boolean")
    && workflow.runs.every(run => run && typeof run.run_id === "string" && typeof run.can_pause === "boolean" && typeof run.can_resume === "boolean" && typeof run.can_stop === "boolean"))) return null
  return inventory as RoomWorkflowInventory
}

// the restored union landed in main protocol 491; later main
// protocols retain it, older and non-integer versions do not prove it.
export function kernelSupportsRoomWorkflows(version: number | null | undefined): boolean {
  return typeof version === "number" && Number.isInteger(version) && version >= ROOM_WORKFLOWS_MIN_PROTOCOL
}
