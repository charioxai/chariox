// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import type { RelayKeypair } from "./relay-crypto.js"
import { BrowserKernelRequestCorrelation } from "./browser-kernel-request-correlation.js"
import {
  BrowserKernelSubscriptionStore,
  type BrowserKernelSubscriptionStorage,
  type KernelSubscriptionState,
} from "./browser-kernel-subscriptions.js"
import { BrowserKernelSubscriptionDirectory } from "./browser-kernel-subscription-directory.js"
import { BrowserKernelSubscriptionSender, roomListSubscribeTimeoutMs } from "./browser-kernel-subscription-sender.js"
import { BrowserKernelRelayEventHandler } from "./browser-kernel-relay-event-handler.js"

test("subscription sender binds relay keypair and sends relay subscribe frame", async () => {
  const harness = subscriptionSenderHarness()
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  const sent = harness.sender.send(subscription, 42)
  await waitForPendingRequest(harness.pendingRequests)

  harness.pendingRequests.take("request-1")?.resolve(undefined)
  await sent

  assert.equal(harness.directory.getByRelayId("relay-subscription-1"), subscription)
  assert.deepEqual(JSON.parse(harness.sentFrames[0] ?? "{}"), {
    kind: "client_subscribe",
    request_id: "request-1",
    subscription_id: "relay-subscription-1",
    target: {
      daemon_id: "daemon-1",
    },
    session_id: "session-1",
    attachment_id: "attachment-1",
    client_public_key: "public-key",
    resume_from_event_id: 42,
  })
  assert.equal(harness.logs[0]?.event, "relay_client_subscribe_send")
})

test("subscription sender sends Room list scope only for inventory subscriptions", async () => {
  const harness = subscriptionSenderHarness()
  const subscription = sessionSubscription({
    key: "room_list",
    sessionId: "__room_list__",
    attachmentId: "__room_list__",
    scope: "room_list",
  })
  harness.directory.set(subscription)
  const sent = harness.sender.send(subscription, null)
  await waitForPendingRequest(harness.pendingRequests)

  const pending = harness.pendingRequests.take("request-1")
  pending?.resolve(undefined)
  await sent

  assert.equal(JSON.parse(harness.sentFrames[0] ?? "{}").subscription_scope, "room_list")
  assert.deepEqual(harness.ensureEventSocketLanes, ["inventory_event"])
  assert.equal(pending?.lane, "inventory_event")
  // A subscribe lost while the kernel was unreachable fails fast so a fresh connection can take over.
  assert.equal(pending?.timeoutMs, roomListSubscribeTimeoutMs)
  assert.ok(roomListSubscribeTimeoutMs <= 5_000)
})

test("subscription sender keeps session subscriptions on event lane", async () => {
  const harness = subscriptionSenderHarness()
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  const sent = harness.sender.send(subscription, null)
  await waitForPendingRequest(harness.pendingRequests)

  const pending = harness.pendingRequests.take("request-1")
  pending?.resolve(undefined)
  await sent

  assert.deepEqual(harness.ensureEventSocketLanes, ["event"])
  assert.equal(pending?.lane, "event")
})

test("subscription sender clears relay binding on socket send failure", async () => {
  const harness = subscriptionSenderHarness({ socketSendError: new Error("socket closed") })
  const subscription = sessionSubscription()
  harness.directory.set(subscription)

  harness.directory.set(subscription)
  await assert.rejects(
    () => harness.sender.send(subscription, null),
    /socket closed/,
  )

  assert.equal(subscription.relayKeypair, null)
  assert.equal(harness.directory.getByRelayId("relay-subscription-1"), null)
  assert.equal(harness.logs.some((log) => log.event === "relay_client_subscribe_send"), false)
})

test("subscription sender rejects closed event socket before binding relay keypair", async () => {
  const harness = subscriptionSenderHarness({ socketReadyState: WebSocket.CLOSED })
  const subscription = sessionSubscription()
  harness.directory.set(subscription)

  harness.directory.set(subscription)
  await assert.rejects(
    () => harness.sender.send(subscription, null),
    /kernel event socket is not open/,
  )

  assert.equal(subscription.relayKeypair, null)
  assert.equal(harness.directory.getByRelayId("relay-subscription-1"), subscription)
  assert.equal(harness.pendingRequests.count(), 0)
  assert.equal(harness.sentFrames.length, 0)
})

test("subscription sender reacquires an open event socket after keypair creation", async () => {
  const keypair = deferred<RelayKeypair>()
  const harness = subscriptionSenderHarness({
    createRelayKeypair: () => keypair.promise,
  })
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  const sent = harness.sender.send(subscription, null)
  let settled = false
  const outcome = sent.then(
    () => {
      settled = true
      return null
    },
    (error) => {
      settled = true
      return error instanceof Error ? error : new Error(String(error))
    },
  )

  await waitFor(() => harness.sockets.length === 1)
  const initialSocket = harness.sockets[0]
  if (!initialSocket) {
    throw new Error("initial socket was not created")
  }
  initialSocket.readyState = WebSocket.CLOSED
  keypair.resolve(fakeRelayKeypair())

  await waitFor(() => harness.pendingRequests.count() > 0 || settled)
  const pending = harness.pendingRequests.take("request-1")
  pending?.resolve(undefined)
  const error = await outcome

  assert.equal(error, null)
  assert.ok(pending)
  assert.deepEqual(harness.ensureEventSocketLanes, ["event", "event"])
  assert.equal(harness.sockets.length, 2)
  assert.equal(harness.sockets[1]?.readyState, WebSocket.OPEN)
  assert.equal(harness.pendingRequests.count(), 0)
  assert.equal(harness.sentFrames.length, 1)
  assert.equal(subscription.relayKeypair?.publicKeyBase64, "public-key")
  assert.equal(harness.directory.getByRelayId("relay-subscription-1"), subscription)
})

test("subscription sender clears relay binding on subscribe rejection", async () => {
  const harness = subscriptionSenderHarness()
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  const sent = harness.sender.send(subscription, null)
  await waitForPendingRequest(harness.pendingRequests)

  harness.pendingRequests.take("request-1")?.reject(new Error("subscribe rejected"))

  await assert.rejects(sent, /subscribe rejected/)
  assert.equal(subscription.relayKeypair, null)
  assert.equal(harness.directory.getByRelayId("relay-subscription-1"), null)
})

// PCD-01 (live, orch10-cards): after a kernel restart the browser resubscribes with attachment ids the new kernel never had;
// the kernel answers attachment_not_found and the Room attaches again, so that answer is not a failed request.
test("a subscription to an attachment the kernel no longer has is an expected answer", async () => {
  const harness = subscriptionSenderHarness()
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  const sent = harness.sender.send(subscription, null)
  await waitForPendingRequest(harness.pendingRequests)
  const pending = harness.pendingRequests.take("request-1")!
  const expected = pending.expectedFailure
  assert.ok(typeof expected === "function" && expected("attachment `attachment-1` was not found", "attachment_not_found"))
  assert.ok(!expected("subscribe rejected", "invalid_request"), "other refusals stay failures")
  pending.reject(new Error("attachment `attachment-1` was not found"))
  await assert.rejects(sent)
})

test("subscription sender does not clear a replacement relay binding after an old rejection", async () => {
  const harness = subscriptionSenderHarness()
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  const sent = harness.sender.send(subscription, null)
  await waitForPendingRequest(harness.pendingRequests)

  const replacement = fakeRelayKeypair("replacement-key")
  harness.pendingRequests.take("request-1")?.reject(new Error("old subscribe rejected"))
  harness.directory.bindRelay(subscription, replacement, "sender")

  await assert.rejects(sent, /old subscribe rejected/)
  assert.equal(subscription.relayKeypair, replacement)
  assert.equal(harness.directory.getByRelayId("relay-subscription-1"), subscription)
})

function subscriptionSenderHarness(options: {
  readonly socketSendError?: Error
  readonly socketReadyState?: number
  readonly createRelayKeypair?: () => Promise<RelayKeypair>
} = {}): {
  readonly sender: BrowserKernelSubscriptionSender
  readonly pendingRequests: BrowserKernelRequestCorrelation
  readonly directory: BrowserKernelSubscriptionDirectory
  readonly sentFrames: string[]
  readonly ensureEventSocketLanes: string[]
  readonly sockets: MutableTestSocket[]
  readonly logs: Array<{ level: string; event: string; fields: Record<string, unknown> }>
} {
  const pendingRequests = new BrowserKernelRequestCorrelation()
  const directory = new BrowserKernelSubscriptionDirectory(
    new BrowserKernelSubscriptionStore("test", memoryStorage()),
  )
  const sentFrames: string[] = []
  const ensureEventSocketLanes: string[] = []
  const sockets: MutableTestSocket[] = []
  const logs: Array<{ level: string; event: string; fields: Record<string, unknown> }> = []
  return {
    pendingRequests,
    directory,
    sentFrames,
    ensureEventSocketLanes,
    sockets,
    logs,
    sender: new BrowserKernelSubscriptionSender({daemonPublicKey: () => "sender",
      ensureEventSocket: async (lane) => {
        ensureEventSocketLanes.push(lane)
        const socket: MutableTestSocket = {
          readyState: options.socketReadyState ?? WebSocket.OPEN,
          send: (frame: string) => {
            if (options.socketSendError) {
              throw options.socketSendError
            }
            sentFrames.push(frame)
          },
        }
        sockets.push(socket)
        return socket as unknown as WebSocket
      },
      requireRelayTarget: () => ({ daemon_id: "daemon-1" }),
      pendingRequests,
      subscriptionDirectory: directory,
      logTransport: (level, event, fields) => logs.push({ level, event, fields }),
      createRelayKeypair: options.createRelayKeypair ?? (async () => fakeRelayKeypair()),
      requestId: () => "request-1",
      relaySubscriptionId: () => "relay-subscription-1",
    }),
  }
}

type MutableTestSocket = {
  readyState: number
  send: (frame: string) => void
}

function sessionSubscription(input: Partial<KernelSubscriptionState> = {}): KernelSubscriptionState {
  return {
    key: input.key ?? "session:session-1:attachment-1",
    sessionId: input.sessionId ?? "session-1",
    attachmentId: input.attachmentId ?? "attachment-1",
    scope: input.scope ?? "session",
    relaySubscriptionId: input.relaySubscriptionId ?? "relay-subscription-1",
    relayKeypair: input.relayKeypair ?? null,
    lastReceivedEventId: input.lastReceivedEventId ?? null,
  }
}

function fakeRelayKeypair(publicKey = "public-key"): RelayKeypair {
  return {
    privateKey: {} as CryptoKey,
    publicKeyBase64: publicKey,
  }
}

async function waitForPendingRequest(pendingRequests: BrowserKernelRequestCorrelation): Promise<void> {
  for (let attempt = 0; attempt < 5; attempt += 1) {
    if (pendingRequests.count() > 0) {
      return
    }
    await Promise.resolve()
  }
}

function deferred<T>(): {
  readonly promise: Promise<T>
  readonly resolve: (value: T) => void
} {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((next) => {
    resolve = next
  })
  return { promise, resolve }
}

async function waitFor(predicate: () => boolean): Promise<void> {
  for (let attempt = 0; attempt < 20; attempt += 1) {
    if (predicate()) return
    await Promise.resolve()
  }
  throw new Error("condition was not reached")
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


test("removed subscriptions never publish a late encrypted binding", async () => {
  const keypair = deferred<RelayKeypair>()
  const harness = subscriptionSenderHarness({ createRelayKeypair: () => keypair.promise })
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  const sent = harness.sender.send(subscription, null)
  await waitFor(() => harness.sockets.length === 1)
  harness.directory.clear(subscription.key)
  harness.sockets[0]!.readyState = WebSocket.CLOSED
  keypair.resolve(fakeRelayKeypair())
  await assert.rejects(sent, /kernel subscription removed/)
  assert.deepEqual(harness.ensureEventSocketLanes, ["event"])
  assert.equal(harness.sentFrames.length, 0)
  assert.equal(harness.pendingRequests.count(), 0)
  assert.equal(harness.directory.getByRelayId(subscription.relaySubscriptionId), null)
})

test("late events after unsubscribe and unbound identities expire quietly", async () => {
  const harness = subscriptionSenderHarness()
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  const subscribed = harness.sender.send(subscription, null)
  await waitForPendingRequest(harness.pendingRequests)
  harness.pendingRequests.take("request-1")?.resolve(undefined)
  await subscribed

  const logs: Array<{ level: string; event: string; fields: Record<string, unknown> }> = []
  const handler = new BrowserKernelRelayEventHandler({
    subscriptionDirectory: harness.directory,
    subscriptionEnded: () => {},
    emitKernelEvent: () => assert.fail("unsubscribed event must not be delivered"),
    rejectPending: () => assert.fail("unsubscribed event must not reject pending work"),
    logTransport: (level, event, fields) => logs.push({ level, event, fields }),
    decryptPayload: async () => assert.fail("unsubscribed event must not be decrypted"),
  })

  harness.directory.clear(subscription.key)
  const unsubscribed = harness.sender.unsubscribe(subscription)
  await waitForPendingRequest(harness.pendingRequests)
  harness.pendingRequests.take("request-1")?.resolve(undefined)
  await unsubscribed

  await handler.handle(eventFrameFor(subscription.relaySubscriptionId), "event")
  await handler.handle(eventFrameFor("unknown-relay-subscription"), "event")

  assert.deepEqual(logs.map(({ level, event }) => [level, event]), [
    ["debug", "relay_event_retired_subscription"],
    ["debug", "relay_event_unbound_ignored"],
  ])
})

test("failed remote unsubscribe still retires its local receiver", async () => {
  const harness = subscriptionSenderHarness()
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  const subscribed = harness.sender.send(subscription, null)
  await waitForPendingRequest(harness.pendingRequests)
  harness.pendingRequests.take("request-1")?.resolve(undefined)
  await subscribed
  harness.directory.clear(subscription.key)

  const unsubscribed = harness.sender.unsubscribe(subscription)
  await waitForPendingRequest(harness.pendingRequests)
  harness.pendingRequests.take("request-1")?.reject(new Error("unsubscribe rejected"))
  await assert.rejects(unsubscribed, /unsubscribe rejected/)

  const logs: string[] = []
  const handler = new BrowserKernelRelayEventHandler({
    subscriptionDirectory: harness.directory,
    subscriptionEnded: () => {},
    emitKernelEvent: () => assert.fail("missing event must not be delivered"),
    rejectPending: () => assert.fail("missing event must not reject pending work"),
    logTransport: (_level, event) => logs.push(event),
    decryptPayload: async () => assert.fail("missing event must not be decrypted"),
  })
  await handler.handle(eventFrameFor(subscription.relaySubscriptionId), "event")

  assert.deepEqual(logs, ["relay_event_retired_subscription"])
})

test("send re-subscribes when directory liveness was lost on the same socket and clears boundSocket on unsubscribe", async () => {
  const harness = subscriptionSenderHarness()
  const subscription = sessionSubscription()
  harness.directory.set(subscription)

  const first = harness.sender.send(subscription, null)
  await waitForPendingRequest(harness.pendingRequests)
  harness.pendingRequests.take("request-1")?.resolve(undefined)
  await first
  assert.equal(harness.sentFrames.length, 1)

  // If the subscription lost its daemon public key (no longer live in directory), send() must not skip re-binding even on the same open socket.
  subscription.relayDaemonPublicKey = null
  const second = harness.sender.send(subscription, 5)
  await waitForPendingRequest(harness.pendingRequests)
  harness.pendingRequests.take("request-1")?.resolve(undefined)
  await second
  assert.equal(harness.sentFrames.length, 2, "non-live subscription re-subscribes on the same socket")
  assert.equal(harness.directory.isLive(subscription, true), true)

  // After a successful unsubscribe, a second unsubscribe is a no-op instead of sending a duplicate frame.
  const unsub = harness.sender.unsubscribe(subscription)
  await waitForPendingRequest(harness.pendingRequests)
  harness.pendingRequests.take("request-1")?.resolve(undefined)
  await unsub
  assert.equal(harness.sentFrames.length, 3)

  await harness.sender.unsubscribe(subscription)
  assert.equal(harness.sentFrames.length, 3, "completed unsubscribe detached the bound socket")
})

function eventFrameFor(subscriptionId: string) {
  return {
    kind: "client_event" as const,
    subscription_id: subscriptionId,
    event_id: 7,
    encrypted_event: {
      sender_public_key: "sender",
      nonce: "nonce",
      ciphertext: "ciphertext",
    },
  }
}
