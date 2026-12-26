// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { initialShellState, openWindow, type WindowTab } from "./index.js"
import { roomOpenViews, roomSiblings, withRoomViews } from "./room-catalog.js"

test("roomOpenViews, roomSiblings, and withRoomViews avoid flatMap/filter allocations", () => {
  let state = initialShellState()
  state = openWindow(state, { id: "w1", kind: "room", title: "Alpha", kernel: "k1", roomId: "r1", openViews: ["history", "browser"] })
  state = openWindow(state, { id: "w2", kind: "room", title: "Beta", kernel: "k1", roomId: "r2" })
  const probeTab = { id: "new-tab", title: "Alpha 2", kind: "room", kernel: "k1", roomId: "r1" } as WindowTab
  const openTab = { id: "t-open", title: "Alpha", kind: "room", openViews: ["files", "browser", "bogus"] } as WindowTab

  const origFlatMap = Array.prototype.flatMap
  const origFilter = Array.prototype.filter
  let allocCalls = 0
  Array.prototype.flatMap = function (this: unknown[], ...args: unknown[]) {
    allocCalls++
    return (origFlatMap as (...a: unknown[]) => unknown[]).apply(this, args)
  } as typeof Array.prototype.flatMap
  Array.prototype.filter = function (this: unknown[], ...args: unknown[]) {
    allocCalls++
    return (origFilter as (...a: unknown[]) => unknown[]).apply(this, args)
  } as typeof Array.prototype.filter
  let views: ReturnType<typeof roomOpenViews> = []
  let siblings: ReturnType<typeof roomSiblings> = []
  let enriched: WindowTab = probeTab
  try {
    views = roomOpenViews(openTab)
    siblings = roomSiblings(state, probeTab)
    enriched = withRoomViews(state, probeTab)
  } finally {
    Array.prototype.flatMap = origFlatMap
    Array.prototype.filter = origFilter
  }
  assert.deepEqual(views, ["browser", "files"])
  assert.equal(siblings.length, 1)
  assert.deepEqual(enriched.openViews, ["browser", "history"])
  assert.equal(allocCalls, 0)
})
