// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { ClientStorage, ClientStorageKey } from "@chariox/terminal-domain"
import { forgetRoomPlaces, placeOfReader, readPanePlace, savePanePlace } from "./pane-place.js"

test("pane-place skips no-op storage writes and avoids find/filter allocations", () => {
  const values = new Map<string, string>()
  let writes = 0
  const store: ClientStorage = {
    read: <T>(key: ClientStorageKey<T>) => (values.has(key.name) ? key.parse(values.get(key.name)!) : undefined),
    write: (key, value) => {
      writes += 1
      values.set(key.name, key.serialize(value))
      return { saved: true }
    },
  }
  const address = { kernelId: "k1", roomId: "room-1", agentId: "agent-1" }

  const originalFind = Array.prototype.find
  const originalFilter = Array.prototype.filter

  let findCalls = 0
  let filterCalls = 0

  Array.prototype.find = function (this: unknown[], ...args: Parameters<typeof originalFind>) {
    findCalls += 1
    return originalFind.apply(this, args)
  } as typeof Array.prototype.find
  Array.prototype.filter = function (this: unknown[], ...args: Parameters<typeof originalFilter>) {
    filterCalls += 1
    return originalFilter.apply(this, args)
  } as typeof Array.prototype.filter

  try {
    // Saving "end" when nothing is stored for this pane must not write to storage.
    assert.equal(savePanePlace(store, "person-1", address, "end").saved, true)
    assert.equal(writes, 0)

    // Saving a new place writes once; repeating the exact latest place skips the duplicate write.
    assert.equal(savePanePlace(store, "person-1", address, { turnId: "t1", offset: 42 }).saved, true)
    assert.equal(writes, 1)
    assert.equal(savePanePlace(store, "person-1", address, { turnId: "t1", offset: 42 }).saved, true)
    assert.equal(writes, 1)

    assert.deepEqual(readPanePlace(store, "person-1", address), { turnId: "t1", offset: 42 })
    assert.deepEqual(placeOfReader(500, 24, [{ turnId: "a", top: -400, bottom: -50 }, { turnId: "b", top: -50, bottom: 200 }]), { turnId: "b", offset: 50 })

    // Saving "end" when stored removes the entry; saving "end" again is a no-op.
    assert.equal(savePanePlace(store, "person-1", address, "end").saved, true)
    assert.equal(writes, 2)
    assert.equal(savePanePlace(store, "person-1", address, "end").saved, true)
    assert.equal(writes, 2)

    assert.equal(forgetRoomPlaces(store, "person-1", "k1", "room-1").saved, true)
    assert.equal(writes, 2)

    assert.equal(findCalls, 0)
    assert.equal(filterCalls, 0)
  } finally {
    Array.prototype.find = originalFind
    Array.prototype.filter = originalFilter
  }
})
