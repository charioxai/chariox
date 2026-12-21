// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { agentTaskStatus } from "./agent-task-status.js"

const blocked = (extra: Record<string, unknown> = {}) => ({ agent_work: [{ agent_id: "a", state: "blocked", reason: "Repeated invalid turn end", obligations: [], ...extra }] })

test("a blocked task says what unblocks it and the commands the kernel projected", () => {
  const status = agentTaskStatus(blocked({ unblock: { steps: "Open: wake-blk.", resume_command: "agent resume worker", cancel_command: "agent resume cancel worker" } }), "a")!
  assert.equal(status.state, "blocked")
  assert.equal(status.label, "BLOCKED: Repeated invalid turn end · Open: wake-blk. Resume: `agent resume worker`, cancel: `agent resume cancel worker`")
})

test("a blocked task without a projected way out keeps its plain label", () => {
  assert.equal(agentTaskStatus(blocked(), "a")!.label, "BLOCKED: Repeated invalid turn end")
  assert.equal(agentTaskStatus(blocked({ unblock: "x" }), "a")!.label, "BLOCKED: Repeated invalid turn end")
})
