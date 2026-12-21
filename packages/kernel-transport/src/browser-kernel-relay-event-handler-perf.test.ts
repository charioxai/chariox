// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import type { RelayKeypair } from "./relay-crypto.js"
import type { KernelEvent } from "./browser-kernel-events.js"
import {
  BrowserKernelSubscriptionStore,
  type KernelSubscriptionState,
} from "./browser-kernel-subscriptions.js"
import { BrowserKernelSubscriptionDirectory } from "./browser-kernel-subscription-directory.js"
import { BrowserKernelRelayEventHandler } from "./browser-kernel-relay-event-handler.js"
import type { RelayEventFrame } from "./browser-kernel-transport.js"

function fakeKeypair(): RelayKeypair {
  return {
    privateKey: {} as CryptoKey,
    publicKeyBase64: "client-pk",
  }
}

function makeFrame(eventId: number): RelayEventFrame {
  return {
    kind: "client_event",
    subscription_id: "relay-sub-perf",
    event_id: eventId,
    encrypted_event: {
      sender_public_key: "daemon-pk",
      nonce: `nonce-${eventId}`,
      ciphertext: `cipher-${eventId}`,
    },
  }
}

test("BrowserKernelRelayEventHandler enters decrypt immediately when uncontended and preserves FIFO order when queued", async () => {
  const store = new BrowserKernelSubscriptionStore("perf", null)
  const directory = new BrowserKernelSubscriptionDirectory(store)
  const subscription: KernelSubscriptionState = {
    key: "session:s1:a1",
    sessionId: "s1",
    attachmentId: "a1",
    scope: "session",
    relaySubscriptionId: "relay-sub-perf",
    relayKeypair: null,
    lastReceivedEventId: null,
  }
  directory.set(subscription)
  directory.bindRelay(subscription, fakeKeypair(), "daemon-pk")

  const delivered: number[] = []
  let decryptStarted = 0
  let releaseFirst!: () => void
  const firstGate = new Promise<void>((resolve) => { releaseFirst = resolve })

  const handler = new BrowserKernelRelayEventHandler({
    subscriptionDirectory: directory,
    emitKernelEvent: (_event, context) => {
      delivered.push(context.eventId ?? -1)
    },
    subscriptionEnded: () => {},
    rejectPending: () => {},
    logTransport: () => {},
    decryptPayload: async (_key, payload) => {
      decryptStarted += 1
      if (payload.nonce === "nonce-1") await firstGate
      return JSON.stringify({
        event: "transport_resumed",
        session_id: "s1",
        resumed_from_event_id: 0,
      } satisfies KernelEvent)
    },
  })

  // Uncontended bound event starts decrypt synchronously without extra Promise/microtask hops.
  const first = handler.handle(makeFrame(1), "event")
  assert.equal(decryptStarted, 1, "uncontended bound event must begin decrypt immediately without extra microtask hops")

  // Concurrent second event on the same subscription waits for the first in strict FIFO order.
  const second = handler.handle(makeFrame(2), "event")
  assert.equal(decryptStarted, 1, "second event must queue behind the in-flight first event")

  releaseFirst()
  await Promise.all([first, second])
  assert.deepEqual(delivered, [1, 2])
  assert.equal(subscription.lastReceivedEventId, 2)
})
