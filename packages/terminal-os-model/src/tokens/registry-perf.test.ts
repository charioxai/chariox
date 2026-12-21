// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { layerDeclarations, structureDeclarations, tokenDeclarations } from "./registry.js"

test("tokenDeclarations, layerDeclarations, and structureDeclarations memoize immutable CSS strings", () => {
  // Warm up once before measuring steady-state calls.
  const firstTokens = tokenDeclarations()
  const firstLayers = layerDeclarations()
  const firstStructure = structureDeclarations()
  assert.ok(firstTokens.includes("--ink:"))
  assert.ok(firstLayers.includes("--z-modal:"))
  assert.ok(firstStructure.includes("--font-mono:"))

  const origMap = Array.prototype.map
  const origEntries = Object.entries
  let mapCalls = 0
  let entriesCalls = 0
  Array.prototype.map = function mapWrap<T, U>(this: T[], cb: (v: T, i: number, a: T[]) => U, thisArg?: unknown): U[] {
    mapCalls += 1
    return origMap.call(this, cb, thisArg) as U[]
  } as typeof Array.prototype.map
  Object.entries = ((value: object) => {
    entriesCalls += 1
    return origEntries(value)
  }) as typeof Object.entries

  try {
    for (let i = 0; i < 10; i += 1) {
      assert.strictEqual(tokenDeclarations(), firstTokens)
      assert.strictEqual(layerDeclarations(), firstLayers)
      assert.strictEqual(structureDeclarations(), firstStructure)
    }
    assert.equal(mapCalls, 0, "memoized declaration builders must not re-map immutable token lists")
    assert.equal(entriesCalls, 0, "memoized declaration builders must not re-run Object.entries()")
  } finally {
    Array.prototype.map = origMap
    Object.entries = origEntries
  }
})
