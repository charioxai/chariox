// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { RuntimeWorkflowRunSummary } from "@chariox/kernel-transport/runtime-types"
import { WorkflowSessionStore } from "./workflow-session-store.js"

function makeRun(id: string, status: string): RuntimeWorkflowRunSummary {
  return {
    id,
    workflow_id: "wf-1",
    endpoint_id: "ep-1",
    entry_node_id: "node-1",
    status,
    created_at_ms: 1000,
    node_runs: [],
  }
}

test("Row 1576: WorkflowSessionStore never reverts a terminal Stopped run back to Running on a stale event or history merge", () => {
  const store = new WorkflowSessionStore(() => [])
  store.applySessionState("room-1", {
    id: "room-1",
    workflows: [{ id: "wf-1", nodes: [], edges: [], endpoints: [] }],
    workflow_runs: [makeRun("run-1", "Running")],
  })
  assert.equal(store.applyWorkflowRun("room-1", makeRun("run-1", "Stopped")), "changed")
  assert.equal(store.applyWorkflowRun("room-1", makeRun("run-1", "Running")), "unchanged")
  assert.equal(store.applyWorkflowRun("room-1", makeRun("run-1", "Paused")), "unchanged")
  assert.equal(store.mergeWorkflowRunHistory("room-1", [makeRun("run-1", "Running")]), "unchanged")
  assert.equal(store.findRouteSession("room-1")?.workflow_runs?.[0]?.status, "Stopped")
})
