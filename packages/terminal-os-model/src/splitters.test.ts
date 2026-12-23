// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"
import { splitPercentFromDrag, widthFromDrag } from "./splitters.js"

test("starting a splitter drag preserves its current position", () => {
  assert.equal(splitPercentFromDrag({
    startPercent: 47,
    startPointer: 376,
    currentPointer: 376,
    trackSize: 681,
  }), 47)
})

test("splitter drag follows pointer delta and remains within its limits", () => {
  assert.equal(splitPercentFromDrag({
    startPercent: 47,
    startPointer: 376,
    currentPointer: 410.05,
    trackSize: 681,
  }), 52)
  assert.equal(splitPercentFromDrag({ startPercent: 47, startPointer: 376, currentPointer: -500, trackSize: 681 }), 24)
  assert.equal(splitPercentFromDrag({ startPercent: 47, startPointer: 376, currentPointer: 1500, trackSize: 681 }), 76)
})

test("panel width follows horizontal drag and remains usable", () => {
  assert.equal(widthFromDrag({ startWidth: 238, startPointer: 238, currentPointer: 300, minimum: 170, maximum: 420 }), 300)
  assert.equal(widthFromDrag({ startWidth: 238, startPointer: 238, currentPointer: 0, minimum: 170, maximum: 420 }), 170)
  assert.equal(widthFromDrag({ startWidth: 238, startPointer: 238, currentPointer: 900, minimum: 170, maximum: 420 }), 420)
})
