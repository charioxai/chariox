// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { readRoomSnapshot } from "./room-state.js"
import { clearWorkflowRunAttentionRequest, setWorkflowResponsibleRequest } from "@chariox/kernel-transport/workflow-requests"

// Owner247894: the run remains in Workflows; no automatic agent-pane row or card.
for (const outcome of [
  { kind: "failed", reason: "step_needs_help", detail: "resend the diff" },
  { kind: "failed", reason: "provider_failure", detail: "provider stopped" },
  { kind: "failed", reason: "run_stopped", detail: "" },
  { kind: "waiting", on: "provider_profile_usage_exhausted", node_id: "n1" },
  { kind: "waiting", on: "blocked_on_workspace_claim", node_id: "n1" },
]) test(`workflow ${JSON.stringify(outcome)} stays on the run without an automatic agent-pane row`, () => {
  const session = { id: "room", agents: [{ id: "a", alias: "builder", provider: "claude" }],
    workflows: [{ id: "w1", alias: "release", responsible: { kind: "person" }, nodes: [{ id: "n1", agent_id: "a" }], endpoints: [{ id: "e1", entry_node_id: "n1" }] }],
    workflow_runs: [{ id: "r3", workflow_id: "w1", endpoint_id: "e1", entry_node_id: "n1", number: 3, status: outcome.kind, attention: true, outcome }],
  }
  const before = structuredClone(session)
  const projected = readRoomSnapshot(recordedSessionStateReply({ replaceSession: session, agent_activity: {} }), "room")
  assert.deepEqual(projected.agents[0]!.banners, [])
  assert.deepEqual(projected.interactions, [])
  assert.deepEqual(projected.operationStatuses, [])
  assert.deepEqual(session, before, "display never settles or changes the run")
})

test("wfresponsible the requests carry the shapes the kernel reads", () => {
  assert.deepEqual(setWorkflowResponsibleRequest("room", "w1", { kind: "agent", kernel_id: "k", room_id: "r", agent_id: "a" }), { SetWorkflowResponsible: { session_id: "room", workflow_ref: "w1", responsible: { kind: "agent", kernel_id: "k", room_id: "r", agent_id: "a" } } })
  assert.deepEqual(setWorkflowResponsibleRequest("room", "w1", { kind: "person" }), { SetWorkflowResponsible: { session_id: "room", workflow_ref: "w1", responsible: { kind: "person" } } })
  assert.deepEqual(clearWorkflowRunAttentionRequest("room", "r3"), { ClearWorkflowRunAttention: { session_id: "room", run_ref: "r3" } })
})
