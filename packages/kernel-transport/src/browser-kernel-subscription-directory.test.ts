// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import type { RelayKeypair } from "./relay-crypto.js"
import {
  BrowserKernelSubscriptionStore,
  type BrowserKernelSubscriptionStorage,
  type KernelSubscriptionState,
} from "./browser-kernel-subscriptions.js"
import { BrowserKernelEventDispatcher } from "./browser-kernel-events.js"
import { BrowserKernelSubscriptionDirectory } from "./browser-kernel-subscription-directory.js"

test("subscription directory owns active and relay-id indexes", () => {
  const directory = new BrowserKernelSubscriptionDirectory(subscriptionStore())
  const first = sessionSubscription("session:a", "relay-a")
  const replacement = sessionSubscription("session:a", "relay-b")

  directory.set(first)
  directory.bindRelay(first, fakeRelayKeypair(), "sender")
  assert.equal(directory.get("session:a"), first)
  assert.equal(directory.getByRelayId("relay-a"), first)
  assert.equal(directory.isLive(first, true), true)

  directory.set(replacement)
  assert.equal(directory.get("session:a"), replacement)
  assert.equal(directory.getByRelayId("relay-a"), null)
  assert.equal(directory.getByRelayId("relay-b"), replacement)
})

test("subscription directory persists and clears session recovery state", () => {
  const storage = memoryStorage()
  const directory = new BrowserKernelSubscriptionDirectory(subscriptionStore(storage))
  const kept = sessionSubscription("session:kept", "relay-kept", "kept")
  const cleared = sessionSubscription("session:cleared", "relay-cleared", "cleared")

  directory.set(kept)
  directory.persist(kept)
  directory.set(cleared)
  directory.persist(cleared)

  assert.equal(directory.readStored("session:kept")?.lastReceivedEventId, 41)
  directory.clearSessionSubscriptionsExcept("session:kept")

  assert.equal(directory.get("session:kept"), kept)
  assert.equal(directory.get("session:cleared"), null)
  assert.equal(directory.readStored("session:kept")?.sessionId, "kept")
  assert.equal(directory.readStored("session:cleared"), null)
})

test("subscription directory unregisters dispatcher ownership and retires its pending state", () => {
  const dispatcher = new BrowserKernelEventDispatcher()
  const directory = new BrowserKernelSubscriptionDirectory(subscriptionStore(), {
    onAdded: (subscription) => dispatcher.registerOwner(subscription),
    onRemoved: (subscription) => dispatcher.unregisterOwner(subscription),
  })
  const subscription = sessionSubscription("session:owned", "relay-owned", "owned")
  dispatcher.add(() => {
    throw new Error("consumer failed")
  })
  directory.set(subscription)

  assert.throws(() => dispatcher.emit({ event: "heartbeat", session_id: "owned" }, {
    scope: "session",
    sessionId: "owned",
    attachmentId: "a1",
    eventId: 1,
  }, subscription), /consumer failed/)

  directory.clear(subscription.key)
  assert.throws(() => dispatcher.emit({ event: "heartbeat", session_id: "owned" }, {
    scope: "session",
    sessionId: "owned",
    attachmentId: "a1",
    eventId: 1,
  }, subscription), /kernel event owner not registered/)
})

test("subscription directory bounds recently unsubscribed relay IDs and clears reused IDs", () => {
  const directory = new BrowserKernelSubscriptionDirectory(subscriptionStore())
  for (let index = 0; index <= 256; index += 1) {
    directory.markUnsubscribePending(`relay-${index}`)
  }

  assert.equal(directory.wasRecentlyUnsubscribed("relay-0"), false)
  assert.equal(directory.wasRecentlyUnsubscribed("relay-256"), true)

  const subscription = sessionSubscription("session:reused", "relay-256")
  directory.set(subscription)
  directory.bindRelay(subscription, fakeRelayKeypair(), "sender", "relay-256")
  assert.equal(directory.wasRecentlyUnsubscribed("relay-256"), false)
})

test("subscription directory forgets retirement when an identity is bound again", () => {
  const directory = new BrowserKernelSubscriptionDirectory(subscriptionStore())
  const subscription = sessionSubscription("session:a", "relay-a")
  directory.set(subscription)
  directory.bindRelay(subscription, fakeRelayKeypair(), "sender")
  directory.clearRelayBinding(subscription)
  assert.equal(directory.wasRelayIdRetired("relay-a"), true)
  directory.bindRelay(subscription, fakeRelayKeypair(), "sender")
  assert.equal(directory.wasRelayIdRetired("relay-a"), false)
  assert.equal(directory.isLive(subscription, true), true)
})

test("subscription directory bounds retired identities during repeated attach and detach", () => {
  const directory = new BrowserKernelSubscriptionDirectory(subscriptionStore())
  for (let i = 0; i < 300; i++) {
    const subscription = sessionSubscription("session:a", `relay-${i}`)
    directory.set(subscription)
    directory.bindRelay(subscription, fakeRelayKeypair(), "sender")
    directory.clear(subscription.key)
  }
  assert.equal(directory.size, 0)
  assert.equal(directory.wasRelayIdRetired("relay-0"), false)
  assert.equal(directory.wasRelayIdRetired("relay-299"), true)
  assert.equal(directory.wasRelayIdRetired("unknown"), false)
})

function subscriptionStore(storage: BrowserKernelSubscriptionStorage = memoryStorage()): BrowserKernelSubscriptionStore {
  return new BrowserKernelSubscriptionStore("test", storage)
}

function sessionSubscription(key: string, relaySubscriptionId: string, sessionId = "s1"): KernelSubscriptionState {
  return {
    key,
    sessionId,
    attachmentId: "a1",
    scope: "session",
    relaySubscriptionId,
    relayKeypair: null,
    lastReceivedEventId: 41,
  }
}

function fakeRelayKeypair(): RelayKeypair {
  return {
    privateKey: {} as CryptoKey,
    publicKeyBase64: "public-key",
  }
}

function memoryStorage(): BrowserKernelSubscriptionStorage {
  const values = new Map<string, string>()
  return {
    getItem: (key) => values.get(key) ?? null,
    setItem: (key, value) => {
      values.set(key, value)
    },
    removeItem: (key) => {
      values.delete(key)
    },
  }
}


test("early binding waits share a deadline and stay bounded", async () => {
  const directory = new BrowserKernelSubscriptionDirectory(subscriptionStore())
  const first = directory.waitForRelayBinding("early")
  assert.ok(directory.waitForRelayBinding("early") === first)
  const waits = Array.from({ length: 63 }, (_, index) => directory.waitForRelayBinding(`unknown-${index}`))
  assert.equal(await directory.waitForRelayBinding("over-capacity"), null)
  const subscription = sessionSubscription("session:a", "early")
  directory.set(subscription)
  directory.bindRelay(subscription, fakeRelayKeypair(), "sender")
  assert.equal(await first, subscription)
  assert.equal(await directory.waitForRelayBinding("early"), subscription)
  assert.ok((await Promise.all(waits)).every(result => result === null))
})

test("subscription directory clearAll settles pending relay binding waits immediately and clears daemon keys on unbind", async () => {
  const directory = new BrowserKernelSubscriptionDirectory(subscriptionStore())
  const subA = sessionSubscription("session:a", "relay-a")
  const subB = sessionSubscription("session:b", "relay-b")
  directory.set(subA)
  directory.set(subB)
  directory.bindRelay(subA, fakeRelayKeypair(), "sender-a")
  directory.bindRelay(subB, fakeRelayKeypair(), "sender-b")

  directory.clearRelayBindingsFor([subA])
  assert.equal(subA.relayKeypair, null)
  assert.equal(subA.relayDaemonPublicKey, null)
  assert.equal(subB.relayDaemonPublicKey, "sender-b")

  directory.clearRelayBindings()
  assert.equal(subB.relayKeypair, null)
  assert.equal(subB.relayDaemonPublicKey, null)

  const started = performance.now()
  const pending = directory.waitForRelayBinding("pending-before-clear")
  directory.clearAll()
  assert.equal(await pending, null)
  assert.ok(performance.now() - started < 250, "clearAll settles pending waits immediately instead of waiting for the 500ms timeout")
})
