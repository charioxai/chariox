// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"
import { setAgentParentRequest } from "./agent-parent.js"

test("moving an agent under another uses the shared SetAgentParent request, and none makes it a Room agent", () => {
  assert.deepEqual(setAgentParentRequest("room", "lane", "successor"), { SetAgentParent: { session_id: "room", agent_id: "lane", parent_agent_id: "successor" } })
  assert.deepEqual(setAgentParentRequest("room", "lane", null), { SetAgentParent: { session_id: "room", agent_id: "lane", parent_agent_id: null } })
})
