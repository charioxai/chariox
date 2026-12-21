// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { closeDeskWindow, deleteDesk, deskLabel } from "./desk-overview.js"
import type { WindowFrame } from "./window-tabs.js"

test("desk-overview avoids filter, findIndex, some, and sort allocations", () => {
  const desks = [{ id: "a" }, { id: "b" }, { id: "c" }]
  const windows: WindowFrame[] = [
    { id: "first", z: 40 },
    { id: "second", z: 41 },
    { id: "tie-early", z: 40 },
    { id: "minimized", z: 99, minimized: true },
    { id: "popped", z: 100 },
  ]

  const originalFilter = Array.prototype.filter
  const originalFindIndex = Array.prototype.findIndex
  const originalSome = Array.prototype.some
  const originalSort = Array.prototype.sort

  let filterCalls = 0
  let findIndexCalls = 0
  let someCalls = 0
  let sortCalls = 0

  Array.prototype.filter = function (this: unknown[], ...args: Parameters<typeof originalFilter>) {
    filterCalls += 1
    return originalFilter.apply(this, args)
  } as typeof Array.prototype.filter
  Array.prototype.findIndex = function (this: unknown[], ...args: Parameters<typeof originalFindIndex>) {
    findIndexCalls += 1
    return originalFindIndex.apply(this, args)
  } as typeof Array.prototype.findIndex
  Array.prototype.some = function (this: unknown[], ...args: Parameters<typeof originalSome>) {
    someCalls += 1
    return originalSome.apply(this, args)
  } as typeof Array.prototype.some
  Array.prototype.sort = function (this: unknown[], ...args: Parameters<typeof originalSort>) {
    sortCalls += 1
    return originalSort.apply(this, args)
  } as typeof Array.prototype.sort

  try {
    assert.equal(deskLabel(desks, "b"), "Desk 2")
    const deleted = deleteDesk(desks, "b", "b")
    assert.equal(deleted.activeDeskId, "c")
    assert.equal(deleted.desks.length, 2)

    const closed = closeDeskWindow(windows, "second", "second", frame => frame.id !== "popped")
    assert.equal(closed.windows.length, 4)
    assert.equal(closed.focusedWindowId, "first")

    const kept = closeDeskWindow(windows, "first", "tie-early", frame => frame.id !== "popped")
    assert.equal(kept.focusedWindowId, "first")

    assert.equal(filterCalls, 0)
    assert.equal(findIndexCalls, 0)
    assert.equal(someCalls, 0)
    assert.equal(sortCalls, 0)
  } finally {
    Array.prototype.filter = originalFilter
    Array.prototype.findIndex = originalFindIndex
    Array.prototype.some = originalSome
    Array.prototype.sort = originalSort
  }
})
