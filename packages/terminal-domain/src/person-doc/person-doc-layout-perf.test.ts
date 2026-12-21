// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { ResolvedPersonDoc } from "@chariox/kernel-client/person-doc"
import { personLayoutWrites } from "./person-doc-layout.js"

test("personLayoutWrites avoids Object.keys, slice, map, filter, find, and flatMap allocations", () => {
  const doc: ResolvedPersonDoc = {
    themes: {},
    appearance: { overrides: {} },
    layout: {
      desktop: { dock: { apps: { rooms: { position: "a" }, files: { position: "b" }, browser: { position: "c" } } } },
      phone: { dock: { apps: {} } },
    },
  }

  let keysCalls = 0
  let sliceCalls = 0
  let mapCalls = 0
  let filterCalls = 0
  let findCalls = 0
  let flatMapCalls = 0

  const origKeys = Object.keys
  const origSlice = Array.prototype.slice
  const origMap = Array.prototype.map
  const origFilter = Array.prototype.filter
  const origFind = Array.prototype.find
  const origFlatMap = Array.prototype.flatMap

  Object.keys = ((obj: object) => {
    keysCalls += 1
    return origKeys(obj)
  }) as typeof Object.keys
  Array.prototype.slice = function (this: unknown[], ...args: Parameters<Array<unknown>["slice"]>) {
    sliceCalls += 1
    return origSlice.apply(this, args)
  }
  Array.prototype.map = function <U>(this: unknown[], ...args: Parameters<Array<unknown>["map"]>): U[] {
    mapCalls += 1
    return origMap.apply(this, args) as U[]
  }
  Array.prototype.filter = function <S>(this: unknown[], ...args: Parameters<Array<unknown>["filter"]>): S[] {
    filterCalls += 1
    return origFilter.apply(this, args) as S[]
  }
  Array.prototype.find = function (this: unknown[], ...args: Parameters<Array<unknown>["find"]>) {
    findCalls += 1
    return origFind.apply(this, args)
  } as typeof Array.prototype.find
  Array.prototype.flatMap = function <U>(this: unknown[], ...args: Parameters<Array<unknown>["flatMap"]>): U[] {
    flatMapCalls += 1
    return origFlatMap.apply(this, args) as U[]
  }

  try {
    // Normal dock move
    const moveWrites = personLayoutWrites(doc, {
      kind: "dock-keep",
      device: "desktop",
      app: "browser",
      index: 1,
      shown: ["rooms", "files", "browser"],
      positions: { rooms: "a", files: "b", browser: "c" },
    })
    assert.equal(moveWrites.length, 1)

    // Collision writeOut path (equal neighbour keys)
    const collisionWrites = personLayoutWrites(doc, {
      kind: "dock-keep",
      device: "desktop",
      app: "browser",
      index: 1,
      shown: ["rooms", "files", "browser"],
      positions: { rooms: "b", files: "b", browser: "c" },
    })
    assert.equal(collisionWrites.length, 6)

    // Fresh phone dock remove
    const removeWrites = personLayoutWrites(doc, {
      kind: "dock-remove",
      device: "phone",
      app: "files",
      shown: ["rooms", "files"],
    })
    assert.equal(removeWrites.length, 3)
  } finally {
    Object.keys = origKeys
    Array.prototype.slice = origSlice
    Array.prototype.map = origMap
    Array.prototype.filter = origFilter
    Array.prototype.find = origFind
    Array.prototype.flatMap = origFlatMap
  }

  assert.equal(keysCalls, 0, "personLayoutWrites must avoid Object.keys allocations")
  assert.equal(sliceCalls, 0, "personLayoutWrites must avoid Array.prototype.slice allocations")
  assert.equal(mapCalls, 0, "personLayoutWrites must avoid Array.prototype.map allocations")
  assert.equal(filterCalls, 0, "personLayoutWrites must avoid Array.prototype.filter allocations")
  assert.equal(findCalls, 0, "personLayoutWrites must avoid Array.prototype.find allocations")
  assert.equal(flatMapCalls, 0, "writeOut must avoid Array.prototype.flatMap allocations")
})
