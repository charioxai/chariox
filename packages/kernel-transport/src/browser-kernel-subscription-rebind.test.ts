// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// real WebCrypto regression for stale encrypted bindings.
import test from "node:test"
import assert from "node:assert/strict"
import { BrowserKernelSubscriptionSender } from "./browser-kernel-subscription-sender.js"
import { BrowserKernelSubscriptionDirectory } from "./browser-kernel-subscription-directory.js"
import { BrowserKernelSubscriptionStore, type KernelSubscriptionState } from "./browser-kernel-subscriptions.js"
import { BrowserKernelRequestCorrelation } from "./browser-kernel-request-correlation.js"
import { BrowserKernelRelayEventHandler } from "./browser-kernel-relay-event-handler.js"
import { createRelayKeypair, encryptRelayPayload, encryptRelayPayloadWithKeypair } from "./relay-crypto.js"

test("old ciphertext cannot reject a replacement ACK; concurrent resumes send once", async () => {
 const directory = new BrowserKernelSubscriptionDirectory(new BrowserKernelSubscriptionStore("rebind-test", null))
 const pending = new BrowserKernelRequestCorrelation()
 const subscription: KernelSubscriptionState = { key: "session:s:a", sessionId: "s", attachmentId: "a", scope: "session", relaySubscriptionId: "old-binding", relayKeypair: null, lastReceivedEventId: 42 }
 directory.set(subscription)
 const oldPair = await createRelayKeypair()
 directory.bindRelay(subscription, oldPair, "sender")
 const {payload} = await encryptRelayPayload(oldPair.publicKeyBase64, JSON.stringify({event: "runtime_notices", notices: []}))
 directory.clearRelayBinding(subscription)
 const frames: {subscription_id: string; request_id: string; resume_from_event_id: number}[] = []
 const logs: string[] = []
 let next = 0
 const socket = {readyState: WebSocket.OPEN, send: (raw: string) => frames.push(JSON.parse(raw))} as unknown as WebSocket
 const sender = new BrowserKernelSubscriptionSender({daemonPublicKey: () => "sender",ensureEventSocket: async () => socket, requireRelayTarget: () => ({daemon_id: "kernel"}), pendingRequests: pending, subscriptionDirectory: directory, logTransport: (_l,e) => logs.push(e), requestId: () => `request-${++next}`})
 const handler = new BrowserKernelRelayEventHandler({subscriptionDirectory: directory, subscriptionEnded: () => {}, emitKernelEvent() {}, rejectPending: (m,l) => pending.rejectAll(m,l), logTransport: (_l,e) => logs.push(e)})
 const first = sender.send(subscription, 42)
 const second = sender.send(subscription, 42)
 const results = Promise.allSettled([first, second])
 try {
  while (!frames.length) await new Promise(resolve => setTimeout(resolve, 1))
  // Wait until both original competing key generations have completed.
  await new Promise(resolve => setTimeout(resolve, 30))
  await handler.handle({kind: "client_event", subscription_id: "old-binding", event_id: 43, encrypted_event: payload}, "event")
  for (const f of frames) pending.take(f.request_id)?.resolve(undefined)
  const outcomes = await results
  assert.equal(logs.filter(e => e === "relay_event_decrypt_failed").length, 0)
  assert.equal(frames.length, 1)
  assert.notEqual(frames[0]?.subscription_id, "old-binding")
  assert.equal(frames[0]?.resume_from_event_id, 42)
  assert.equal(subscription.lastReceivedEventId, 42)
  assert(outcomes.every(r => r.status === "fulfilled"))
  assert.equal(directory.getByRelayId("old-binding"), null)
  assert.equal(directory.getByRelayId(frames[0]!.subscription_id), subscription)
 } finally { pending.rejectAll("test cleanup"); await results }
})


test("encrypted events arriving before subscribe ACK reach the owner", async () => {
  const directory = new BrowserKernelSubscriptionDirectory(new BrowserKernelSubscriptionStore("early-event-test", null))
  const pending = new BrowserKernelRequestCorrelation()
  const subscription: KernelSubscriptionState = { key: "session:s:a", sessionId: "s", attachmentId: "a", scope: "session", relaySubscriptionId: "", relayKeypair: null, lastReceivedEventId: null }
  directory.set(subscription)
  const daemonPair = await createRelayKeypair()
  const delivered: number[] = [], warnings: string[] = []
  const handler = new BrowserKernelRelayEventHandler({ subscriptionDirectory: directory, subscriptionEnded: () => {},
    emitKernelEvent: (_event, context) => { if (context.eventId !== undefined) delivered.push(context.eventId) },
    rejectPending: (message, lane) => pending.rejectAll(message, lane),
    logTransport: (level, event) => { if (level === "warn") warnings.push(event) },
  })
  let delivery: Promise<void> | undefined
  const socket = { readyState: WebSocket.OPEN, send: (raw: string) => {
    const frame = JSON.parse(raw)
    delivery = (async () => {
      const payload = await encryptRelayPayloadWithKeypair(frame.client_public_key, daemonPair, JSON.stringify({ event: "runtime_notices", notices: [] }))
      await handler.handle({ kind: "client_event", subscription_id: frame.subscription_id, event_id: 1, encrypted_event: payload }, "event")
      assert.deepEqual(delivered, [1])
      pending.take(frame.request_id)?.resolve(undefined)
    })()
  } } as unknown as WebSocket
  const sender = new BrowserKernelSubscriptionSender({ daemonPublicKey: () => daemonPair.publicKeyBase64, ensureEventSocket: async () => socket,
    requireRelayTarget: () => ({ daemon_id: "kernel" }), pendingRequests: pending, subscriptionDirectory: directory,
    logTransport: () => {},
  })
  try {
    await sender.send(subscription, null)
    await delivery
    assert.deepEqual(delivered, [1])
    assert.deepEqual(warnings, [])
    assert.equal(subscription.lastReceivedEventId, 1)
  } finally { pending.rejectAll("test cleanup") }
})
