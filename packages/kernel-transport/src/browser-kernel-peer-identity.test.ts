// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { createRelayKeypair, encryptRelayPayloadWithKeypair, type RelayKeypair } from "./relay-crypto.js"
import { BrowserKernelRequestCorrelation } from "./browser-kernel-request-correlation.js"
import { BrowserKernelRelayResponseHandler } from "./browser-kernel-relay-response-handler.js"
import { BrowserKernelRelayEventHandler } from "./browser-kernel-relay-event-handler.js"
import { BrowserKernelSubscriptionDirectory } from "./browser-kernel-subscription-directory.js"
import { BrowserKernelSubscriptionStore, type KernelSubscriptionState } from "./browser-kernel-subscriptions.js"

test("MP11 F1 unrelated E2E sender cannot consume a pending response", async (t) => {
  const client = await createRelayKeypair(), owner = await createRelayKeypair(), attacker = await createRelayKeypair()
  const pendingRequests = new BrowserKernelRequestCorrelation()
  t.after(() => pendingRequests.delete("request"))
  const received: unknown[] = []
  const input = {
    lane: "control" as const, requestId: "request", requestKind: "GetSessionState",
    relayPrivateKey: client.privateKey, relayDaemonPublicKey: owner.publicKeyBase64,
    timeoutMs: 5000, timeoutMessage: "timeout", resolve: (v: unknown) => received.push(v), reject: () => {},
  }
  pendingRequests.register(input)
  const handler = new BrowserKernelRelayResponseHandler({pendingRequests, logTransport: () => {}})
  await handler.handle({kind: "client_response", request_id: "request", error: null,
    encrypted_response: await encryptRelayPayloadWithKeypair(client.publicKeyBase64, attacker, '{"forged":true}')})
  assert.deepEqual(received, [])
  assert.equal(pendingRequests.count(), 1, "forged frame must preserve the honest response correlation")
  await handler.handle({kind: "client_response", request_id: "request", error: null,
    encrypted_response: await encryptRelayPayloadWithKeypair(client.publicKeyBase64, owner, '{"honest":true}')})
  assert.deepEqual(received, [{honest: true}])
})

test("MP11 F1 missing expected E2E identity fails closed", async (t) => {
  const client = await createRelayKeypair(), attacker = await createRelayKeypair()
  const pendingRequests = new BrowserKernelRequestCorrelation()
  t.after(() => pendingRequests.delete("unbound"))
  const received: unknown[] = []
  pendingRequests.register({lane: "control", requestId: "unbound", requestKind: "GetSessionState", relayPrivateKey: client.privateKey,
    timeoutMs: 5000, timeoutMessage: "timeout", resolve: v => received.push(v), reject: () => {}})
  const handler = new BrowserKernelRelayResponseHandler({pendingRequests, logTransport: () => {}})
  await handler.handle({kind: "client_response", request_id: "unbound", error: null,
    encrypted_response: await encryptRelayPayloadWithKeypair(client.publicKeyBase64, attacker, '{}')})
  assert.deepEqual(received, [])
  assert.equal(pendingRequests.count(), 1)
})

test("MP11 F2 unrelated E2E event cannot project or advance the cursor", async () => {
  const client = await createRelayKeypair(), owner = await createRelayKeypair(), attacker = await createRelayKeypair()
  const directory = new BrowserKernelSubscriptionDirectory(new BrowserKernelSubscriptionStore("synthetic", null))
  const subscription: KernelSubscriptionState = {key: "sub", scope: "session", sessionId: "session", attachmentId: "attachment", relaySubscriptionId: "sub", relayKeypair: null, lastReceivedEventId: null}
  directory.set(subscription)
  bindPeer(directory, subscription, client, owner.publicKeyBase64)
  const received: unknown[] = []
  const handler = new BrowserKernelRelayEventHandler({subscriptionDirectory: directory, subscriptionEnded: () => {}, emitKernelEvent: e => received.push(e), rejectPending: () => {}, logTransport: () => {}})
  const event = JSON.stringify({event: "transport_resumed", session_id: "session", resumed_from_event_id: 1})
  await handler.handle({kind: "client_event", subscription_id: "sub", event_id: 90,
    encrypted_event: await encryptRelayPayloadWithKeypair(client.publicKeyBase64, attacker, event)}, "event")
  assert.deepEqual(received, [])
  assert.equal(subscription.lastReceivedEventId, null)
  await handler.handle({kind: "client_event", subscription_id: "sub", event_id: 2,
    encrypted_event: await encryptRelayPayloadWithKeypair(client.publicKeyBase64, owner, event)}, "event")
  assert.equal(received.length, 1)
  assert.equal(subscription.lastReceivedEventId, 2)
})

test("MP11 F2 in-flight event cannot cross a different kernel binding", async () => {
  const client = await createRelayKeypair(), owner = await createRelayKeypair(), successor = await createRelayKeypair()
  const directory = new BrowserKernelSubscriptionDirectory(new BrowserKernelSubscriptionStore("synthetic", null))
  const subscription: KernelSubscriptionState = {key: "sub", scope: "session", sessionId: "session", attachmentId: "attachment", relaySubscriptionId: "sub", relayKeypair: null, lastReceivedEventId: null}
  directory.set(subscription)
  bindPeer(directory, subscription, client, owner.publicKeyBase64)
  let release!: (v: string) => void
  const gate = new Promise<string>(resolve => {release = resolve})
  let started!: () => void
  const ready = new Promise<void>(resolve => {started = resolve})
  const received: unknown[] = []
  const handler = new BrowserKernelRelayEventHandler({subscriptionDirectory: directory, subscriptionEnded: () => {}, emitKernelEvent: e => received.push(e), rejectPending: () => {}, logTransport: () => {}, decryptPayload: async () => {started(); return gate}})
  const pending = handler.handle({kind: "client_event", subscription_id: "sub", event_id: 2,
    encrypted_event: await encryptRelayPayloadWithKeypair(client.publicKeyBase64, owner, '{}')}, "event")
  await ready
  bindPeer(directory, subscription, await createRelayKeypair(), successor.publicKeyBase64)
  release(JSON.stringify({event: "transport_resumed", session_id: "session", resumed_from_event_id: 1}))
  await pending
  assert.deepEqual(received, [])
  assert.equal(subscription.lastReceivedEventId, null)
})

// Seed peer metadata through the existing public binding entry point so the
// regression also compiles on the baseline that does not yet store that key.
function bindPeer(directory: BrowserKernelSubscriptionDirectory, subscription: KernelSubscriptionState, pair: RelayKeypair, peer: string) {
  directory.bindRelay(subscription, pair, subscription.relaySubscriptionId)
  Object.assign(subscription, {relayDaemonPublicKey: peer})
}
