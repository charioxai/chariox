// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { ClientStorage, ClientStorageKey } from "../platform/client-storage.js"
import type { KernelId } from "../platform/kernel-link.js"
import { readNewRoomPicks, rememberPromptPicks } from "./new-room-picks.js"

test("new-room-picks avoids Object.fromEntries/flatMap allocations and skips no-op rememberPromptPicks writes", () => {
  const values = new Map<string, string>()
  let writes = 0
  const storage: ClientStorage = {
    read: <T>(key: ClientStorageKey<T>) => (values.has(key.name) ? key.parse(values.get(key.name)!) : undefined),
    write: (key, value) => {
      writes += 1
      values.set(key.name, key.serialize(value))
      return { saved: true }
    },
  }
  const k1 = "k1" as KernelId

  const originalFromEntries = Object.fromEntries
  const originalFlatMap = Array.prototype.flatMap

  let fromEntriesCalls = 0
  let flatMapCalls = 0

  Object.fromEntries = function (entries: Iterable<readonly [PropertyKey, unknown]>) {
    fromEntriesCalls += 1
    return originalFromEntries.call(Object, entries)
  } as typeof Object.fromEntries
  Array.prototype.flatMap = function (this: unknown[], ...args: Parameters<typeof originalFlatMap>) {
    flatMapCalls += 1
    return originalFlatMap.apply(this, args)
  } as typeof Array.prototype.flatMap

  try {
    rememberPromptPicks(storage, "p1", k1, { provider: "codex", model: "demo-model", mode: "build", permission: "yolo" })
    assert.equal(writes, 1)

    const loaded = readNewRoomPicks(storage, "p1")
    assert.equal(loaded.on, k1)
    assert.equal(loaded.picks?.provider, "codex")
    assert.equal(loaded.picks?.mode, "build")

    // Re-saving identical prompt picks on the same kernel must skip storage.write.
    rememberPromptPicks(storage, "p1", k1, { provider: "codex", model: "demo-model", mode: "build", permission: "yolo" })
    assert.equal(writes, 1)

    // Changing a field writes once.
    rememberPromptPicks(storage, "p1", k1, { provider: "codex", model: "gpt-0.1", mode: "build", permission: "yolo" })
    assert.equal(writes, 2)

    assert.equal(fromEntriesCalls, 0)
    assert.equal(flatMapCalls, 0)
  } finally {
    Object.fromEntries = originalFromEntries
    Array.prototype.flatMap = originalFlatMap
  }
})
