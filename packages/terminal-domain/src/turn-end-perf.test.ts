// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { createStore } from "./store.js"
import type { AgentsState, AgentSummary } from "./navigator/agents-store.js"
import { kernelId } from "./navigator/test-support.js"
import { onTurnEnd, type TurnEnd } from "./turn-end.js"

const agent = (id: string, status: AgentSummary["status"]): AgentSummary => ({
  kernelId: kernelId("k"),
  roomId: "r",
  id,
  agentRef: id,
  name: id,
  provider: null,
  model: null,
  role: "regular",
  status,
  working: status === "working",
  unread: false,
  hidden: false,
  location: null,
  slice: null,
  runsOnKernelId: null,
  createdAtMs: null,
  lastPromptAtMs: null,
})

test("onTurnEnd tracks transitions without Object.entries, flatMap, map, or JSON.stringify", () => {
  const store = createStore<AgentsState>({ k: { r: [agent("a", "working"), agent("b", "idle")] } })
  const ends: TurnEnd[] = []

  const origEntries = Object.entries
  const origFlatMap = Array.prototype.flatMap
  const origMap = Array.prototype.map
  const origStringify = JSON.stringify
  let entriesCalls = 0
  let flatMapCalls = 0
  let mapCalls = 0
  let stringifyCalls = 0
  Object.entries = function (...args: Parameters<typeof origEntries>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("turn-end.js:")) entriesCalls++
    return origEntries.apply(Object, args)
  } as typeof origEntries
  Array.prototype.flatMap = function (this: unknown, ...args: Parameters<typeof origFlatMap>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("turn-end.js:")) flatMapCalls++
    return origFlatMap.apply(this, args)
  } as typeof origFlatMap
  Array.prototype.map = function (this: unknown, ...args: Parameters<typeof origMap>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("turn-end.js:")) mapCalls++
    return origMap.apply(this, args)
  } as typeof origMap
  JSON.stringify = function (...args: Parameters<typeof origStringify>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("turn-end.js:")) stringifyCalls++
    return origStringify.apply(JSON, args)
  } as typeof origStringify

  const stop = onTurnEnd(store, end => ends.push(end))
  try {
    store.update(() => ({ k: { r: [agent("a", "unread"), agent("b", "working")] } }))
    store.update(() => ({ k: { r: [agent("a", "idle"), agent("b", "idle")] } }))
    assert.deepEqual(ends.map(e => e.agentId), ["a", "b"])
    assert.equal(entriesCalls, 0, "onTurnEnd should iterate state without Object.entries")
    assert.equal(flatMapCalls, 0, "onTurnEnd should iterate state without Array.prototype.flatMap")
    assert.equal(mapCalls, 0, "onTurnEnd should iterate agents without Array.prototype.map")
    assert.equal(stringifyCalls, 0, "onTurnEnd should key agents without JSON.stringify")
  } finally {
    stop()
    Object.entries = origEntries
    Array.prototype.flatMap = origFlatMap
    Array.prototype.map = origMap
    JSON.stringify = origStringify
  }
})
