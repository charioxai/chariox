// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { hasNestedHorizontalScroller, type ScrollNode } from "./room-canvas-wheel.js"

test("hasNestedHorizontalScroller avoids per-node array allocation and Array.prototype.includes on every wheel event", () => {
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
      assert.equal(hasNestedHorizontalScroller(leaf, null, () => "visible"), false)
    }
    const scrollable: ScrollNode = {
      parentElement: leaf,
      scrollWidth: 800,
      clientWidth: 400,
      scrollHeight: 400,
      clientHeight: 400,
      scrollLeft: 0,
      scrollTop: 0,
    }
    assert.equal(hasNestedHorizontalScroller(scrollable, null, () => "auto"), true)
    assert.equal(hasNestedHorizontalScroller(scrollable, null, () => "scroll"), true)
    assert.equal(hasNestedHorizontalScroller(scrollable, null, () => "overlay"), true)
    assert.equal(hasNestedHorizontalScroller(scrollable, null, () => "hidden"), false)
  } finally {
    Array.prototype.includes = origIncludes
  }
  assert.equal(includesCalls, 0, `expected 0 Array.prototype.includes allocations across 1000+ node checks, got ${includesCalls}`)
})
