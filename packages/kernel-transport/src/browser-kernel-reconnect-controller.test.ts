// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelRequestError } from "./browser-kernel-errors.js"

import type { RelayKeypair } from "./relay-crypto.js"
import type { KernelEvent } from "./browser-kernel-events.js"
import {
  BrowserKernelSubscriptionStore,
  type BrowserKernelSubscriptionStorage,
  type KernelEventContext,
  type KernelSubscriptionState,
} from "./browser-kernel-subscriptions.js"
import { BrowserKernelSubscriptionDirectory } from "./browser-kernel-subscription-directory.js"
import { BrowserKernelReconnectController } from "./browser-kernel-reconnect-controller.js"
import type { SocketCloseDiagnostic } from "./browser-kernel-transport.js"

test("reconnect controller emits transport closed events and schedules recovery", () => {
  const harness = reconnectHarness()
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")

  harness.controller.handleEventSocketClosed({
    lane: "event",
    message: "closed",
    recoverable: true,
    pendingRequestCount: 2,
    diagnostic: { code: 1006, reason: "network", wasClean: false, readyState: 3 },
  })

  assert.equal(subscription.relayKeypair, null)
  assert.equal(harness.timer.scheduled.length, 1)
  assert.deepEqual(harness.events[0]?.event, {
    event: "transport_closed",
    session_id: "session-1",
    message: "closed",
    lane: "event",
    recoverable: true,
    pendingRequestCount: 2,
    closeCode: 1006,
    closeReason: "network",
    wasClean: false,
    readyState: 3,
  })
})

test("reconnect controller clears stale relay bindings without event handlers", () => {
  const harness = reconnectHarness({ hasEventHandlers: () => false })
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")

  harness.controller.handleEventSocketClosed({
    lane: "event",
    message: "closed",
    recoverable: true,
    pendingRequestCount: 0,
    diagnostic: { code: 1006, wasClean: false },
  })

  assert.equal(subscription.relayKeypair, null)
  assert.deepEqual(harness.events, [])
  assert.deepEqual(harness.timer.scheduled, [])
})

test("reconnect controller only clears subscriptions on the closed event lane", () => {
  const harness = reconnectHarness()
  const session = sessionSubscription({ relaySubscriptionId: "relay-session" })
  const inventory = sessionSubscription({
    key: "room_list",
    sessionId: "__room_list__",
    attachmentId: "__room_list__",
    scope: "room_list",
    relaySubscriptionId: "relay-inventory",
  })
  harness.directory.set(session)
  harness.directory.set(inventory)
  harness.directory.bindRelay(session, fakeRelayKeypair(), "sender")
  harness.directory.bindRelay(inventory, fakeRelayKeypair(), "sender")

  harness.controller.handleEventSocketClosed({
    lane: "event",
    message: "closed",
    recoverable: true,
    pendingRequestCount: 0,
    diagnostic: { code: 1006, wasClean: false },
  })

  assert.equal(session.relayKeypair, null)
  assert.notEqual(inventory.relayKeypair, null)
  assert.equal(harness.directory.getByRelayId("relay-session"), null)
  assert.equal(harness.directory.getByRelayId("relay-inventory"), inventory)
  assert.equal(harness.timer.scheduled.length, 1)
  assert.equal(harness.logs[0]?.fields.subscriptionCount, 1)
  assert.deepEqual(harness.logs[0]?.fields.subscriptions, [{
    sessionId: "session-1",
    attachmentId: "attachment-1",
    scope: "session",
    resumeFromEventId: null,
  }])
})

test("reconnect controller resumes subscriptions from their last event id", async () => {
  const harness = reconnectHarness()
  const subscription = sessionSubscription({ lastReceivedEventId: 42 })
  harness.directory.set(subscription)

  await harness.controller.resumeKernelSubscriptions()

  assert.deepEqual(harness.sentSubscriptions, [{
    subscription,
    resumeFromEventId: 42,
  }])
  assert.deepEqual(harness.events, [])
  assert.equal(harness.logs.at(-1)?.event, "relay_event_reconnect_resumed")
})

test("reconnect controller emits a scoped local resume after a closed session socket rebinds", async () => {
  const harness = reconnectHarness()
  const subscription = sessionSubscription({ lastReceivedEventId: 42 })
  harness.directory.set(subscription)
  harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")

  harness.controller.handleEventSocketClosed({
    lane: "event",
    message: "closed",
    recoverable: true,
    pendingRequestCount: 0,
    diagnostic: { code: 1006, wasClean: false },
  })
  await harness.controller.resumeKernelSubscriptions()

  assert.deepEqual(harness.events.map(({ event }) => event), [{
    event: "transport_closed",
    session_id: "session-1",
    message: "closed",
    lane: "event",
    recoverable: true,
    pendingRequestCount: 0,
    closeCode: 1006,
    closeReason: undefined,
    wasClean: false,
    readyState: undefined,
  }, {
    event: "transport_resumed",
    session_id: "session-1",
    resumed_from_event_id: 42,
    source: "client_reconnect",
  }, {
    event: "transport_reconnect_completed",
    session_id: "session-1",
  }])
  assert.deepEqual(harness.events[1]?.context, {
    scope: "session",
    sessionId: "session-1",
    attachmentId: "attachment-1",
  })
  assert.deepEqual(harness.events[2]?.context, harness.events[1]?.context)
})

test("reconnect controller completes each successful rebind before a later subscription retry", async () => {
  let sessionBAttempts = 0
  let harness!: ReturnType<typeof reconnectHarness>
  harness = reconnectHarness({
    sendRelaySubscribe: async (subscription, resumeFromEventId) => {
      harness.sentSubscriptions.push({ subscription, resumeFromEventId })
      if (subscription.sessionId === "session-b" && sessionBAttempts++ === 0) {
        throw new Error("relay still offline")
      }
      harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")
    },
  })
  const subscriptionA = sessionSubscription({
    key: "session:session-a:attachment-a",
    sessionId: "session-a",
    attachmentId: "attachment-a",
    relaySubscriptionId: "relay-a",
  })
  const subscriptionB = sessionSubscription({
    key: "session:session-b:attachment-b",
    sessionId: "session-b",
    attachmentId: "attachment-b",
    relaySubscriptionId: "relay-b",
  })
  harness.directory.set(subscriptionA)
  harness.directory.set(subscriptionB)
  harness.directory.bindRelay(subscriptionA, fakeRelayKeypair(), "sender")
  harness.directory.bindRelay(subscriptionB, fakeRelayKeypair(), "sender")

  harness.controller.handleEventSocketClosed({
    lane: "event",
    message: "closed",
    recoverable: true,
    pendingRequestCount: 0,
    diagnostic: { code: 1006, wasClean: false },
  })
  await harness.controller.resumeKernelSubscriptions()
  await harness.controller.resumeKernelSubscriptions()

  assert.deepEqual(
    harness.sentSubscriptions.map(({ subscription }) => subscription.sessionId),
    ["session-a", "session-b", "session-b"],
  )
  assert.deepEqual(
    harness.events
      .flatMap(({ event }) => event.event === "transport_reconnect_completed"
        ? [event.session_id]
        : []),
    ["session-a", "session-b"],
  )

})

test("reconnect controller closes a fallback window before a later rebind remains deferred", async () => {
  const sessionBSubscribe: { resolve?: () => void } = {}
  let harness!: ReturnType<typeof reconnectHarness>
  harness = reconnectHarness({
    sendRelaySubscribe: async (subscription, resumeFromEventId) => {
      harness.sentSubscriptions.push({ subscription, resumeFromEventId })
      if (subscription.sessionId === "session-b") {
        await new Promise<void>((resolve) => {
          sessionBSubscribe.resolve = resolve
        })
      }
      harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")
    },
  })
  const subscriptionA = sessionSubscription({
    key: "session:session-a:attachment-a",
    sessionId: "session-a",
    attachmentId: "attachment-a",
    relaySubscriptionId: "relay-a",
  })
  const subscriptionB = sessionSubscription({
    key: "session:session-b:attachment-b",
    sessionId: "session-b",
    attachmentId: "attachment-b",
    relaySubscriptionId: "relay-b",
  })
  harness.directory.set(subscriptionA)
  harness.directory.set(subscriptionB)
  harness.directory.bindRelay(subscriptionA, fakeRelayKeypair(), "sender")
  harness.directory.bindRelay(subscriptionB, fakeRelayKeypair(), "sender")

  harness.controller.handleEventSocketClosed({
    lane: "event",
    message: "closed",
    recoverable: true,
    pendingRequestCount: 0,
    diagnostic: { code: 1006, wasClean: false },
  })
  const resume = harness.controller.resumeKernelSubscriptions()
  await Promise.resolve()
  await Promise.resolve()

  assert.deepEqual(
    harness.sentSubscriptions.map(({ subscription }) => subscription.sessionId),
    ["session-a", "session-b"],
  )
  assert.ok(sessionBSubscribe.resolve)


  sessionBSubscribe.resolve()
  await resume
})

test("reconnect controller emits local resume for the inventory lane", async () => {
  const harness = reconnectHarness()
  const subscription = sessionSubscription({
    key: "room_list",
    sessionId: "__room_list__",
    attachmentId: "__room_list__",
    scope: "room_list",
    lastReceivedEventId: 42,
  })
  harness.directory.set(subscription)

  await harness.controller.resumeKernelSubscriptions()

  assert.deepEqual(harness.sentSubscriptions, [{
    subscription,
    resumeFromEventId: null,
  }])
  assert.deepEqual(harness.events[0]?.event, {
    event: "transport_resumed",
    session_id: "__room_list__",
    resumed_from_event_id: null,
  })
  assert.equal(subscription.lastReceivedEventId, null)
})

test("reconnect controller publishes inventory resume before a later terminal subscribe stalls", async () => {
  const subscribeGate: { resolve?: () => void } = {}
  const harness = reconnectHarness({
    sendRelaySubscribe: async (subscription, resumeFromEventId) => {
      harness.sentSubscriptions.push({ subscription, resumeFromEventId })
      if (subscription.scope === "session") {
        await new Promise<void>((resolve) => {
          subscribeGate.resolve = resolve
        })
      }
    },
  })
  const inventory = sessionSubscription({
    key: "room_list",
    sessionId: "__room_list__",
    attachmentId: "__room_list__",
    scope: "room_list",
    relaySubscriptionId: "relay-inventory",
  })
  const terminal = sessionSubscription({
    key: "session:session-1:attachment-terminal",
    attachmentId: "attachment-terminal",
    relaySubscriptionId: "relay-terminal",
  })
  harness.directory.set(inventory)
  harness.directory.set(terminal)

  const resume = harness.controller.resumeKernelSubscriptions()
  await Promise.resolve()
  await Promise.resolve()

  assert.deepEqual(harness.events[0]?.event, {
    event: "transport_resumed",
    session_id: "__room_list__",
    resumed_from_event_id: null,
  })
  assert.ok(subscribeGate.resolve)
  harness.controller.clear()
  subscribeGate.resolve()
  await resume
})

test("session events resume while the independent inventory lane is still reconnecting", async () => {
  let releaseInventory!: () => void
  const inventoryReady = new Promise<void>(resolve => { releaseInventory = resolve })
  const harness = reconnectHarness({
    sendRelaySubscribe: async (subscription, resumeFromEventId) => {
      harness.sentSubscriptions.push({ subscription, resumeFromEventId })
      if (subscription.scope === "room_list") await inventoryReady
      harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")
    },
  })
  harness.directory.set(sessionSubscription({ key: "inventory", scope: "room_list", sessionId: "__room_list__", attachmentId: "inventory", relaySubscriptionId: "inventory" }))
  harness.directory.set(sessionSubscription())
  harness.controller.handleEventSocketClosed({ lane: "event", message: "reload", recoverable: true, pendingRequestCount: 0, diagnostic: { kernelReload: true } })
  const resume = harness.controller.resumeKernelSubscriptions()
  try {
    for (let i = 0; i < 10; i++) await Promise.resolve()
    assert.ok(harness.events.some(({ event }) => event.event === "transport_reconnect_completed" && event.session_id === "session-1"), "the transcript must not wait for the inventory handshake")
    assert.ok(!harness.events.some(({ event }) => event.event === "transport_resumed" && event.session_id === "__room_list__"))
  } finally { releaseInventory(); await resume; harness.controller.clear() }
})

test("reconnect controller backs off failed resume attempts", async () => {
  const harness = reconnectHarness({
    sendRelaySubscribe: async () => {
      throw new Error("still offline")
    },
  })
  harness.directory.set(sessionSubscription())

  await harness.controller.resumeKernelSubscriptions()

  assert.equal(harness.timer.scheduled[0]?.delayMs, 250)
  assert.equal(harness.logs.at(-2)?.event, "relay_event_reconnect_failed")
  assert.equal(harness.logs.at(-1)?.event, "relay_event_reconnect_scheduled")
})

test("reconnect controller never waits more than a second plus jitter, however long the outage", async () => {
  const harness = reconnectHarness({
    random: () => 0.999,
    sendRelaySubscribe: async () => { throw new Error("still offline") },
  })
  harness.directory.set(sessionSubscription())
  for (let attempt = 0; attempt < 8; attempt++) await harness.controller.resumeKernelSubscriptions()
  assert.ok(harness.timer.scheduled.length > 0)
  for (const entry of harness.timer.scheduled) assert.ok(entry.delayMs <= 1_250, `waited ${entry.delayMs} ms`)
})

test("reconnect controller ends a backoff wait when the browser reports its link is back", () => {
  const harness = reconnectHarness({ random: () => 0 })
  harness.directory.set(sessionSubscription())
  harness.controller.schedule(1_000)
  assert.equal(harness.timer.scheduled.length, 1)
  assert.equal(harness.timer.scheduled[0]?.delayMs, 1_000)
  harness.controller.linkRestored()
  assert.equal(harness.timer.scheduled.length, 1, "the long wait was replaced, not added to")
  assert.equal(harness.timer.scheduled[0]?.delayMs, 0)
  harness.controller.linkRestored()
  assert.equal(harness.timer.scheduled.length, 1)
})

test("reconnect controller reconnects at once when the browser is back online after short-lived links", async () => {
  let now = 1_000_000
  const harness = reconnectHarness({ random: () => 0, nowMs: () => now })
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  const closed = { lane: "event", message: "closed", recoverable: true, pendingRequestCount: 0, diagnostic: { code: 1006, wasClean: false } } as const
  for (let drop = 0; drop < 7; drop++) {
    harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")
    harness.controller.handleEventSocketClosed(closed)
    if (drop < 6) await fireScheduled(harness)
    now += 2_000
  }
  assert.ok(harness.timer.scheduled.at(-1)!.delayMs >= 16_000, "the flapping holdoff is in place")
  const waits = harness.timer.scheduled.length
  harness.controller.linkRestored()
  assert.equal(harness.timer.scheduled.length, waits, "the held-off wait was replaced, not added to")
  assert.equal(harness.timer.scheduled.at(-1)!.delayMs, 0)
})

test("reconnect controller online recovery still waits out the issuer's retry deadline", async () => {
  let now = 1_000_000
  const harness = reconnectHarness({
    random: () => 0,
    nowMs: () => now,
    sendRelaySubscribe: async () => { throw new Error("cloud relay request failed with 429: cloud_api_code=rate_limited: retry in 20 seconds") },
  })
  harness.directory.set(sessionSubscription())
  await harness.controller.resumeKernelSubscriptions()
  assert.ok(harness.timer.scheduled[0]!.delayMs >= 20_000)
  now += 5_000
  harness.controller.linkRestored()
  assert.equal(harness.timer.scheduled.length, 1)
  assert.equal(harness.timer.scheduled[0]!.delayMs, 15_000)
  now += 16_000
  harness.controller.linkRestored()
  assert.equal(harness.timer.scheduled[0]!.delayMs, 0, "past the deadline nothing is left to wait for")
})

test("reconnect controller drops permanently rejected session subscriptions", async () => {
  const harness = reconnectHarness({
    sendRelaySubscribe: async () => {
      throw new Error("attachment `attachment-1` does not belong to session `session-1` (code=invalid_request retryable=false)")
    },
  })
  harness.directory.set(sessionSubscription())

  await harness.controller.resumeKernelSubscriptions()

  assert.equal(harness.directory.get("session:session-1:attachment-1"), null)
  assert.deepEqual(harness.timer.scheduled, [])
  assert.deepEqual(harness.events[0]?.event, {
    event: "transport_closed",
    session_id: "session-1",
    message: "attachment `attachment-1` does not belong to session `session-1` (code=invalid_request retryable=false)",
    lane: "event",
    recoverable: false,
    subscriptionDropped: true,
  })
  assert.equal(harness.logs.at(-2)?.event, "relay_event_reconnect_subscription_dropped")
  assert.equal(harness.logs.at(-1)?.event, "relay_event_reconnect_resumed")
  assert.equal(harness.logs.at(-1)?.fields.subscriptionCount, 0)
})

test("reconnect controller keeps a subscription when its rejected resume is no longer the current one", async () => {
  let subscribeStarted!: () => void
  let rejectSubscribe!: (error: Error) => void
  const started = new Promise<void>((resolve) => { subscribeStarted = resolve })
  const harness = reconnectHarness({
    sendRelaySubscribe: () => new Promise<void>((_resolve, reject) => {
      rejectSubscribe = reject
      subscribeStarted()
    }),
  })
  const subscription = sessionSubscription()
  harness.directory.set(subscription)

  const staleResume = harness.controller.resumeKernelSubscriptions()
  await started
  harness.controller.clear()
  rejectSubscribe(new Error("attachment rejected (code=invalid_request retryable=false)"))
  await staleResume

  assert.equal(harness.directory.get(subscription.key), subscription)
  assert.deepEqual(harness.events, [])
  assert.equal(harness.logs.some((log) => log.event === "relay_event_reconnect_subscription_dropped"), false)
})

// PCD-01 (live, orch10-cards): a restarted kernel has none of the old attachments; dropping their subscriptions is how the
// Room attaches again, an expected step that is no warning.
test("reconnect controller drops a subscription the restarted kernel no longer knows without a warning", async () => {
  const harness = reconnectHarness({
    sendRelaySubscribe: async () => {
      throw new BrowserKernelRequestError({ message: "attachment `attachment-1` was not found", code: "attachment_not_found", retryable: false })
    },
  })
  harness.directory.set(sessionSubscription())
  await harness.controller.resumeKernelSubscriptions()
  assert.equal(harness.directory.get("session:session-1:attachment-1"), null)
  const drop = harness.logs.find(log => log.event === "relay_event_reconnect_subscription_dropped")
  assert.equal(drop?.level, "info")
})

test("row 1428: reconnect controller drops dead subscription on typed attachment_not_found / attachment_not_in_session even without retryable=false in message", async () => {
  for (const code of ["attachment_not_found", "attachment_not_in_session"] as const) {
    const harness = reconnectHarness({
      sendRelaySubscribe: async () => {
        throw new BrowserKernelRequestError({ message: "attachment gone", code })
      },
    })
    harness.directory.set(sessionSubscription())
    await harness.controller.resumeKernelSubscriptions()
    assert.equal(harness.directory.get("session:session-1:attachment-1"), null, `code=${code} must drop dead subscription`)
    assert.deepEqual(harness.timer.scheduled, [], `code=${code} must not schedule a dead-subscription retry`)
    assert.equal(harness.events.some(({ event }) => event.event === "transport_closed" && event.recoverable === false), true, `code=${code} must emit unrecoverable transport_closed so Room re-attaches`)
  }
})

test("reconnect controller continues resumable subscriptions after dropping stale ones", async () => {
  const stale = sessionSubscription({
    key: "session:session-1:attachment-stale",
    attachmentId: "attachment-stale",
  })
  const live = sessionSubscription({
    key: "session:session-1:attachment-live",
    attachmentId: "attachment-live",
    relaySubscriptionId: "relay-subscription-live",
    lastReceivedEventId: 42,
  })
  const harness = reconnectHarness({
    sendRelaySubscribe: async (subscription, resumeFromEventId) => {
      if (subscription.attachmentId === "attachment-stale") {
        throw new Error("attachment rejected")
      }
      harness.sentSubscriptions.push({ subscription, resumeFromEventId })
    },
  })
  harness.directory.set(stale)
  harness.directory.set(live)

  await harness.controller.resumeKernelSubscriptions()

  assert.equal(harness.directory.get(stale.key), null)
  assert.equal(harness.directory.get(live.key), live)
  assert.deepEqual(harness.sentSubscriptions, [{
    subscription: live,
    resumeFromEventId: 42,
  }])
  assert.deepEqual(harness.timer.scheduled, [])
  assert.deepEqual(harness.events.map(({ event }) => event), [{
    event: "transport_closed",
    session_id: "session-1",
    message: "attachment rejected",
    lane: "event",
    recoverable: false,
    subscriptionDropped: true,
  }])
})

test("reconnect controller coalesces concurrent resume attempts", async () => {
  const subscribeGate: { resolve?: () => void } = {}
  const harness = reconnectHarness({
    sendRelaySubscribe: async (subscription, resumeFromEventId) => {
      harness.sentSubscriptions.push({ subscription, resumeFromEventId })
      await new Promise<void>((resolve) => {
        subscribeGate.resolve = resolve
      })
    },
  })
  harness.directory.set(sessionSubscription({ lastReceivedEventId: 42 }))

  const first = harness.controller.resumeKernelSubscriptions()
  const second = harness.controller.resumeKernelSubscriptions()
  await Promise.resolve()

  assert.equal(harness.sentSubscriptions.length, 1)
  assert.ok(subscribeGate.resolve)
  subscribeGate.resolve()
  await Promise.all([first, second])

  assert.equal(harness.sentSubscriptions.length, 1)
  assert.equal(harness.events.length, 0)
  assert.equal(harness.logs.at(-1)?.event, "relay_event_reconnect_resumed")
})

test("reconnect controller suppresses stale resume side effects after clear", async () => {
  const subscribeGate: { resolve?: () => void } = {}
  const harness = reconnectHarness({
    sendRelaySubscribe: async (subscription, resumeFromEventId) => {
      harness.sentSubscriptions.push({ subscription, resumeFromEventId })
      await new Promise<void>((resolve) => {
        subscribeGate.resolve = resolve
      })
    },
  })
  harness.directory.set(sessionSubscription({ lastReceivedEventId: 42 }))

  const resume = harness.controller.resumeKernelSubscriptions()
  await Promise.resolve()
  assert.equal(harness.sentSubscriptions.length, 1)

  harness.controller.clear()
  assert.ok(subscribeGate.resolve)
  subscribeGate.resolve()
  await resume

  assert.deepEqual(harness.events, [])
  assert.deepEqual(harness.timer.scheduled, [])
  assert.equal(harness.logs.some((log) => log.event === "relay_event_reconnect_resumed"), false)
  assert.equal(harness.logs.some((log) => log.event === "relay_event_reconnect_failed"), false)
})

test("reconnect controller keeps resuming other subscriptions when a removed one rejects", async () => {
  let rejectSubscribe!: (error: Error) => void
  const retired = sessionSubscription()
  const live = sessionSubscription({ key: "session-2:attachment-2", sessionId: "session-2", attachmentId: "attachment-2", lastReceivedEventId: 42 })
  const harness = reconnectHarness({
    sendRelaySubscribe: async (subscription, resumeFromEventId) => {
      if (subscription === retired) await new Promise<void>((_resolve, reject) => { rejectSubscribe = reject })
      else harness.sentSubscriptions.push({ subscription, resumeFromEventId })
    },
  })
  harness.directory.set(retired)
  harness.directory.set(live)
  const resume = harness.controller.resumeKernelSubscriptions()
  await Promise.resolve()
  harness.directory.clear(retired.key)
  rejectSubscribe(new Error("kernel subscription removed"))
  await resume

  assert.deepEqual(harness.sentSubscriptions, [{ subscription: live, resumeFromEventId: 42 }])
  assert.deepEqual(harness.timer.scheduled, [])
  assert.deepEqual(harness.events, [])
  assert.equal(harness.logs.some(log => log.event === "relay_event_reconnect_failed"), false)
})

test("reconnect controller skips subscriptions removed during resume", async () => {
  const subscribeGate: { resolve?: () => void } = {}
  const harness = reconnectHarness({
    sendRelaySubscribe: async (subscription, resumeFromEventId) => {
      harness.sentSubscriptions.push({ subscription, resumeFromEventId })
      await new Promise<void>((resolve) => {
        subscribeGate.resolve = resolve
      })
    },
  })
  harness.directory.set(sessionSubscription({ lastReceivedEventId: 42 }))

  const resume = harness.controller.resumeKernelSubscriptions()
  await Promise.resolve()
  assert.equal(harness.sentSubscriptions.length, 1)

  harness.directory.clearSessionSubscriptionsExcept(null, "session-1")
  assert.ok(subscribeGate.resolve)
  subscribeGate.resolve()
  await resume

  assert.deepEqual(harness.events, [])
  assert.equal(harness.logs.at(-1)?.event, "relay_event_reconnect_resumed")
  assert.equal(harness.logs.at(-1)?.fields.subscriptionCount, 0)
  assert.equal(harness.logs.at(-1)?.fields.skippedSubscriptionCount, 1)
})

test("reconnect controller invalidates in-flight resume when event socket closes again", async () => {
  const subscribeGate: { resolve?: () => void } = {}
  const harness = reconnectHarness({
    sendRelaySubscribe: async (subscription, resumeFromEventId) => {
      harness.sentSubscriptions.push({ subscription, resumeFromEventId })
      await new Promise<void>((resolve) => {
        subscribeGate.resolve = resolve
      })
    },
  })
  const subscription = sessionSubscription({ lastReceivedEventId: 42 })
  harness.directory.set(subscription)

  const resume = harness.controller.resumeKernelSubscriptions()
  await Promise.resolve()
  assert.equal(harness.sentSubscriptions.length, 1)

  harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")
  harness.controller.handleEventSocketClosed({
    lane: "event",
    message: "closed again",
    recoverable: true,
    pendingRequestCount: 0,
    diagnostic: { code: 1006, wasClean: false },
  })

  assert.equal(subscription.relayKeypair, null)
  assert.equal(harness.events.length, 1)
  assert.equal(harness.events[0]?.event.event, "transport_closed")
  assert.equal(harness.timer.scheduled.length, 1)

  assert.ok(subscribeGate.resolve)
  subscribeGate.resolve()
  await resume

  assert.equal(harness.events.length, 1)
  assert.equal(harness.logs.some((log) => log.event === "relay_event_reconnect_resumed"), false)
})

test("reconnect controller adds bounded jitter to scheduled recovery", () => {
  const harness = reconnectHarness({ random: () => 0.5 })
  harness.directory.set(sessionSubscription())

  harness.controller.schedule()

  assert.equal(harness.timer.scheduled[0]?.delayMs, 375)
  assert.deepEqual(harness.logs[0]?.fields, {
    attempt: 1,
    delayMs: 375,
    baseDelayMs: 250,
    jitterMs: 125,
    subscriptionCount: 1,
    subscriptions: [{
      sessionId: "session-1",
      attachmentId: "attachment-1",
      scope: "session",
      resumeFromEventId: null,
    }],
  })
})

test("reconnect controller resets attempt numbering after successful recovery", async () => {
  let failResume = true
  const harness = reconnectHarness({
    sendRelaySubscribe: async (subscription, resumeFromEventId) => {
      if (failResume) {
        throw new Error("still offline")
      }
      harness.sentSubscriptions.push({ subscription, resumeFromEventId })
    },
  })
  harness.directory.set(sessionSubscription())

  await harness.controller.resumeKernelSubscriptions()
  assert.equal(harness.logs.at(-1)?.fields.attempt, 2)

  failResume = false
  await harness.controller.resumeKernelSubscriptions()
  harness.controller.schedule()

  assert.equal(harness.logs.at(-1)?.event, "relay_event_reconnect_scheduled")
  assert.equal(harness.logs.at(-1)?.fields.attempt, 1)
})

test("reconnect controller backs off up to a minute while the relay keeps refusing the token", async () => {
  const harness = reconnectHarness({
    random: () => 0,
    sendRelaySubscribe: async () => { throw new Error("relay token is expired") },
  })
  harness.directory.set(sessionSubscription())
  await harness.controller.resumeKernelSubscriptions()
  for (let attempt = 0; attempt < 8; attempt++) await fireScheduled(harness)
  const delays = harness.timer.scheduled.map((entry) => entry.delayMs)
  assert.ok(delays.at(-1)! >= 60_000 && delays.at(-1)! <= 61_000, `last wait ${delays.at(-1)} ms (${delays.join(", ")})`)
  assert.ok(delays.at(3)! >= 4_000, `fourth wait ${delays.at(3)} ms`)
})

test("reconnect controller waits at least as long as the issuer asks after a refusal", async () => {
  const harness = reconnectHarness({
    random: () => 0,
    sendRelaySubscribe: async () => { throw new Error("cloud relay request failed with 429: cloud_api_code=rate_limited: retry in 20 seconds") },
  })
  harness.directory.set(sessionSubscription())
  await harness.controller.resumeKernelSubscriptions()
  assert.ok(harness.timer.scheduled[0]!.delayMs >= 20_000, `waited ${harness.timer.scheduled[0]!.delayMs} ms`)
})

test("reconnect controller keeps backing off when the relay drops every link right after it resumed", async () => {
  let now = 1_000_000
  const harness = reconnectHarness({ random: () => 0, nowMs: () => now })
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  const closed = { lane: "event", message: "closed", recoverable: true, pendingRequestCount: 0, diagnostic: { code: 1006, wasClean: false } } as const
  for (let drop = 0; drop < 7; drop++) {
    harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")
    harness.controller.handleEventSocketClosed(closed)
    await fireScheduled(harness)
    now += 2_000
  }
  const delays = harness.timer.scheduled.map((entry) => entry.delayMs)
  assert.ok(delays.at(-1)! >= 16_000, `waits ${delays.join(", ")}`)
  assert.ok(delays.every((delay, index) => index === 0 || delay >= delays[index - 1]!), `waits shrank: ${delays.join(", ")}`)
})

test("reconnect controller starts the backoff over once a link stayed up for a minute", async () => {
  let now = 1_000_000
  const harness = reconnectHarness({ random: () => 0, nowMs: () => now })
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  const closed = { lane: "event", message: "closed", recoverable: true, pendingRequestCount: 0, diagnostic: { code: 1006, wasClean: false } } as const
  for (let drop = 0; drop < 4; drop++) {
    harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")
    harness.controller.handleEventSocketClosed(closed)
    await fireScheduled(harness)
    now += 2_000
  }
  now += 120_000
  harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")
  harness.controller.handleEventSocketClosed(closed)
  assert.equal(harness.timer.scheduled.at(-1)!.delayMs, 250)
})

/** A phone page as it is on its own screen: the Room list, and the feed with the lock and the calls, share one lane. */
function lockablePhone() {
  let now = 1_000_000
  const phone = { locked: false, wait: (ms: number) => { now += ms } }
  const harness = reconnectHarness({
    nowMs: () => now,
    sendRelaySubscribe: async (subscription) => {
      if (phone.locked && subscription.scope !== "kernel_resources") {
        throw new BrowserKernelRequestError({ message: "This device is locked. Enter your PIN to unlock.", code: "device_locked", retryable: false })
      }
      harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")
    },
  })
  harness.directory.set(inventorySubscription())
  harness.directory.set(sessionSubscription({ key: "kernel_resources", sessionId: "__kernel_resources__", attachmentId: "__kernel_resources__", scope: "kernel_resources" }))
  const end = async (message: string, options?: { readonly subscriptionEnded: true }) => {
    harness.controller.handleEventSocketClosed(
      { lane: "inventory_event", message, recoverable: true, pendingRequestCount: 0, diagnostic: { code: 4000, wasClean: false } }, options)
    const waited = harness.timer.scheduled.at(-1)!.delayMs
    await fireScheduled(harness)
    return waited
  }
  return {
    wait: phone.wait,
    start: () => harness.controller.resumeKernelSubscriptions(),
    /** How long the page waits before it asks for the lock screen. */
    lock: () => { phone.locked = true; return end("kernel subscription ended", { subscriptionEnded: true }) },
    unlock: async () => { phone.locked = false; harness.controller.linkRestored(); await fireScheduled(harness) },
    subscriptionEnds: () => end("kernel subscription ended", { subscriptionEnded: true }),
    linkDrops: () => end("closed"),
    lockedAtNextAsk: () => { phone.locked = true },
  }
}

test("row 1617: a phone locked again and again within a minute asks for its lock screen without a growing wait", async () => {
  const phone = lockablePhone()
  await phone.start()
  const waits: number[] = []
  for (let i = 0; i < 7; i++) {
    phone.wait(2_000)
    waits.push(await phone.lock())
    phone.wait(1_500)
    await phone.unlock()
  }
  assert.deepEqual(waits, [250, 250, 250, 250, 250, 250, 250])
})

test("row 1617: locks in between do not make a relay that keeps dropping the link be asked more often", async () => {
  const phone = lockablePhone()
  await phone.start()
  const waits: number[] = []
  for (let i = 0; i < 6; i++) {
    phone.wait(2_000)
    waits.push(await phone.linkDrops())
    phone.wait(2_000)
    await phone.lock()
    await phone.unlock()
  }
  assert.deepEqual(waits, [250, 1_000, 2_000, 4_000, 8_000, 16_000])
})

test("row 1617: a link that drops while the phone gets locked still counts as a dropped link", async () => {
  const phone = lockablePhone()
  await phone.start()
  phone.wait(2_000)
  await phone.linkDrops()
  phone.wait(2_000)
  phone.lockedAtNextAsk()
  await phone.linkDrops()
  await phone.unlock()
  phone.wait(2_000)
  assert.equal(await phone.linkDrops(), 2_000)
})

test("row 1617: a subscription that the kernel ends again and again without a lock keeps backing off", async () => {
  const phone = lockablePhone()
  await phone.start()
  const waits: number[] = []
  for (let i = 0; i < 6; i++) {
    phone.wait(2_000)
    waits.push(await phone.subscriptionEnds())
  }
  assert.deepEqual(waits, [250, 1_000, 2_000, 4_000, 8_000, 16_000])
})

/** Runs the pending reconnect timer, as the browser would, and waits for the resume it starts. */
async function fireScheduled(harness: ReturnType<typeof reconnectHarness>): Promise<void> {
  harness.timer.scheduled.at(-1)!.callback()
  await harness.controller.resumeKernelSubscriptions()
}

function reconnectHarness(options: {
  readonly sendRelaySubscribe?: (
    subscription: KernelSubscriptionState,
    resumeFromEventId: number | null,
  ) => Promise<void>
  readonly random?: () => number
  readonly nowMs?: () => number
  readonly hasEventHandlers?: () => boolean
  readonly emitKernelEvent?: (event: KernelEvent, context?: KernelEventContext) => void
} = {}): {
  readonly controller: BrowserKernelReconnectController
  readonly directory: BrowserKernelSubscriptionDirectory
  readonly events: Array<{ event: KernelEvent; context?: KernelEventContext }>
  readonly logs: Array<{ level: string; event: string; fields: Record<string, unknown> }>
  readonly sentSubscriptions: Array<{
    subscription: KernelSubscriptionState
    resumeFromEventId: number | null
  }>
  readonly timer: FakeReconnectTimer
} {
  const directory = new BrowserKernelSubscriptionDirectory(
    new BrowserKernelSubscriptionStore("test", memoryStorage()),
  )
  const events: Array<{ event: KernelEvent; context?: KernelEventContext }> = []
  const logs: Array<{ level: string; event: string; fields: Record<string, unknown> }> = []
  const sentSubscriptions: Array<{
    subscription: KernelSubscriptionState
    resumeFromEventId: number | null
  }> = []
  const timer = new FakeReconnectTimer()
  const controller = new BrowserKernelReconnectController({
    subscriptionDirectory: directory,
    hasEventHandlers: options.hasEventHandlers ?? (() => true),
    emitKernelEvent: (event, context) => {
      events.push({ event, context })
      options.emitKernelEvent?.(event, context)
    },
    logTransport: (level, event, fields) => logs.push({ level, event, fields }),
    sendRelaySubscribe: options.sendRelaySubscribe ?? (async (subscription, resumeFromEventId) => {
      sentSubscriptions.push({ subscription, resumeFromEventId })
    }),
    random: options.random ?? (() => 0),
    nowMs: options.nowMs ?? (() => 0),
    timer,
  })
  return {
    controller,
    directory,
    events,
    logs,
    sentSubscriptions,
    timer,
  }
}

class FakeReconnectTimer {
  readonly scheduled: Array<{ id: number; delayMs: number; callback: () => void }> = []
  private nextId = 1

  setTimeout(callback: () => void, delayMs: number): number {
    const id = this.nextId++
    this.scheduled.push({ id, delayMs, callback })
    return id
  }

  clearTimeout(timerId: number): void {
    const index = this.scheduled.findIndex((entry) => entry.id === timerId)
    if (index >= 0) {
      this.scheduled.splice(index, 1)
    }
  }
}

function sessionSubscription(input: {
  readonly key?: string
  readonly sessionId?: string
  readonly attachmentId?: string
  readonly scope?: KernelSubscriptionState["scope"]
  readonly relaySubscriptionId?: string
  readonly lastReceivedEventId?: number | null
} = {}): KernelSubscriptionState {
  return {
    key: input.key ?? "session:session-1:attachment-1",
    sessionId: input.sessionId ?? "session-1",
    attachmentId: input.attachmentId ?? "attachment-1",
    scope: input.scope ?? "session",
    relaySubscriptionId: input.relaySubscriptionId ?? "relay-subscription-1",
    relayKeypair: null,
    lastReceivedEventId: input.lastReceivedEventId ?? null,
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

test("reconnect controller asks a kernel that is away no more often than every three seconds", async () => {
  const harness = reconnectHarness({
    random: () => 0,
    sendRelaySubscribe: async () => { throw new Error("target daemon is not connected to relay") },
  })
  harness.directory.set(sessionSubscription())
  harness.controller.schedule()
  const waits: number[] = []
  for (let attempt = 0; attempt < 8; attempt++) {
    const due = harness.timer.scheduled.shift()!
    waits.push(due.delayMs)
    due.callback()
    await harness.controller.resumeKernelSubscriptions()
  }
  assert.deepEqual(waits, [250, 500, 1_000, 2_000, 3_000, 3_000, 3_000, 3_000])
})

/** Closes the event socket as `diagnostic` says, then lets every retry find the kernel away: the waits until `untilMs` on a fake clock. */
async function waitsWhileTheKernelIsAway(diagnostic: SocketCloseDiagnostic, untilMs: number): Promise<number[]> {
  let nowMs = 0
  const harness = reconnectHarness({
    random: () => 0.999,
    nowMs: () => nowMs,
    sendRelaySubscribe: async () => { throw new Error("target daemon is not connected to relay") },
  })
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")
  harness.controller.handleEventSocketClosed({
    lane: "event",
    message: "target daemon disconnected from relay",
    recoverable: true,
    pendingRequestCount: 0,
    diagnostic,
  })
  const waits: number[] = []
  while (nowMs < untilMs) {
    const due = harness.timer.scheduled.shift()!
    waits.push(due.delayMs)
    nowMs += due.delayMs
    due.callback()
    await harness.controller.resumeKernelSubscriptions()
  }
  return waits
}

test("reconnect controller asks a kernel that left for a hot reload every quarter second for ten seconds", async () => {
  const waits = await waitsWhileTheKernelIsAway({ kernelReload: true }, 16_000)
  const fast = waits.filter((_, index) => waits.slice(0, index).reduce((sum, wait) => sum + wait, 0) < 10_000)
  assert.ok(fast.length >= 30, `asked only ${fast.length} times in the first ten seconds`)
  assert.ok(fast.every((wait) => wait >= 250 && wait < 300), `waits ${fast}`)
  // Then as for any kernel that is away: the usual backoff up to three seconds.
  assert.deepEqual(waits.slice(fast.length), [499, 749, 1_249, 2_249, 3_249])
})

test("reconnect controller keeps the three-second cap for a kernel that left without a reload", async () => {
  const waits = await waitsWhileTheKernelIsAway({ code: 1006, wasClean: false }, 16_000)
  assert.deepEqual(waits, [499, 749, 1_249, 2_249, 3_249, 3_249, 3_249, 3_249])
})

/** A kernel watched only for inventory (no Room open): scope "room_list", no "session". */
function inventorySubscription(): KernelSubscriptionState {
  return sessionSubscription({
    key: "room_list",
    sessionId: "__room_list__",
    attachmentId: "__room_list__",
    scope: "room_list",
  })
}

/** Drives repeated away failures for `set` subscriptions after a manual first schedule, returning the waits. */
async function awayWaits(set: readonly KernelSubscriptionState[], attempts: number): Promise<number[]> {
  const harness = reconnectHarness({
    random: () => 0,
    sendRelaySubscribe: async () => { throw new Error("target daemon is not connected to relay") },
  })
  for (const subscription of set) harness.directory.set(subscription)
  harness.controller.schedule()
  const waits: number[] = []
  for (let attempt = 0; attempt < attempts; attempt++) {
    const due = harness.timer.scheduled.shift()!
    waits.push(due.delayMs)
    due.callback()
    await harness.controller.resumeKernelSubscriptions()
  }
  return waits
}

test("reconnect controller lets a kernel-only inventory interest that stays away back off up to a minute", async () => {
  const waits = await awayWaits([inventorySubscription()], 10)
  assert.deepEqual(waits, [250, 500, 1_000, 2_000, 4_000, 8_000, 16_000, 32_000, 60_000, 60_000])
})

test("reconnect controller keeps the three-second away cap while a Room is open, even with background inventory interest", async () => {
  const waits = await awayWaits([inventorySubscription(), sessionSubscription()], 8)
  assert.deepEqual(waits, [250, 500, 1_000, 2_000, 3_000, 3_000, 3_000, 3_000])
})

/** Grows a kernel-only (inventory) away backoff cold and returns the harness with the long timer pending. */
async function grownColdInventory(): Promise<ReturnType<typeof reconnectHarness>> {
  const harness = reconnectHarness({
    random: () => 0,
    sendRelaySubscribe: async () => { throw new Error("target daemon is not connected to relay") },
  })
  harness.directory.set(inventorySubscription())
  harness.controller.schedule()
  for (let attempt = 0; attempt < 8; attempt++) {
    const due = harness.timer.scheduled.shift()!
    due.callback()
    await harness.controller.resumeKernelSubscriptions()
  }
  assert.ok(harness.timer.scheduled.at(-1)!.delayMs >= 32_000, `cold backoff did not grow (${harness.timer.scheduled.at(-1)!.delayMs} ms)`)
  return harness
}

test("reconnect controller drops to the three-second cap the first time the cold inventory timer fires with a Room open", async () => {
  const harness = await grownColdInventory()
  // A Room opens on this kernel: foreground interest now present alongside the inventory interest.
  harness.directory.set(sessionSubscription())
  // Drive the existing (cold) timer once; the failed resume reschedules under the now-lower cap.
  const due = harness.timer.scheduled.shift()!
  due.callback()
  await harness.controller.resumeKernelSubscriptions()
  assert.equal(harness.timer.scheduled.length, 1)
  assert.ok(harness.timer.scheduled.at(-1)!.delayMs <= 3_000, `next wait ${harness.timer.scheduled.at(-1)!.delayMs} ms must honor the 3 s cap`)
})

test("reconnect controller does not strand a manual resume behind a cold inventory reconnect timer", async () => {
  const harness = await grownColdInventory()
  // A Room opens and the client resumes directly (as it does on reconnect/auth recovery) while the
  // long cold timer is still pending.
  harness.directory.set(sessionSubscription())
  await harness.controller.resumeKernelSubscriptions()
  assert.equal(harness.timer.scheduled.length, 1, "the stale cold timer was replaced, not left pending")
  assert.ok(harness.timer.scheduled.at(-1)!.delayMs <= 3_000, `next wait ${harness.timer.scheduled.at(-1)!.delayMs} ms must honor the 3 s cap`)
})

test("reconnect controller resets a kernel-only cold away backoff the moment the link comes back", async () => {
  const harness = reconnectHarness({
    random: () => 0,
    sendRelaySubscribe: async () => { throw new Error("target daemon is not connected to relay") },
  })
  harness.directory.set(inventorySubscription())
  harness.controller.schedule()
  for (let attempt = 0; attempt < 8; attempt++) {
    const due = harness.timer.scheduled.shift()!
    due.callback()
    await harness.controller.resumeKernelSubscriptions()
  }
  assert.ok(harness.timer.scheduled.at(-1)!.delayMs >= 32_000, `the cold backoff grew (${harness.timer.scheduled.at(-1)!.delayMs} ms)`)
  harness.controller.linkRestored()
  assert.equal(harness.timer.scheduled.at(-1)!.delayMs, 0, "a restored link reconnects at once")
})

// Row 264: a carrier switch (relay <-> direct) closes the event sockets on purpose and resumes every subscription from its cursor.
// Nothing was lost, so it announces only the resume, marked as a carrier switch, and no lost transport or completed reconnect
// that would make every reader confirm its data again. A socket that closes by itself keeps announcing both (test above).
test("row 264: a carrier switch resume is announced as a gapless move from the cursor", async () => {
  const harness = reconnectHarness()
  const subscription = sessionSubscription({ lastReceivedEventId: 42 })
  harness.directory.set(subscription)
  harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")

  harness.controller.handleEventSocketClosed({
    lane: "event",
    message: "local carrier switched",
    recoverable: true,
    pendingRequestCount: 0,
    diagnostic: { code: 1000, wasClean: true },
  }, { schedule: false, carrierSwitch: true } as never)
  await harness.controller.resumeKernelSubscriptions()

  assert.deepEqual(harness.events.map(({ event }) => event), [{
    event: "transport_resumed",
    session_id: "session-1",
    resumed_from_event_id: 42,
    source: "carrier_switch",
  }])
})

test("device_locked (retryable=false) never drops room_list, still resumes kernel_resources for the lock screen, and recovers room_list on unlock", async () => {
  let locked = true
  const harness = reconnectHarness({
    random: () => 0,
    sendRelaySubscribe: async (subscription, resumeFromEventId) => {
      if (locked && subscription.scope !== "kernel_resources") {
        throw new BrowserKernelRequestError({
          message: "This device is locked. Enter your PIN to unlock.",
          code: "device_locked",
          retryable: false,
        })
      }
      harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")
      harness.sentSubscriptions.push({ subscription, resumeFromEventId })
    },
  })
  const roomList = inventorySubscription()
  const resources: KernelSubscriptionState = {
    key: "kernel_resources",
    sessionId: "__kernel_resources__",
    attachmentId: "__kernel_resources__",
    scope: "kernel_resources",
    relaySubscriptionId: "",
    relayKeypair: null,
    lastReceivedEventId: null,
  }
  harness.directory.set(roomList)
  harness.directory.set(resources)

  // First resume while locked: room_list fails with device_locked (retryable=false) and MUST stay registered,
  // while kernel_resources on the same inventory_event lane still resumes immediately so the lock screen works.
  await harness.controller.resumeKernelSubscriptions()
  assert.equal(harness.directory.get("room_list"), roomList, "room_list must stay in directory while locked")
  assert.equal(roomList.relayKeypair, null, "room_list remains pending resume while locked")
  assert.ok(resources.relayKeypair !== null, "kernel_resources resumes on the same lane without being starved by room_list")
  assert.equal(harness.logs.some(log => log.event === "relay_event_reconnect_subscription_dropped"), false, "device_locked must not drop room_list")
  assert.equal(harness.timer.scheduled.length, 1, "reconnect stays armed to retry room_list")

  // Backoff grows calmly while locked (above the 1s default reconnect cap) instead of spinning every second.
  for (let i = 0; i < 6; i++) {
    const due = harness.timer.scheduled.shift()!
    due.callback()
    await harness.controller.resumeKernelSubscriptions()
  }
  assert.ok(harness.timer.scheduled.at(-1)!.delayMs >= 8_000, `locked backoff should stay calm (got ${harness.timer.scheduled.at(-1)!.delayMs} ms)`)

  // Unlocking wakes the pending room_list immediately via linkRestored().
  locked = false
  harness.controller.linkRestored()
  assert.equal(harness.timer.scheduled.length, 1)
  assert.equal(harness.timer.scheduled[0]!.delayMs, 0, "unlock wakes room_list immediately")
  const wake = harness.timer.scheduled.shift()!
  wake.callback()
  await harness.controller.resumeKernelSubscriptions()
  assert.ok(roomList.relayKeypair !== null, "room_list rebound immediately after unlock")
  assert.ok(harness.sentSubscriptions.some(entry => entry.subscription.scope === "room_list"), "room_list subscribe sent after unlock")
})

test("device_locked (retryable=false) also preserves session subscriptions instead of emitting unrecoverable transport_closed", async () => {
  let locked = true
  const harness = reconnectHarness({
    random: () => 0,
    sendRelaySubscribe: async (subscription, resumeFromEventId) => {
      if (locked) {
        throw new Error("This device is locked. Enter your PIN to unlock. (code=device_locked retryable=false)")
      }
      harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")
      harness.sentSubscriptions.push({ subscription, resumeFromEventId })
    },
  })
  const session = sessionSubscription({ lastReceivedEventId: 12 })
  harness.directory.set(session)

  await harness.controller.resumeKernelSubscriptions()
  assert.equal(harness.directory.get(session.key), session, "session subscription stays registered while locked")
  assert.equal(harness.events.some(entry => entry.event.event === "transport_closed" && entry.event.recoverable === false), false)
  assert.equal(harness.timer.scheduled.length, 1)

  locked = false
  harness.controller.linkRestored()
  harness.timer.scheduled.shift()!.callback()
  await harness.controller.resumeKernelSubscriptions()
  assert.ok(session.relayKeypair !== null, "session subscription resumes once unlocked")
})

test("row 1622: permanently dropped kernel_resources subscription emits transport_subscription_dropped so the feed can reopen it", async () => {
  const harness = reconnectHarness({
    sendRelaySubscribe: async () => {
      throw new BrowserKernelRequestError({
        message: "storage full while resuming subscription",
        code: "storage_full",
        retryable: false,
      })
    },
  })
  harness.directory.set({
    key: "kernel_resources",
    sessionId: "__kernel_resources__",
    attachmentId: "__kernel_resources__",
    scope: "kernel_resources",
    relaySubscriptionId: "sub-kr-1",
    relayKeypair: null,
    lastReceivedEventId: null,
  })

  await harness.controller.resumeKernelSubscriptions()

  assert.equal(harness.directory.get("kernel_resources"), null, "dropped subscription is cleared from directory")
  assert.equal(harness.events.some(entry => entry.event.event === "transport_closed"), false, "kernel-wide drop must not emit session transport_closed")
  assert.deepEqual(harness.events.map(entry => entry.event), [{
    event: "transport_subscription_dropped",
    session_id: "__kernel_resources__",
    message: "storage full while resuming subscription (code=storage_full retryable=false)",
  }])
})

test("row 2335: ending room_list on device lock keeps kernel_resources live and marks unlock resume as device_unlocked", async () => {
  let locked = false
  const harness = reconnectHarness({
    random: () => 0,
    sendRelaySubscribe: async (subscription, resumeFromEventId) => {
      if (locked && subscription.scope !== "kernel_resources") {
        throw new BrowserKernelRequestError({
          message: "This device is locked. Enter your PIN to unlock.",
          code: "device_locked",
          retryable: false,
        })
      }
      harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")
      harness.sentSubscriptions.push({ subscription, resumeFromEventId })
    },
  })
  const roomList = inventorySubscription()
  const resources = sessionSubscription({
    key: "kernel_resources",
    sessionId: "__kernel_resources__",
    attachmentId: "__kernel_resources__",
    scope: "kernel_resources",
    relaySubscriptionId: "sub-kr-live",
  })
  harness.directory.set(roomList)
  harness.directory.set(resources)
  const liveKeypair = fakeRelayKeypair()
  harness.directory.bindRelay(roomList, fakeRelayKeypair(), "sender")
  harness.directory.bindRelay(resources, liveKeypair, "sender")

  locked = true
  ;(harness.controller as unknown as {
    handleSubscriptionEnded(input: {
      lane: "inventory_event"
      subscription: KernelSubscriptionState
      message: string
      recoverable: boolean
      diagnostic: { code: number; reason: string; wasClean: boolean }
    }): void
  }).handleSubscriptionEnded({
    lane: "inventory_event",
    subscription: roomList,
    message: "kernel subscription ended",
    recoverable: true,
    diagnostic: { code: 4000, reason: "kernel subscription ended", wasClean: false },
  })

  assert.equal(resources.relayKeypair, liveKeypair, "kernel_resources stays bound while room_list ends")
  assert.equal(roomList.relayKeypair, null, "only the ended subscription clears its binding")
  assert.deepEqual(
    harness.events.map(entry => ({ event: entry.event.event, session: "session_id" in entry.event ? entry.event.session_id : null })),
    [{ event: "transport_closed", session: "__room_list__" }],
    "sibling kernel_resources must not receive transport_closed",
  )

  harness.timer.scheduled.shift()!.callback()
  await harness.controller.resumeKernelSubscriptions()
  assert.equal(
    harness.sentSubscriptions.some(entry => entry.subscription.scope === "kernel_resources"),
    false,
    "kernel_resources must not be re-subscribed while locked",
  )
  assert.equal(
    harness.events.some(entry => entry.event.event === "transport_resumed"),
    false,
    "no transport_resumed may fire while locked",
  )

  locked = false
  harness.controller.linkRestored()
  harness.timer.scheduled.shift()!.callback()
  await harness.controller.resumeKernelSubscriptions()
  assert.ok(roomList.relayKeypair !== null, "room_list rebinds on unlock")
  const resumed = harness.events.filter(entry => entry.event.event === "transport_resumed")
  assert.deepEqual(resumed.map(entry => entry.event), [{
    event: "transport_resumed",
    session_id: "__room_list__",
    resumed_from_event_id: null,
    source: "device_unlocked",
  }])
})

test("row 2335: noteDeviceUnlocked clears deviceLockedPause when no subscriptions are pending resume", async () => {
  const harness = reconnectHarness({
    random: () => 0,
    sendRelaySubscribe: async (subscription) => {
      harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")
    },
  })
  const ctrl = harness.controller as unknown as {
    noteDeviceLocked(): void
    noteDeviceUnlocked(): void
    handleSubscriptionEnded(input: {
      lane: "inventory_event"
      subscription: KernelSubscriptionState
      message: string
      recoverable: boolean
      diagnostic: { code: number; reason: string; wasClean: boolean }
    }): void
  }
  // Boot while locked (nothing in directory yet), then unlock.
  ctrl.noteDeviceLocked()
  ctrl.noteDeviceUnlocked()

  // Later while unlocked, room_list ends and resumes: must NOT be tagged device_unlocked.
  const roomList = inventorySubscription()
  harness.directory.set(roomList)
  harness.directory.bindRelay(roomList, fakeRelayKeypair(), "sender")
  ctrl.handleSubscriptionEnded({
    lane: "inventory_event",
    subscription: roomList,
    message: "kernel subscription ended",
    recoverable: true,
    diagnostic: { code: 4000, reason: "kernel subscription ended", wasClean: false },
  })
  harness.timer.scheduled.shift()!.callback()
  await harness.controller.resumeKernelSubscriptions()
  const resumed = harness.events.filter(entry => entry.event.event === "transport_resumed")
  assert.deepEqual(resumed.map(entry => entry.event), [{
    event: "transport_resumed",
    session_id: "__room_list__",
    resumed_from_event_id: null,
  }])
})
