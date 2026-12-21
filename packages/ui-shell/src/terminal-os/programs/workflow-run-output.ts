// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What each node's agent answered in a workflow run, as console entries. The classic console
// draws an agent's transcript from the terminal session runtime, which this window does not
// run; the kernel also records each node run's answer on the run, so that is shown instead.
import type { RuntimeSessionSummary } from "@chariox/kernel-transport/runtime-types"
import type { WorkflowKernelLogEntry } from "../../workflow-kernel-log.js"

const text = (value: unknown): string => (typeof value === "string" ? value.trim() : "")

export function nodeRunOutputs(sessions: readonly RuntimeSessionSummary[], sessionId: string): readonly WorkflowKernelLogEntry[] {
  let session: RuntimeSessionSummary | undefined
  for (let i = 0; i < sessions.length; i++) {
    const candidate = sessions[i]!
    if (candidate.id === sessionId) {
      session = candidate
      break
    }
  }
  const runs = session?.workflow_runs
  if (!runs || runs.length === 0) return []
  const out: WorkflowKernelLogEntry[] = []
  for (let i = 0; i < runs.length; i++) {
    const run = runs[i]!
    const nodeRuns = run.node_runs
    if (!nodeRuns || nodeRuns.length === 0) continue
    for (let j = 0; j < nodeRuns.length; j++) {
      const nodeRun = nodeRuns[j]!
      const answer = text(nodeRun.completion?.output?.message)
      if (answer === "") continue
      const summary = text(nodeRun.completion?.summary) || text(nodeRun.summary)
      out.push({
        id: `node-output:${run.id}:${nodeRun.id}`,
        atMs: nodeRun.completed_at_ms ?? nodeRun.started_at_ms ?? nodeRun.created_at_ms ?? 0,
        source: "terminal_output",
        event: "node_output",
        label: "output",
        detail: summary && summary !== answer ? `${answer} — ${summary}` : answer,
        sessionId,
        agentId: nodeRun.agent_id ?? null,
        providerRunId: nodeRun.provider_run_id ?? null,
        workflowRunId: run.id,
        runtimeInstanceId: run.runtime_instance_id ?? null,
        payload: nodeRun.completion?.output ?? null,
      })
    }
  }
  return out
}
