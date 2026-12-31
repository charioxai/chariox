// Authoritative classification of kernel `WorkflowRunStatus` (`apps/kernel/base/src/session/workflow_turns.rs`).
// Every variant is sorted once here; server helpers and the publication viewer share this map.
export type WorkflowRunStatusClass = "active" | "done" | "error"

export const WORKFLOW_RUN_STATUS_CLASSES = {
  created: "active",
  running: "active",
  waiting: "active",
  completing: "active",
  paused: "active",
  completed: "done",
  stopped: "done",
  failed: "error",
} as const satisfies Record<string, WorkflowRunStatusClass>

export function workflowRunStatusClass(status: string): WorkflowRunStatusClass | null {
  const key = status.trim().toLowerCase()
  return Object.prototype.hasOwnProperty.call(WORKFLOW_RUN_STATUS_CLASSES, key)
    ? WORKFLOW_RUN_STATUS_CLASSES[key as keyof typeof WORKFLOW_RUN_STATUS_CLASSES]
    : null
}

export function isTerminalWorkflowRunStatus(status: string): boolean {
  const kind = workflowRunStatusClass(status)
  return kind === "done" || kind === "error"
}

export function isFailureWorkflowRunStatus(status: string): boolean {
  return workflowRunStatusClass(status) === "error"
}
