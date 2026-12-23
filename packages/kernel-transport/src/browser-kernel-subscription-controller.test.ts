// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import type { RelayKeypair } from "./relay-crypto.js"
import { BrowserKernelRequestCorrelation } from "./browser-kernel-request-correlation.js"
import {
  sessionSubscriptionKey,
  type BrowserKernelSubscriptionStorage,
  type KernelSubscriptionState,
} from "./browser-kernel-subscriptions.js"
import { BrowserKernelSubscriptionController } from "./browser-kernel-subscription-controller.js"
import { BrowserKernelRequestError } from "./browser-kernel-errors.js"

test("subscription controller reuses live session subscriptions", async () => {
  const harness = subscriptionControllerHarness({ eventSocketOpen: true })
  const subscription = sessionSubscription()
  harness.controller.directory.set(subscription)
  harness.controller.directory.bindRelay(subscription, harness.relayKeypair, "sender")

  await harness.controller.subscribeToKernelEvents("session-1", "attachment-1")

  assert.equal(harness.sentFrames.length, 0)
  assert.equal(harness.logs[0]?.event, "relay_client_subscribe_reused")
})

test("subscription controller resumes stored session cursors", async () => {
  const harness = subscriptionControllerHarness()
  harness.storage.setItem("test.session:session-1:attachment-1", JSON.stringify({
    sessionId: "session-1",
    attachmentId: "attachment-1",
    scope: "session",
    lastReceivedEventId: 42,
  }))

  const subscribed = harness.controller.subscribeToKernelEvents("session-1", "attachment-1")
  await waitForPendingRequest(harness.pendingRequests)
  harness.pendingRequests.take("request-1")?.resolve(undefined)
  await subscribed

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
  assert.equal(
    harness.controller.directory.get(sessionSubscriptionKey("session-1", "attachment-1"))?.lastReceivedEventId,
    42,
  )
})

test("subscription controller clears failed session subscribe instead of reusing stale binding", async () => {
  let socketSendError: Error | null = new Error("socket closed")
  const harness = subscriptionControllerHarness({
    eventSocketOpen: true,
    socketSendError: () => socketSendError,
  })

  await assert.rejects(
    () => harness.controller.subscribeToKernelEvents("session-1", "attachment-1"),
    /socket closed/,
  )
  assert.equal(harness.sentFrames.length, 0)
  assert.equal(
    harness.controller.directory.get(sessionSubscriptionKey("session-1", "attachment-1")),
    null,
  )
  assert.equal(harness.storage.getItem("test.session:session-1:attachment-1"), null)

  socketSendError = null
  const subscribed = harness.controller.subscribeToKernelEvents("session-1", "attachment-1")
  await waitForPendingRequest(harness.pendingRequests)
  harness.pendingRequests.take("request-1")?.resolve(undefined)
  await subscribed

  assert.equal(harness.sentFrames.length, 1)
  assert.equal(harness.logs.some((log) => log.event === "relay_client_subscribe_reused"), false)
})

test("subscription controller clears relay-rejected session subscribe from storage", async () => {
  const harness = subscriptionControllerHarness()

  const subscribed = harness.controller.subscribeToKernelEvents("session-1", "attachment-1")
  await waitForPendingRequest(harness.pendingRequests)
  harness.pendingRequests.take("request-1")?.reject(new Error("attachment rejected"))
  await assert.rejects(subscribed, /attachment rejected/)

  const key = sessionSubscriptionKey("session-1", "attachment-1")
  assert.equal(harness.controller.directory.get(key), null)
  assert.equal(harness.storage.getItem("test.session:session-1:attachment-1"), null)
})

test("subscription controller coalesces concurrent session subscribe attempts", async () => {
  const harness = subscriptionControllerHarness()

  const first = harness.controller.subscribeToKernelEvents("session-1", "attachment-1")
  const second = harness.controller.subscribeToKernelEvents("session-1", "attachment-1")
  await waitForPendingRequest(harness.pendingRequests)

  assert.equal(harness.sentFrames.length, 1)
  assert.equal(harness.pendingRequests.count(), 1)
  assert.equal(harness.logs.some((log) => log.event === "relay_client_subscribe_joined"), true)

  harness.pendingRequests.take("request-1")?.resolve(undefined)
  await Promise.all([first, second])
  assert.equal(harness.sentFrames.length, 1)
})

test("subscription controller does not join stale pending session subscribe after clear", async () => {
  const harness = subscriptionControllerHarness({
    requestIds: ["request-1", "request-2"],
    relaySubscriptionIds: ["relay-subscription-1", "relay-subscription-2"],
  })

  const first = harness.controller.subscribeToKernelEvents("session-1", "attachment-1")
  await waitForPendingCount(harness.pendingRequests, 1)
  harness.controller.clearSessionSubscriptions("session-1")
  const second = harness.controller.subscribeToKernelEvents("session-1", "attachment-1")
  await waitForPendingCount(harness.pendingRequests, 2)

  assert.equal(harness.sentFrames.length, 2)
  assert.deepEqual(harness.sentFrames.map((frame) => JSON.parse(frame).request_id), [
    "request-1",
    "request-2",
  ])
  assert.deepEqual(harness.sentFrames.map((frame) => JSON.parse(frame).subscription_id), [
    "relay-subscription-1",
    "relay-subscription-2",
  ])

  harness.pendingRequests.take("request-1")?.resolve(undefined)
  harness.pendingRequests.take("request-2")?.resolve(undefined)
  await Promise.all([first, second])
})

test("subscription controller keeps Room list inventory ephemeral", async () => {
  const harness = subscriptionControllerHarness()

  const subscribed = harness.controller.subscribeToRoomList()
  await waitForPendingRequest(harness.pendingRequests)
  harness.pendingRequests.take("request-1")?.resolve(undefined)
  await subscribed

  assert.equal(JSON.parse(harness.sentFrames[0] ?? "{}").subscription_scope, "room_list")
  assert.equal(harness.storage.getItem("test.room_list"), null)
})

test("subscription controller coalesces concurrent Room list inventory subscribes", async () => {
  const harness = subscriptionControllerHarness()

  const first = harness.controller.subscribeToRoomList()
  const second = harness.controller.subscribeToRoomList()
  await waitForPendingRequest(harness.pendingRequests)

  assert.equal(harness.sentFrames.length, 1)
  assert.equal(harness.pendingRequests.count(), 1)
  assert.equal(harness.logs.some((log) => log.event === "relay_client_subscribe_joined"), true)

  harness.pendingRequests.take("request-1")?.resolve(undefined)
  await Promise.all([first, second])
  assert.equal(harness.sentFrames.length, 1)
})

test("CR-10 Room list inventory subscribe is sent again when the relay replaced the kernel's socket", async () => {
  const harness = subscriptionControllerHarness({ requestIds: ["request-1", "request-2"] })

  const subscribed = harness.controller.subscribeToRoomList()
  await waitForPendingRequest(harness.pendingRequests)
  // The relay fails what it routed to the kernel's old socket the moment the kernel registers again.
  harness.pendingRequests.take("request-1")?.reject(new BrowserKernelRequestError({
    code: "target_disconnected",
    message: "target daemon disconnected from relay",
    retryable: true,
  }))
  for (let turn = 0; turn < 20 && harness.pendingRequests.count() === 0; turn += 1) {
    await new Promise(resolve => setImmediate(resolve))
  }
  harness.pendingRequests.take("request-2")?.resolve(undefined)

  await subscribed
  assert.equal(harness.sentFrames.length, 2)
})

test("subscription controller reuses live Room list inventory subscriptions", async () => {
  const harness = subscriptionControllerHarness({ eventSocketOpen: true })

  const subscribed = harness.controller.subscribeToRoomList()
  await waitForPendingRequest(harness.pendingRequests)
  harness.pendingRequests.take("request-1")?.resolve(undefined)
  await subscribed

  await harness.controller.subscribeToRoomList()

  assert.equal(harness.sentFrames.length, 1)
  assert.equal(harness.logs.some((log) => log.event === "relay_client_subscribe_reused"), true)
})

test("subscription controller requests a fresh Room list inventory baseline across reconnect", async () => {
  const harness = subscriptionControllerHarness({
    requestIds: ["request-1", "request-2"],
    relaySubscriptionIds: ["relay-subscription-1", "relay-subscription-2"],
  })

  const first = harness.controller.subscribeToRoomList()
  await waitForPendingRequest(harness.pendingRequests)
  harness.pendingRequests.take("request-1")?.resolve(undefined)
  await first

  const subscription = harness.controller.directory.get("room_list")
  assert.ok(subscription)
  subscription.lastReceivedEventId = 42
  harness.controller.directory.clearRelayBindings()

  const reconnected = harness.controller.subscribeToRoomList()
  await waitForPendingRequest(harness.pendingRequests)
  assert.deepEqual(JSON.parse(harness.sentFrames[1] ?? "{}"), {
    kind: "client_subscribe",
    request_id: "request-2",
    subscription_id: "relay-subscription-2",
    target: {
      daemon_id: "daemon-1",
    },
    session_id: "__room_list__",
    attachment_id: "__room_list__",
    client_public_key: "public-key",
    subscription_scope: "room_list",
    resume_from_event_id: null,
  })
  harness.pendingRequests.take("request-2")?.resolve(undefined)
  await reconnected
})

test("subscription controller joins a reconnect resubscribe instead of rebinding the subscription twice", async () => {
  const harness = subscriptionControllerHarness({ requestIds: ["request-1", "request-2", "request-3"] })

  const first = harness.controller.subscribeToRoomList()
  await waitForPendingRequest(harness.pendingRequests)
  harness.pendingRequests.take("request-1")?.resolve(undefined)
  await first
  const subscription = harness.controller.directory.get("room_list")
  assert.ok(subscription)
  harness.controller.directory.clearRelayBindings()

  // The reconnect controller resubscribes while a Room list refresh asks
  // for the inventory: a second client_subscribe with a new key would leave
  // the kernel and browser on different keys (every event fails to decrypt).
  const reconnect = harness.controller.sendRelaySubscribe(subscription, null)
  const refresh = harness.controller.subscribeToRoomList()
  await waitForPendingRequest(harness.pendingRequests)

  assert.equal(harness.sentFrames.length, 2)
  assert.equal(harness.controller.directory.get("room_list"), subscription)
  harness.pendingRequests.take("request-2")?.resolve(undefined)
  await Promise.all([reconnect, refresh])
  assert.equal(harness.sentFrames.length, 2)
  assert.equal(harness.controller.directory.isLive(subscription, true), true)
})

test("subscription controller restores Room list inventory binding after reconnect failure", async () => {
  let socketSendError: Error | null = null
  const harness = subscriptionControllerHarness({
    socketSendError: () => socketSendError,
  })

  const first = harness.controller.subscribeToRoomList()
  await waitForPendingRequest(harness.pendingRequests)
  harness.pendingRequests.take("request-1")?.resolve(undefined)
  await first

  const subscription = harness.controller.directory.get("room_list")
  assert.ok(subscription)
  subscription.lastReceivedEventId = 42
  harness.controller.directory.clearRelayBindings()
  socketSendError = new Error("socket closed")

  await assert.rejects(
    () => harness.controller.subscribeToRoomList(),
    /socket closed/,
  )
  assert.deepEqual(harness.controller.directory.get("room_list"), subscription)
})

test("subscription controller does not resurrect a cleared inventory reconnect", async () => {
  const harness = subscriptionControllerHarness({
    requestIds: ["request-1", "request-2"],
    relaySubscriptionIds: ["relay-subscription-1", "relay-subscription-2"],
  })

  const first = harness.controller.subscribeToRoomList()
  await waitForPendingRequest(harness.pendingRequests)
  harness.pendingRequests.take("request-1")?.resolve(undefined)
  await first
  harness.controller.directory.clearRelayBindings()

  const reconnect = harness.controller.subscribeToRoomList()
  await waitForPendingCount(harness.pendingRequests, 1)
  harness.controller.clearRoomListSubscription()
  harness.pendingRequests.take("request-2")?.reject(new Error("socket closed"))

  await assert.rejects(reconnect, /socket closed/)
  assert.equal(harness.controller.directory.get("room_list"), null)
})

test("subscription controller clears Room list inventory subscriptions", async () => {
  const harness = subscriptionControllerHarness({
    eventSocketOpen: true,
    requestIds: ["request-1", "request-2", "request-3"],
    relaySubscriptionIds: ["relay-subscription-1", "relay-subscription-2"],
  })

  const subscribed = harness.controller.subscribeToRoomList()
  await waitForPendingRequest(harness.pendingRequests)
  harness.pendingRequests.take("request-1")?.resolve(undefined)
  await subscribed

  harness.controller.clearRoomListSubscription()
  await waitForPendingRequest(harness.pendingRequests)
  harness.pendingRequests.take("request-2")?.resolve(undefined)
  const resubscribed = harness.controller.subscribeToRoomList()
  await waitForPendingRequest(harness.pendingRequests)
  harness.pendingRequests.take("request-3")?.resolve(undefined)
  await resubscribed

  assert.equal(JSON.parse(harness.sentFrames[1] ?? "{}").kind, "client_unsubscribe")
  assert.equal(JSON.parse(harness.sentFrames[2] ?? "{}").kind, "client_subscribe")
  assert.equal(JSON.parse(harness.sentFrames[2] ?? "{}").subscription_id, "relay-subscription-2")
})

test("subscription controller ends one attachment's subscription and keeps the others", async () => {
  const harness = subscriptionControllerHarness({
    eventSocketOpen: true,
    requestIds: ["request-1", "request-2", "request-3"],
    relaySubscriptionIds: ["relay-subscription-1", "relay-subscription-2"],
  })
  const first = harness.controller.subscribeToKernelEvents("session-1", "attachment-1")
  await waitForPendingCount(harness.pendingRequests, 1)
  harness.pendingRequests.take("request-1")?.resolve(undefined)
  await first
  const second = harness.controller.subscribeToKernelEvents("session-1", "attachment-2")
  await waitForPendingCount(harness.pendingRequests, 1)
  harness.pendingRequests.take("request-2")?.resolve(undefined)
  await second

  const ended = harness.controller.unsubscribeFromKernelEvents("session-1", "attachment-1")
  await waitForPendingCount(harness.pendingRequests, 1)
  harness.pendingRequests.take("request-3")?.resolve(undefined)
  await ended

  const frame = JSON.parse(harness.sentFrames[2] ?? "{}")
  assert.equal(frame.kind, "client_unsubscribe")
  assert.equal(frame.subscription_id, "relay-subscription-1")
  assert.equal(harness.controller.directory.get(sessionSubscriptionKey("session-1", "attachment-1")), null)
  assert.ok(harness.controller.directory.get(sessionSubscriptionKey("session-1", "attachment-2")))
  assert.equal(harness.storage.getItem("test.session:session-1:attachment-1"), null)
})

function subscriptionControllerHarness(options: {
  readonly eventSocketOpen?: boolean
  readonly socketSendError?: () => Error | null
  readonly requestIds?: string[]
  readonly relaySubscriptionIds?: string[]
} = {}): {
  readonly controller: BrowserKernelSubscriptionController
  readonly pendingRequests: BrowserKernelRequestCorrelation
  readonly sentFrames: string[]
  readonly logs: Array<{ level: string; event: string; fields: Record<string, unknown> }>
  readonly storage: BrowserKernelSubscriptionStorage
  readonly relayKeypair: RelayKeypair
} {
  const pendingRequests = new BrowserKernelRequestCorrelation()
  const sentFrames: string[] = []
  const logs: Array<{ level: string; event: string; fields: Record<string, unknown> }> = []
  const storage = memoryStorage()
  const relayKeypair = fakeRelayKeypair()
  let requestIdIndex = 0
  let relaySubscriptionIdIndex = 0
  return {
    pendingRequests,
    sentFrames,
    logs,
    storage,
    relayKeypair,
    controller: new BrowserKernelSubscriptionController({
      daemonPublicKey: () => "sender",
      storageKey: "test",
      ensureEventSocket: async () => ({
        readyState: 1,
        send: (frame: string) => {
          const socketSendError = options.socketSendError?.() ?? null
          if (socketSendError) {
            throw socketSendError
          }
          sentFrames.push(frame)
        },
      } as unknown as WebSocket),
      requireRelayTarget: () => ({ daemon_id: "daemon-1" }),
      isEventSocketOpen: () => options.eventSocketOpen ?? false,
      pendingRequests,
      logTransport: (level, event, fields) => logs.push({ level, event, fields }),
      storage,
      createRelayKeypair: async () => fakeRelayKeypair(),
      requestId: () => options.requestIds?.[requestIdIndex++] ?? "request-1",
      relaySubscriptionId: () => options.relaySubscriptionIds?.[relaySubscriptionIdIndex++] ?? "relay-subscription-1",
    }),
  }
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

function fakeRelayKeypair(): RelayKeypair {
  return {
    privateKey: {} as CryptoKey,
    publicKeyBase64: "public-key",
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

async function waitForPendingCount(
  pendingRequests: BrowserKernelRequestCorrelation,
  count: number,
): Promise<void> {
  for (let attempt = 0; attempt < 5; attempt += 1) {
    if (pendingRequests.count() === count) {
      return
    }
    await Promise.resolve()
  }
  throw new Error(`pending request count did not become ${count}`)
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


test("TR-11 view metadata subscriptions ask the kernel to omit terminal bytes", async () => {
  const harness = subscriptionControllerHarness()
  const subscribed = harness.controller.subscribeToKernelEvents("session-1", "attachment-1", { terminalOutput: false })
  await waitForPendingRequest(harness.pendingRequests)
  harness.pendingRequests.take("request-1")?.resolve(undefined)
  await subscribed
  assert.equal(JSON.parse(harness.sentFrames[0]!).subscription_scope, "session_metadata")
  assert.equal(harness.controller.directory.get(sessionSubscriptionKey("session-1", "attachment-1"))?.terminalOutput, false)
})

test("fenced pending subscribes do not coalesce subsequent recovery subscribes and clear fence entries on settle", async () => {
  const harness = subscriptionControllerHarness({
    requestIds: ["request-1", "request-2"],
    relaySubscriptionIds: ["relay-subscription-1", "relay-subscription-2"],
  })

  const stale = harness.controller.subscribeToKernelEvents("session-1", "attachment-1")
  await waitForPendingCount(harness.pendingRequests, 1)

  // Auth recovery fences the old lane before rejecting its in-flight requests.
  harness.controller.fencePendingSubscribes("event")
  const recovered = harness.controller.subscribeToKernelEvents("session-1", "attachment-1")
  await waitForPendingCount(harness.pendingRequests, 2)

  assert.equal(harness.sentFrames.length, 2)
  assert.deepEqual(harness.sentFrames.map((frame) => JSON.parse(frame).request_id), [
    "request-1",
    "request-2",
  ])

  harness.pendingRequests.take("request-1")?.reject(new Error("old socket retired"))
  await assert.rejects(stale, /old socket retired/)
  harness.pendingRequests.take("request-2")?.resolve(undefined)
  await recovered

  const active = harness.controller.directory.get(sessionSubscriptionKey("session-1", "attachment-1"))
  assert.equal(active?.relaySubscriptionId, "relay-subscription-2")

  // Fenced subscribe that resolves cleanly before rejection still clears its fence entry.
  const roomList = harness.controller.subscribeToRoomList()
  await waitForPendingCount(harness.pendingRequests, 1)
  harness.controller.fencePendingSubscribes("inventory_event")
  harness.pendingRequests.take("request-1")?.resolve(undefined)
  await roomList
  const fencedSet = (harness.controller as unknown as { fencedSubscribes: Set<KernelSubscriptionState> }).fencedSubscribes
  assert.equal(fencedSet.size, 0)
})
