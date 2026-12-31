// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { toolCallTitle } from "./tool-call-title.js"

const dummyDisplay = { title: "wait", summary: "", icon: "clock" } as unknown as Parameters<typeof toolCallTitle>[0]
const waitRow = (ms: number, wokenBy: Record<string, unknown>) => ({
  tool: "chariox.wait",
  started_at_ms: 0,
  finished_at_ms: ms,
  woken_by: wokenBy,
})

test("row 3025: wait wake reasons distinguish machine removed, connection lost, and real agent wakes without 'lost source'", () => {
  assert.equal(
    toolCallTitle(dummyDisplay, waitRow(201_000, { kind: "machine_removed", source_id: "k/r/a" })),
    "Waited 3 min 21 s · machine removed",
  )
  assert.equal(
    toolCallTitle(dummyDisplay, waitRow(46_000, { kind: "connection_lost", source_id: "agent-1", label: "helper-b" })),
    "Waited 46 s · connection to helper-b lost",
  )
  assert.equal(
    toolCallTitle(dummyDisplay, waitRow(46_000, { kind: "connection_lost", source_id: "k/r/a", label: "worker-box" })),
    "Waited 46 s · connection to worker-box lost",
  )
  assert.equal(
    toolCallTitle(dummyDisplay, waitRow(46_000, { kind: "connection_lost", source_id: "k/r/a" })),
    "Waited 46 s · connection lost",
  )
  const genericLost = toolCallTitle(dummyDisplay, waitRow(15_000, { kind: "source_lost", source_id: "w1" }))
  assert.doesNotMatch(genericLost, /lost source/i)
  assert.equal(genericLost, "Waited 15 s · wait ended")
  assert.equal(
    toolCallTitle(dummyDisplay, waitRow(5_000, { kind: "peer_event", source_id: "k/r/a" })),
    "Waited 5 s · woken by another agent",
  )
})
