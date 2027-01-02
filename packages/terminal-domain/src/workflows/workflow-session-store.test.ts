// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { WorkflowSessionStore } from "./workflow-session-store.js"

test("row 3210: WorkflowSessionStore preserves existing agents when a workflow mutation reply omits agents", () => {
  const store = new WorkflowSessionStore(() => [])
  store.applySessionState("r1", {
    id: "r1",
    alias: "Big Room",
    status: "Active",
    agents: [
      { id: "a1", alias: "One", provider: "codex" },
      { id: "a2", alias: "Two", provider: "codex" },
    ],
    workflows: [{ id: "wf-1", alias: "Old", nodes: [], edges: [], endpoints: [] }],
  })

  // Workflow mutation reply carries workflows without the Room's agent roster.
  store.applyKernelResponse({
    WorkflowAliased: {
      workflow: { id: "wf-1", alias: "Renamed", nodes: [], edges: [], endpoints: [] },
      session: {
        id: "r1",
        alias: "Big Room",
        status: "Active",
        workflows: [{ id: "wf-1", alias: "Renamed", nodes: [], edges: [], endpoints: [] }],
      },
    },
  }, "r1")

  const updated = store.findRouteSession("r1")
  assert.ok(updated)
  assert.equal(updated.workflows?.[0]?.alias, "Renamed")
  assert.deepEqual(
    updated.agents?.map(a => a.id),
    ["a1", "a2"],
    "omitting agents in a workflow mutation receipt must not clear the Room's agent roster",
  )
})
