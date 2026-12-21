// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"
import { hideAgentRequest, hideSubAgentsRequest } from "./agent-hide.js"

test("hiding and unhiding an agent use the shared HideAgent request", () => {
  assert.deepEqual(hideAgentRequest("room", "agent", true), { HideAgent: { session_id: "room", agent_id: "agent", hidden: true } })
  assert.deepEqual(hideAgentRequest("room", "agent", false), { HideAgent: { session_id: "room", agent_id: "agent", hidden: false } })
})

test("hiding and unhiding sub-agents use the shared HideSubAgents request", () => {
  assert.deepEqual(hideSubAgentsRequest("room", "agent", true), { HideSubAgents: { session_id: "room", agent_id: "agent", hidden: true } })
  assert.deepEqual(hideSubAgentsRequest("room", "agent", false), { HideSubAgents: { session_id: "room", agent_id: "agent", hidden: false } })
})
