// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import {
  BrowserKernelSubscriptionStore,
  sessionSubscriptionKey,
  subscriptionEventContext,
  type BrowserKernelSubscriptionStorage,
  type KernelSubscriptionState,
} from "./browser-kernel-subscriptions.js"

class MemoryStorage implements BrowserKernelSubscriptionStorage {
  readonly values = new Map<string, string>()

  getItem(key: string): string | null {
    return this.values.get(key) ?? null
  }

  setItem(key: string, value: string): void {
    this.values.set(key, value)
  }

  removeItem(key: string): void {
    this.values.delete(key)
  }
}

function subscription(overrides: Partial<KernelSubscriptionState> = {}): KernelSubscriptionState {
  return {
    key: "session:session-1:attachment-1",
    sessionId: "session-1",
    attachmentId: "attachment-1",
    scope: "session",
    relaySubscriptionId: "relay-subscription-1",
    relayKeypair: null,
    lastReceivedEventId: 42,
    ...overrides,
  }
}

test("browser kernel subscription store persists session resume cursors", () => {
  const storage = new MemoryStorage()
  const store = new BrowserKernelSubscriptionStore("chariox.kernel.transport.kernel-1", storage)
  const state = subscription()

  store.persist(state)

  assert.deepEqual(store.read(state.key), {
    sessionId: "session-1",
    attachmentId: "attachment-1",
    scope: "session",
    lastReceivedEventId: 42,
  })
  store.clear(state.key)
  assert.equal(store.read(state.key), null)
})

test("browser kernel subscription store skips Room list inventory subscriptions", () => {
  const storage = new MemoryStorage()
  const store = new BrowserKernelSubscriptionStore("chariox.kernel.transport.kernel-1", storage)

  store.persist(subscription({
    key: "room_list",
    scope: "room_list",
  }))

  assert.equal(storage.values.size, 0)
})

test("browser kernel subscription store ignores invalid persisted resume cursors", () => {
  const storage = new MemoryStorage()
  const store = new BrowserKernelSubscriptionStore("chariox.kernel.transport.kernel-1", storage)
  const key = "session:session-1:attachment-1"
  const storageKey = store.storageKey(key)

  storage.setItem(storageKey, JSON.stringify({
    sessionId: "session-1",
    attachmentId: "attachment-1",
    scope: "session",
    lastReceivedEventId: -1,
  }))
  assert.equal(store.read(key)?.lastReceivedEventId, null)

  storage.setItem(storageKey, JSON.stringify({
    sessionId: "session-1",
    attachmentId: "attachment-1",
    scope: "session",
    lastReceivedEventId: 1.5,
  }))
  assert.equal(store.read(key)?.lastReceivedEventId, null)

  storage.setItem(storageKey, JSON.stringify({
    sessionId: "session-1",
    attachmentId: "attachment-1",
    scope: "session",
    lastReceivedEventId: 0,
  }))
  assert.equal(store.read(key)?.lastReceivedEventId, 0)
})

test("browser kernel subscription helpers preserve session keys and event context", () => {
  const state = subscription()

  assert.equal(sessionSubscriptionKey("session-1", "attachment-1"), state.key)
  assert.deepEqual(subscriptionEventContext(state), {
    scope: "session",
    sessionId: "session-1",
    attachmentId: "attachment-1",
  })
})
