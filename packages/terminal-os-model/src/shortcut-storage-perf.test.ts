// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { ClientStorage, ClientStorageKey } from "@chariox/terminal-domain"
import { loadShortcutBindings, saveShortcutBindings } from "./shortcut-storage.js"
import { restoredShortcutBindings } from "./shortcuts.js"

test("shortcut-storage avoids Object.entries, Object.fromEntries, and Array.filter allocations", () => {
  const values: Record<string, string> = {}
  const storage: ClientStorage = {
    read: <T>(key: ClientStorageKey<T>) => (key.name in values ? key.parse(values[key.name]!) : undefined),
    write: (key, value) => { values[key.name] = key.serialize(value); return { saved: true } },
  }
  const custom = restoredShortcutBindings("mac", { addDesk: "Alt+Meta+D", nextDesk: "Alt+Meta+J" })

  const originalEntries = Object.entries
  const originalFromEntries = Object.fromEntries
  const originalFilter = Array.prototype.filter

  let entriesCalls = 0
  let fromEntriesCalls = 0
  let filterCalls = 0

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

  try {
    // Baseline calls made by shortcuts.ts helpers themselves (independent of shortcut-storage.ts).
    restoredShortcutBindings("mac", { addDesk: "Alt+Meta+D" })
    const baselineRestoredEntries = entriesCalls
    const baselineRestoredFromEntries = fromEntriesCalls

    entriesCalls = 0
    fromEntriesCalls = 0
    filterCalls = 0

    saveShortcutBindings(storage, "person-1", custom, "mac")
    const loaded = loadShortcutBindings(storage, "person-1", "mac")
    assert.equal(loaded.addDesk, "Alt+Meta+D")
    assert.equal(loaded.nextDesk, "Alt+Meta+J")

    // shortcut-storage.ts itself must add 0 Object.entries/Object.fromEntries/Array.filter calls
    // beyond defaultShortcutBindings (1 pair) + restoredShortcutBindings (baselineRestored*).
    assert.ok(entriesCalls <= baselineRestoredEntries + 1, `expected <= ${baselineRestoredEntries + 1} Object.entries calls, got ${entriesCalls}`)
    assert.ok(fromEntriesCalls <= baselineRestoredFromEntries + 1, `expected <= ${baselineRestoredFromEntries + 1} Object.fromEntries calls, got ${fromEntriesCalls}`)
    assert.equal(filterCalls, 0)
  } finally {
    Object.entries = originalEntries
    Object.fromEntries = originalFromEntries
    Array.prototype.filter = originalFilter
  }
})
