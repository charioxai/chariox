// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { nestedScrollCanConsume, type ScrollNode } from "./room-canvas-wheel.js"

test("nestedScrollCanConsume avoids per-node array allocation and Array.prototype.includes on every wheel event", () => {
  let leaf: ScrollNode | null = null
  for (let i = 0; i < 10; i += 1) {
    leaf = {
      parentElement: leaf,
      scrollWidth: 300,
      clientWidth: 300,
      scrollHeight: 400,
      clientHeight: 400,
      scrollLeft: 0,
      scrollTop: 0,
    }
  }

  let includesCalls = 0
  const origIncludes = Array.prototype.includes
  Array.prototype.includes = function <T>(this: T[], searchElement: T, fromIndex?: number): boolean {
    includesCalls += 1
    return origIncludes.call(this, searchElement, fromIndex)
  }
  try {
    for (let i = 0; i < 100; i += 1) {
      assert.equal(nestedScrollCanConsume(leaf, null, "y", 1, () => "visible"), false)
    }
    const scrollable: ScrollNode = {
      parentElement: leaf,
      scrollWidth: 300,
      clientWidth: 300,
      scrollHeight: 800,
      clientHeight: 400,
      scrollLeft: 0,
      scrollTop: 0,
    }
    assert.equal(nestedScrollCanConsume(scrollable, null, "y", 1, () => "auto"), true)
    assert.equal(nestedScrollCanConsume(scrollable, null, "y", -1, () => "scroll"), false)
    assert.equal(nestedScrollCanConsume(scrollable, null, "y", 1, () => "overlay"), true)
  } finally {
    Array.prototype.includes = origIncludes
  }
  assert.equal(includesCalls, 0, `expected 0 Array.prototype.includes allocations across 1000+ node checks, got ${includesCalls}`)
})
