// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { PublicSnapshot } from "../inventory/public-snapshot.js"
import type { KernelId } from "../platform/kernel-link.js"
import { applySnapshot, forgetKernelRooms, noRooms, pinnedOf, roomSummary, withPinned } from "./rooms-store.js"

test("rooms-store avoids intermediate map/filter/some/find allocations and skips no-op clones", () => {
  const k1 = "k1" as KernelId
  const snapshot: PublicSnapshot = {
    schema_version: 14,
    inventory_version: "v1",
    structural_version: "sv1",
    activity_revision: "ar1",
    projects: [
      { id: "p1", name: "Main", status: "active", pinned: true, pinned_at_ms: 100, created_at_ms: 50 },
      { id: "p2", name: "Old", status: "archived", created_at_ms: 40 },
    ],
    sessions: [
      {
        id: "r1",
        alias: "Alpha",
        created_at_ms: 200,
        project_id: "p1",
        pinned: true,
        pinned_at_ms: 150,
        agents: [
          { id: "a1", alias: "Planner", activity: { unread_idle_output: true } },
          { id: "a2", alias: "Builder", activity: { working: true } },
        ],
        workflows: [{ id: "w1", alias: "CI", activity: { working: true }, endpoints: [1, 2] }],
      },
      {
        id: "r2",
        alias: "Beta",
        created_at_ms: 300,
        agents: [{ id: "a3", alias: "Reviewer", activity: { error: true } }],
        workflows: [],
      },
    ],
  }

  const originalMap = Array.prototype.map
  const originalFilter = Array.prototype.filter
  const originalSome = Array.prototype.some
  const originalFind = Array.prototype.find

  let mapCalls = 0
  let filterCalls = 0
  let someCalls = 0
  let findCalls = 0

  Array.prototype.map = function (this: unknown[], ...args: Parameters<typeof originalMap>) {
    mapCalls += 1
    return originalMap.apply(this, args)
  } as typeof Array.prototype.map
  Array.prototype.filter = function (this: unknown[], ...args: Parameters<typeof originalFilter>) {
    // Exclude listableSessions() scanning snapshot.sessions in session-activity.ts.
    if (this !== snapshot.sessions) filterCalls += 1
    return originalFilter.apply(this, args)
  } as typeof Array.prototype.filter
  Array.prototype.some = function (this: unknown[], ...args: Parameters<typeof originalSome>) {
    someCalls += 1
    return originalSome.apply(this, args)
  } as typeof Array.prototype.some
  Array.prototype.find = function (this: unknown[], ...args: Parameters<typeof originalFind>) {
    findCalls += 1
    return originalFind.apply(this, args)
  } as typeof Array.prototype.find

  try {
    const state = applySnapshot(noRooms, k1, snapshot)
    assert.equal(state[k1]?.projects.length, 1)
    assert.equal(state[k1]?.rooms.length, 2)
    assert.equal(state[k1]?.rooms[0]?.id, "r1")
    assert.equal(state[k1]?.rooms[0]?.status, "working")
    assert.equal(state[k1]?.rooms[0]?.unreadAgentCount, 1)
    assert.equal(state[k1]?.rooms[1]?.status, "error")

    assert.equal(pinnedOf(state, k1, { kind: "room", id: "r1" }), true)
    assert.equal(pinnedOf(state, k1, { kind: "project", id: "p1" }), true)

    // No-op pin or missing target/kernel must not clone state.
    assert.equal(withPinned(state, k1, { kind: "room", id: "r1" }, true), state)
    assert.equal(withPinned(state, k1, { kind: "room", id: "missing" }, true), state)
    assert.equal(forgetKernelRooms(state, "other" as KernelId), state)

    const unpinned = withPinned(state, k1, { kind: "room", id: "r1" }, false)
    assert.notEqual(unpinned, state)
    assert.equal(pinnedOf(unpinned, k1, { kind: "room", id: "r1" }), false)

    const summary = roomSummary(k1, snapshot.sessions[0]!)
    assert.equal(summary.workflows[0]?.endpointCount, 2)

    assert.equal(mapCalls, 0)
    assert.equal(filterCalls, 0)
    assert.equal(someCalls, 0)
    assert.equal(findCalls, 0)
  } finally {
    Array.prototype.map = originalMap
    Array.prototype.filter = originalFilter
    Array.prototype.some = originalSome
    Array.prototype.find = originalFind
  }
})
