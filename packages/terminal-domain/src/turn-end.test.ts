// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { createStore } from "./store.js"
import type { AgentsState, AgentSummary } from "./navigator/agents-store.js"
import { kernelId } from "./navigator/test-support.js"
import { onTurnEnd, type TurnEnd } from "./turn-end.js"

const agent = (id: string, status: AgentSummary["status"]): AgentSummary => ({ kernelId: kernelId("k"), roomId: "r", id, agentRef: id, name: id, provider: null, model: null, role: "regular", status, working: status === "working", unread: false, hidden: false, location: null, slice: null, runsOnKernelId: null, createdAtMs: null, lastPromptAtMs: null })
const listed = (...agents: AgentSummary[]): AgentsState => ({ k: { r: agents } })

test("MP-08 a turn ends when a working agent is listed as anything else, once", () => {
  const store = createStore<AgentsState>(listed(agent("a", "working"), agent("b", "idle")))
  const ends: TurnEnd[] = []
  const ids = () => ends.map(end => end.agentId)
  const stop = onTurnEnd(store, end => ends.push(end))
  store.update(() => listed(agent("a", "working"), agent("b", "working")))
  assert.deepEqual(ids(), [])
  store.update(() => listed(agent("a", "unread"), agent("b", "working")))
  store.update(() => listed(agent("a", "idle"), agent("b", "working")))
  assert.deepEqual(ids(), ["a"])
  store.update(() => listed(agent("a", "idle"), agent("b", "error")))
  assert.deepEqual(ids(), ["a", "b"])
  stop()
  store.update(() => listed(agent("a", "working")))
  store.update(() => listed(agent("a", "idle")))
  assert.equal(ids().length, 2)
})

test("MP-08 an agent that leaves the list, or a list not yet read, is not a finished turn", () => {
  const store = createStore<AgentsState>(listed(agent("a", "working")))
  const ends: TurnEnd[] = []
  onTurnEnd(store, end => ends.push(end))
  store.update(() => ({}))
  store.update(() => listed(agent("a", "idle")))
  assert.equal(ends.length, 0)
})
