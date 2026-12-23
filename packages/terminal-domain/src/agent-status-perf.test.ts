// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { roomActivityState, type AgentActivity } from "./agent-status.js"

test("roomActivityState scans in a single pass, exits early on working, and avoids Array.some allocations", () => {
  const originalSome = Array.prototype.some
  let someCalls = 0
  Array.prototype.some = function (this: unknown[], ...args: Parameters<typeof originalSome>) {
    someCalls += 1
    return originalSome.apply(this, args)
  } as typeof Array.prototype.some

  try {
    let yielded = 0
    function* stream(): Generator<AgentActivity> {
      yielded += 1
      yield { waiting: true }
      yielded += 1
      yield { working: true }
      yielded += 1
      yield { doneUnread: true }
    }
    assert.equal(roomActivityState(stream()), "working")
    assert.equal(yielded, 2)

    assert.equal(roomActivityState([{ waiting: true }, { doneUnread: true }]), "unread")
    assert.equal(roomActivityState([{ waiting: true }, {}]), "waiting")
    assert.equal(roomActivityState([{}, {}]), "idle")
    assert.equal(roomActivityState([]), "idle")

    assert.equal(someCalls, 0)
  } finally {
    Array.prototype.some = originalSome
  }
})
