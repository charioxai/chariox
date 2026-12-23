// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { activitySummaryWorkLabel, listableSessions, sortedByCreation } from "./session-activity.js"

test("activitySummaryWorkLabel and listableSessions/sortedByCreation skip intermediate array allocations on fast paths", () => {
  const origFilter = Array.prototype.filter
  const origSort = Array.prototype.sort
  let filterCalls = 0
  let sortCalls = 0

  Array.prototype.filter = function filterWrap<T>(this: T[], cb: (v: T, i: number, a: T[]) => unknown, thisArg?: unknown): T[] {
    filterCalls += 1
    return origFilter.call(this, cb, thisArg) as T[]
  } as typeof Array.prototype.filter
  Array.prototype.sort = function sortWrap<T>(this: T[], compareFn?: (a: T, b: T) => number): T[] {
    sortCalls += 1
    return origSort.call(this, compareFn)
  } as typeof Array.prototype.sort

  try {
    assert.equal(activitySummaryWorkLabel({ working: true, active_prompt_count: 1, queued_prompt_count: 2 }), "working, 1 active prompt, 2 queued prompts")
    assert.equal(activitySummaryWorkLabel({ working: false, active_prompt_count: 0, queued_prompt_count: 0 }, "idle"), "idle")
    assert.equal(filterCalls, 0, "activitySummaryWorkLabel must format directly without .filter(Boolean).join()")

    assert.deepEqual(listableSessions([]), [])
    assert.deepEqual(listableSessions([{ id: "s1", status: "Active" }]), [{ id: "s1", status: "Active" }])
    assert.deepEqual(sortedByCreation([]), [])
    assert.deepEqual(sortedByCreation([{ id: "a1", created_at_ms: 1 }]), [{ id: "a1", created_at_ms: 1 }])
    assert.equal(sortCalls, 0, "empty and single-element inputs must skip .sort()")
  } finally {
    Array.prototype.filter = origFilter
    Array.prototype.sort = origSort
  }
})
