// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { rememberedWorkflowsOf } from "./room-workflows.js"

test("dataplane W3 a Room's workflows are remembered without its live questions, with its newest runs", () => {
  const runs = Array.from({ length: 30 }, (_, index) => ({ id: `run-${index}`, workflow_id: "w", status: "completed", created_at_ms: index }))
  const kept = rememberedWorkflowsOf({ id: "r", alias: "Room", agents: [{ id: "a", alias: "one", interactions: [{ id: "q" }], banners: ["b"] }], workflows: [{ id: "w", nodes: [] }], workflow_runs: runs, collaborators: [{ id: "c" }] })!
  assert.deepEqual(kept.agents, [{ id: "a", alias: "one" }])
  assert.equal((kept.workflow_runs as unknown[]).length, 20)
  assert.equal((kept.workflow_runs as { id: string }[])[0]!.id, "run-29", "the newest run first")
  assert.equal(kept.collaborators, undefined, "only what the workflow views draw is kept")
})

test("dataplane W3 a value that is not a Room's state, or too big to keep, is not remembered", () => {
  assert.equal(rememberedWorkflowsOf({ id: "r" }), undefined)
  assert.equal(rememberedWorkflowsOf({ workflows: [] }), undefined)
  assert.equal(rememberedWorkflowsOf({ id: "r", workflows: [{ id: "w", nodes: [{ id: "n", instructions: "x".repeat(600 * 1024) }] }] }), undefined)
})

// wfresponsible: after a reload the panel and the stripes draw from the remembered copy first, so who is responsible and what a run needs must be in it.
test("wfresponsible the remembered workflows keep who is responsible, the notice and each run's number, attention and outcome", () => {
  const responsible = { kind: "agent", kernel_id: "k", room_id: "r", agent_id: "a", label: "orch12" }
  const outcome = { kind: "failed", reason: "step_needs_help", detail: "resend the diff" }
  const kept = rememberedWorkflowsOf({ id: "r", workflows: [{ id: "w", responsible, responsible_notice: { kind: "agent_gone", label: "old" } }], workflow_runs: [{ id: "run", workflow_id: "w", number: 3, attention: true, outcome }] })!
  assert.deepEqual((kept.workflows as Record<string, unknown>[])[0]!.responsible, responsible)
  assert.deepEqual((kept.workflows as Record<string, unknown>[])[0]!.responsible_notice, { kind: "agent_gone", label: "old" })
  assert.deepEqual((kept.workflow_runs as Record<string, unknown>[])[0], { id: "run", workflow_id: "w", number: 3, attention: true, outcome })
})
