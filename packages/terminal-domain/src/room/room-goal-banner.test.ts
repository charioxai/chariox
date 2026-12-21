// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { readRoomSnapshot } from "./room-state.js"

test("Row 1477 blocked goal banner projects why it blocked plus canonical goal id and revision", () => {
  const state = readRoomSnapshot(recordedSessionStateReply({
    agent_activity: {},
    session: {
      id: "room-1",
      owner_user_id: "user-owner",
      agents: [{ id: "agent-vfall", alias: "vfall", provider: "codex" }],
      agent_work: [
        {
          work_id: "task-goal-1",
          agent_id: "agent-vfall",
          revision: 14,
          state: "blocked",
          reason: "Provider overloaded (retried 3 times). Use Resume to retry, or Edit/Cancel.",
          goal: {
            id: "goal:task-goal-1",
            objective: "Keep shipping video latency fixes",
            paused: false,
          },
        },
        {
          work_id: "task-goal-done",
          agent_id: "agent-vfall",
          revision: 5,
          state: "completed",
          reason: "",
          goal: {
            id: "goal:task-goal-done",
            objective: "Completed earlier goal",
            paused: false,
          },
        },
      ],
    },
  }), "room-1")
  const agent = state.agents.find(entry => entry.id === "agent-vfall")
  assert.ok(agent, "agent present")
  const blocked = agent.banners.find(banner => banner.id === "goal:goal:task-goal-1") as
    | (typeof agent.banners[number] & { goal?: { id: string; revision: number; state: string; paused: boolean; reason?: string } })
    | undefined
  assert.ok(blocked, "blocked goal banner present")
  assert.equal(blocked.label, "/goal · BLOCKED")
  assert.equal(blocked.need, "Provider overloaded (retried 3 times). Use Resume to retry, or Edit/Cancel.")
  assert.deepEqual(blocked.goal, {
    id: "goal:task-goal-1",
    revision: 14,
    state: "blocked",
    paused: false,
    reason: "Provider overloaded (retried 3 times). Use Resume to retry, or Edit/Cancel.",
  })
  const done = agent.banners.find(banner => banner.id === "goal:goal:task-goal-done") as
    | (typeof agent.banners[number] & { goal?: { id: string; revision: number; state: string; paused: boolean } })
    | undefined
  assert.ok(done, "completed goal banner present")
  assert.deepEqual(done.goal, { id: "goal:task-goal-done", revision: 5, state: "completed", paused: false }, "completed goals remain inspectable with completed state")
})
