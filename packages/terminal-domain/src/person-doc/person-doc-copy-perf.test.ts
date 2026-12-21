// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import {
  newPersonDocCopy,
  personDocOutgoing,
  receivePersonDocEntries,
  writePersonDoc,
} from "./person-doc-copy.js"

test("receivePersonDocEntries and personDocOutgoing fast-path empty deltas and caught-up cursors without scanning history", () => {
  let copy = newPersonDocCopy("person-1", "0000000000000001")
  const writes = Array.from({ length: 100 }, (_, i) => ({
    path: `appearance.overrides.original.tok-${i}`,
    value: `#${String(i).padStart(6, "0")}`,
  }))
  copy = writePersonDoc(copy, writes, 1000)
  const syncedCopy = {
    ...copy,
    cursors: { "kernel-a": { after: 100, sent: copy.sequence } },
  }

  const OriginalMap = globalThis.Map
  const origFilter = Array.prototype.filter
  let mapConstructions = 0
  let filterCalls = 0
  class CountingMap<K, V> extends OriginalMap<K, V> {
    constructor(entries?: readonly (readonly [K, V])[] | Iterable<readonly [K, V]> | null) {
      super(entries)
      mapConstructions += 1
    }
  }
  globalThis.Map = CountingMap as unknown as typeof Map
  Array.prototype.filter = function filterWrap<T>(this: T[], cb: (v: T, i: number, a: T[]) => unknown, thisArg?: unknown): T[] {
    filterCalls += 1
    return origFilter.call(this, cb, thisArg) as T[]
  } as typeof Array.prototype.filter

  try {
    const unchanged = receivePersonDocEntries(syncedCopy, "kernel-a", [], 2000)
    assert.strictEqual(unchanged, syncedCopy)
    assert.equal(mapConstructions, 0, "receivePersonDocEntries([]) must return immediately without indexing existing entries into a Map")

    const outgoing = personDocOutgoing(syncedCopy, "kernel-a")
    assert.deepEqual(outgoing, { after: 100, entries: [], upTo: syncedCopy.sequence })
    assert.equal(filterCalls, 0, "personDocOutgoing must return immediately when cursor.sent >= copy.sequence")
  } finally {
    globalThis.Map = OriginalMap
    Array.prototype.filter = origFilter
  }
})
