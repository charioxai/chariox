// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import {
  activeTabForFrame,
  floatingWindowIds,
  standaloneTabForFrame,
  type WindowFrame,
} from "./window-tabs.js"

test("activeTabForFrame, floatingWindowIds, and standaloneTabForFrame avoid intermediate array/entries allocations", () => {
  const standalone: WindowFrame = {
    id: "win-1",
    kind: "room",
    roomId: "r-1",
    x: 10,
    y: 20,
    w: 800,
    h: 600,
    float: { x: 0.1, y: 0.1, w: 0.5, h: 0.5 },
  }
  const tiled: WindowFrame = {
    id: "win-2",
    kind: "settings",
  }

  const origFilter = Array.prototype.filter
  const origMap = Array.prototype.map
  const origFind = Array.prototype.find
  const origEntries = Object.entries
  let filterCalls = 0
  let mapCalls = 0
  let findCalls = 0
  let entriesCalls = 0

  Array.prototype.filter = function filterWrap<T>(this: T[], cb: (v: T, i: number, a: T[]) => unknown, thisArg?: unknown): T[] {
    filterCalls += 1
    return origFilter.call(this, cb, thisArg) as T[]
  } as typeof Array.prototype.filter
  Array.prototype.map = function mapWrap<T, U>(this: T[], cb: (v: T, i: number, a: T[]) => U, thisArg?: unknown): U[] {
    mapCalls += 1
    return origMap.call(this, cb, thisArg) as U[]
  } as typeof Array.prototype.map
  Array.prototype.find = function findWrap<T>(this: T[], cb: (v: T, i: number, a: T[]) => unknown, thisArg?: unknown): T | undefined {
    findCalls += 1
    return origFind.call(this, cb, thisArg) as T | undefined
  } as typeof Array.prototype.find
  Object.entries = ((value: object) => {
    entriesCalls += 1
    return origEntries(value)
  }) as typeof Object.entries

  try {
    assert.strictEqual(activeTabForFrame(standalone), standalone)
    assert.equal(findCalls, 0, "activeTabForFrame on a standalone frame must return the frame directly without tabsForFrame().find()")

    const floating = floatingWindowIds([standalone, tiled])
    assert.deepEqual([...floating], ["win-1"])
    assert.equal(filterCalls, 0, "floatingWindowIds must populate the Set directly without .filter()")
    assert.equal(mapCalls, 0, "floatingWindowIds must populate the Set directly without .map()")

    const tab = standaloneTabForFrame(standalone)
    assert.deepEqual(tab, { id: "win-1", kind: "room", roomId: "r-1" })
    assert.equal(entriesCalls, 0, "standaloneTabForFrame must copy non-frame keys directly without Object.entries()")
  } finally {
    Array.prototype.filter = origFilter
    Array.prototype.map = origMap
    Array.prototype.find = origFind
    Object.entries = origEntries
  }
})
