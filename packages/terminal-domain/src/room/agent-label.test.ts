// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { agentDisplayName } from "./room-state.js"

test("an agent without an alias is named by its short reference, as the Room panel does, never its raw id", () => {
  assert.equal(agentDisplayName({ id: "agent-416b5bdd91f886898097bf2615b5e696", agent_ref: "387da897", alias: null }), "387da897")
  assert.equal(agentDisplayName({ id: "agent-1", agent_ref: "387da897", alias: "  reviewer " }), "reviewer")
  assert.equal(agentDisplayName({ id: "agent-1" }), "agent-1")
})
