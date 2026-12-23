// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { canonicalChord } from "./reserved-keys.js"

test("canonicalChord normalizes chords in a single pass without nested filter/includes/map allocations", () => {
  const samples: Array<[string, string]> = [
    ["Shift+Control+a", "Control+Shift+A"],
    ["Meta+Alt+Control+Shift+k", "Control+Alt+Shift+Meta+K"],
    ["Alt+Meta++", "Alt+Meta++"],
    ["Shift+ArrowUp", "Shift+ArrowUp"],
    ["Meta+x", "Meta+X"],
    ["Control+Alt+Delete", "Control+Alt+Delete"],
    ["+", "+"],
  ]

  let filterCalls = 0
  let includesCalls = 0
  let mapCalls = 0
  const nativeFilter = Array.prototype.filter
  const nativeIncludes = Array.prototype.includes
  const nativeMap = Array.prototype.map
  Array.prototype.filter = function <T>(this: T[], ...args: Parameters<T[]["filter"]>) {
    filterCalls += 1
    return nativeFilter.apply(this, args as never)
  } as typeof Array.prototype.filter
  Array.prototype.includes = function <T>(this: T[], ...args: Parameters<T[]["includes"]>) {
    includesCalls += 1
    return nativeIncludes.apply(this, args as never)
  } as typeof Array.prototype.includes
  Array.prototype.map = function <T, U>(this: T[], ...args: Parameters<T[]["map"]>) {
    mapCalls += 1
    return nativeMap.apply(this, args as never) as U[]
  } as typeof Array.prototype.map

  try {
    for (const [input, expected] of samples) {
      assert.equal(canonicalChord(input), expected)
    }
    assert.equal(filterCalls, 0, `canonicalChord should not call Array.filter, got ${filterCalls}`)
    assert.equal(includesCalls, 0, `canonicalChord should not call Array.includes, got ${includesCalls}`)
    assert.equal(mapCalls, 0, `canonicalChord should not call Array.map, got ${mapCalls}`)
  } finally {
    Array.prototype.filter = nativeFilter
    Array.prototype.includes = nativeIncludes
    Array.prototype.map = nativeMap
  }
})
