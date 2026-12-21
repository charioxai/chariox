// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { workflowConsoleProjection } from "../../workflow-console-model.js"
import type { RuntimeSessionSummary, RuntimeWorkflowSummary } from "@chariox/kernel-transport/runtime-types"
import type { WorkflowKernelLogEntry } from "../../workflow-kernel-log.js"
import { nodeRunOutputs } from "../programs/workflow-run-output.js"

/** Keep the classic console's event projection and the kernel's persisted node answers. */
export function workflowLogs(session: RuntimeSessionSummary, workflow: RuntimeWorkflowSummary, logs: readonly WorkflowKernelLogEntry[]): readonly WorkflowKernelLogEntry[] {
  const ids = new Set<string>()
  const providers = new Set<string>()
  const workflowRuns = session.workflow_runs
  if (workflowRuns) {
    for (let i = 0; i < workflowRuns.length; i++) {
      const run = workflowRuns[i]!
      if (run.workflow_id !== workflow.id) continue
      ids.add(run.id)
      const nodeRuns = run.node_runs
      if (!nodeRuns) continue
      for (let j = 0; j < nodeRuns.length; j++) {
        const providerRunId = nodeRuns[j]!.provider_run_id
        if (providerRunId) providers.add(providerRunId)
      }
    }
  }
  const scoped: WorkflowKernelLogEntry[] = []
  for (let i = 0; i < logs.length; i++) {
    const entry = logs[i]!
    if (entry.workflowRunId ? ids.has(entry.workflowRunId) : Boolean(entry.providerRunId && providers.has(entry.providerRunId))) {
      scoped.push(entry)
    }
  }
  const projection = workflowConsoleProjection(session, workflow, scoped)
  const combined: WorkflowKernelLogEntry[] = []
  for (let i = 0; i < projection.logs.length; i++) combined.push(projection.logs[i]!)
  const persisted = nodeRunOutputs([session], session.id)
  for (let i = 0; i < persisted.length; i++) {
    const entry = persisted[i]!
    if (entry.workflowRunId && ids.has(entry.workflowRunId)) combined.push(entry)
  }
  if (projection.finalOutput) combined.push(projection.finalOutput)
  combined.sort((a, b) => a.atMs - b.atMs || a.id.localeCompare(b.id))
  return combined
}
