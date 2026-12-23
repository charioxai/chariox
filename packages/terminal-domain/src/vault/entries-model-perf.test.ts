// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { VaultEntry } from "./entries.js"
import { VaultEntriesModel } from "./entries-model.js"

test("VaultEntriesModel avoids flatMap/map/filter allocations in show, delete, and activity", async () => {
  const model = new VaultEntriesModel({
    send: async (req: unknown) => {
      const action = (req as { OwnerVault?: { action: string } }).OwnerVault?.action
      if (action === "activity") {
        return { OwnerVault: { result: { action: "activity", id: "e1", events: [{ at_ms: 1000, event: "created" }] } } }
      }
      if (action === "delete") {
        return { OwnerVault: { result: { action: "deleted", id: "e1" } } }
      }
      throw new Error(`unexpected request: ${JSON.stringify(req)}`)
    },
  })

  const e1 = { id: "e1", name: "First", kind: "secret", createdAt: 1 } as unknown as VaultEntry
  const e2 = { id: "e2", name: "Second", kind: "secret", createdAt: 2 } as unknown as VaultEntry
  const e3 = { id: "e3", name: "Third", kind: "secret", createdAt: 3 } as unknown as VaultEntry

  let flatMapCalls = 0
  let mapCalls = 0
  let filterCalls = 0
  const origFlatMap = Array.prototype.flatMap
  const origMap = Array.prototype.map
  const origFilter = Array.prototype.filter

  Array.prototype.flatMap = function <U>(this: unknown[], ...args: Parameters<Array<unknown>["flatMap"]>): U[] {
    flatMapCalls += 1
    return origFlatMap.apply(this, args) as U[]
  }
  Array.prototype.map = function <U>(this: unknown[], ...args: Parameters<Array<unknown>["map"]>): U[] {
    mapCalls += 1
    return origMap.apply(this, args) as U[]
  }
  Array.prototype.filter = function <S>(this: unknown[], ...args: Parameters<Array<unknown>["filter"]>): S[] {
    filterCalls += 1
    return origFilter.apply(this, args) as S[]
  }

  try {
    model.show([e1, e2])
    model.show([e3, e2, e1])
    const ids = model.state.get().entries
    assert.deepEqual([ids[0]!.id, ids[1]!.id, ids[2]!.id], ["e1", "e2", "e3"])
    const events = await model.activity("e1")
    assert.deepEqual(events, [{ at: 1000, event: "created" }])
    const del = await model.delete("e1")
    assert.equal(del.ok, true)
    assert.equal(model.state.get().entries.length, 2)
    assert.equal(model.state.get().entries[0]!.id, "e2")
  } finally {
    Array.prototype.flatMap = origFlatMap
    Array.prototype.map = origMap
    Array.prototype.filter = origFilter
  }

  assert.equal(flatMapCalls, 0, "VaultEntriesModel.show must avoid Array.prototype.flatMap")
  assert.equal(mapCalls, 0, "VaultEntriesModel.show/activity must avoid Array.prototype.map")
  assert.equal(filterCalls, 0, "VaultEntriesModel.delete must avoid Array.prototype.filter")
})
