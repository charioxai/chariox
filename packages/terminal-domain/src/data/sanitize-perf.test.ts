// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { withoutSecretShapedFields } from "./sanitize.js"

test("withoutSecretShapedFields avoids Object.entries, Object.fromEntries, filter, and map allocations while stripping secret-shaped fields", () => {
  const originalEntries = Object.entries
  const originalFromEntries = Object.fromEntries
  const originalFilter = Array.prototype.filter
  const originalMap = Array.prototype.map

  let entriesCalls = 0
  let fromEntriesCalls = 0
  let filterCalls = 0
  let mapCalls = 0

  Object.entries = function (obj: object) {
    entriesCalls += 1
    return originalEntries.call(Object, obj)
  } as typeof Object.entries
  Object.fromEntries = function (entries: Iterable<readonly [PropertyKey, unknown]>) {
    fromEntriesCalls += 1
    return originalFromEntries.call(Object, entries)
  } as typeof Object.fromEntries
  Array.prototype.filter = function (this: unknown[], ...args: Parameters<typeof originalFilter>) {
    filterCalls += 1
    return originalFilter.apply(this, args)
  } as typeof Array.prototype.filter
  Array.prototype.map = function (this: unknown[], ...args: Parameters<typeof originalMap>) {
    mapCalls += 1
    return originalMap.apply(this, args)
  } as typeof Array.prototype.map

  try {
    const input = {
      id: "room-1",
      access_token: "nope",
      nested: {
        title: "Safe",
        apiKey: "nope",
        items: [
          { name: "a", password: "nope" },
          { name: "b", count: 3 },
        ],
      },
    }
    const cleaned = withoutSecretShapedFields(input)
    assert.deepEqual(cleaned, {
      id: "room-1",
      nested: {
        title: "Safe",
        items: [{ name: "a" }, { name: "b", count: 3 }],
      },
    })
    assert.notEqual(cleaned, input)

    assert.equal(entriesCalls, 0)
    assert.equal(fromEntriesCalls, 0)
    assert.equal(filterCalls, 0)
    assert.equal(mapCalls, 0)
  } finally {
    Object.entries = originalEntries
    Object.fromEntries = originalFromEntries
    Array.prototype.filter = originalFilter
    Array.prototype.map = originalMap
  }
})
