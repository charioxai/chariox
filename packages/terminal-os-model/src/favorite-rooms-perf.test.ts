// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { ClientStorage, ClientStorageKey } from "@chariox/terminal-domain"
import { loadFavoriteRooms, saveFavoriteRooms, toggledFavoriteRoom } from "./favorite-rooms.js"

test("favorite-rooms avoids Array.includes and Array.filter allocations and shares the empty fallback", () => {
  const values = new Map<string, string>()
  const storage: ClientStorage = {
    read: <T>(key: ClientStorageKey<T>) => (values.has(key.name) ? key.parse(values.get(key.name)!) : undefined),
    write: (key, value) => { values.set(key.name, key.serialize(value)); return { saved: true } },
  }

  const originalIncludes = Array.prototype.includes
  const originalFilter = Array.prototype.filter

  let includesCalls = 0
  let filterCalls = 0

  Array.prototype.includes = function (this: unknown[], ...args: Parameters<typeof originalIncludes>) {
    includesCalls += 1
    return originalIncludes.apply(this, args)
  } as typeof Array.prototype.includes
  Array.prototype.filter = function (this: unknown[], ...args: Parameters<typeof originalFilter>) {
    filterCalls += 1
    return originalFilter.apply(this, args)
  } as typeof Array.prototype.filter

  try {
    const empty1 = loadFavoriteRooms(storage, "person-1")
    const empty2 = loadFavoriteRooms(storage, "person-2")
    assert.deepEqual(empty1, [])
    assert.equal(empty1, empty2)

    const added = toggledFavoriteRoom(["k1:r1", "k1:r2"], "k1:r3")
    assert.deepEqual(added, ["k1:r1", "k1:r2", "k1:r3"])
    const removed = toggledFavoriteRoom(added, "k1:r2")
    assert.deepEqual(removed, ["k1:r1", "k1:r3"])

    saveFavoriteRooms(storage, "person-1", removed)
    assert.deepEqual(loadFavoriteRooms(storage, "person-1"), ["k1:r1", "k1:r3"])

    assert.equal(includesCalls, 0)
    assert.equal(filterCalls, 0)
  } finally {
    Array.prototype.includes = originalIncludes
    Array.prototype.filter = originalFilter
  }
})
