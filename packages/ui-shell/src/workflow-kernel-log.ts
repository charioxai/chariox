// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** One line of a workflow's kernel log, as the log panels and the run output read it. */
export type WorkflowKernelLogEntry = {
  readonly id: string
  readonly atMs: number
  readonly source: "kernel_event" | "terminal_output" | "user_prompt" | "workflow_run"
  readonly event: string
  readonly label: string
  readonly detail: string
  readonly sessionId: string | null
  readonly agentId: string | null
  readonly providerRunId: string | null
  readonly workflowRunId?: string | null
  readonly runtimeInstanceId?: string | null
  readonly payload: unknown
}
