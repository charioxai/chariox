// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import {
  BrowserKernelSubscriptionStore,
  type BrowserKernelSubscriptionStorage,
  type KernelSubscriptionState,
} from "./browser-kernel-subscriptions.js"

function makeState(overrides: Partial<KernelSubscriptionState> = {}): KernelSubscriptionState {
  return {
    key: "session:session-1:attachment-1",
    sessionId: "session-1",
    attachmentId: "attachment-1",
    scope: "session",
    relaySubscriptionId: "relay-sub-1",
    relayKeypair: null,
    lastReceivedEventId: 42,
    ...overrides,
  }
}

test("BrowserKernelSubscriptionStore skips redundant JSON.stringify and sessionStorage writes for unchanged cursors", () => {
  const values = new Map<string, string>()
  let setCalls = 0
  let failNextSet = false
  const storage: BrowserKernelSubscriptionStorage = {
    getItem: (key) => values.get(key) ?? null,
    setItem: (key, value) => {
      setCalls += 1
      if (failNextSet) {
        failNextSet = false
        throw new Error("quota exceeded")
      }
      values.set(key, value)
    },
    removeItem: (key) => {
      values.delete(key)
    },
  }

  const store = new BrowserKernelSubscriptionStore("chariox.kernel.transport.k1", storage)
  const state = makeState()

  const origStringify = JSON.stringify
  let stringifyCalls = 0
  JSON.stringify = ((...args: Parameters<typeof JSON.stringify>) => {
    stringifyCalls += 1
    return origStringify(...args)
  }) as typeof JSON.stringify

  try {
    for (let i = 0; i < 10; i += 1) store.persist(state)
    assert.equal(setCalls, 1, "unchanged cursor must write to sessionStorage once")
    assert.equal(stringifyCalls, 1, "unchanged cursor must serialize once")

    state.lastReceivedEventId = 43
    store.persist(state)
    store.persist(state)
    assert.equal(setCalls, 2, "cursor advance must persist once")
    assert.equal(store.read(state.key)?.lastReceivedEventId, 43)

    // clear() invalidates cached entry so re-persisting the same cursor writes again.
    store.clear(state.key)
    store.persist(state)
    assert.equal(setCalls, 3, "persist after clear() must write again")
    assert.equal(store.read(state.key)?.lastReceivedEventId, 43)

    // Failed storage write must not poison the dedup cache.
    state.lastReceivedEventId = 44
    failNextSet = true
    store.persist(state)
    assert.equal(store.read(state.key)?.lastReceivedEventId, 43)
    store.persist(state)
    assert.equal(setCalls, 5, "retry after failed setItem must write again")
    assert.equal(store.read(state.key)?.lastReceivedEventId, 44)
  } finally {
    JSON.stringify = origStringify
  }
})
