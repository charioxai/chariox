// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { createStore } from "./store.js"

test("createStore skips Set iteration when empty and preserves snapshot semantics for single and multiple listeners", () => {
  const store = createStore(0)
  const originalIter = Set.prototype[Symbol.iterator]
  let setIterCalls = 0
  Set.prototype[Symbol.iterator] = function (this: Set<unknown>) {
    setIterCalls += 1
    return originalIter.call(this)
  }
  try {
    store.update(n => n + 1)
    store.update(n => n + 1)
    assert.equal(setIterCalls, 0, `expected 0 Set iterations with 0 listeners, got ${setIterCalls}`)
  } finally {
    Set.prototype[Symbol.iterator] = originalIter
  }

  // Single-listener snapshot semantics: subscribing a second listener during notification
  // must not invoke the newly added listener in the same update.
  const seen: string[] = []
  let added = false
  const stopA = store.subscribe(() => {
    seen.push(`a:${store.get()}`)
    if (!added) {
      added = true
      store.subscribe(() => { seen.push(`b:${store.get()}`) })
    }
  })
  store.update(n => n + 1)
  assert.deepEqual(seen, ["a:3"])
  store.update(n => n + 1)
  assert.deepEqual(seen, ["a:3", "a:4", "b:4"])
  stopA()
})
