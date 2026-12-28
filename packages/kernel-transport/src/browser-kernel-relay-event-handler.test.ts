// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import type { DecryptableRelayPayload, EncryptedRelayPayload, RelayKeypair } from "./relay-crypto.js"
import type { KernelSocketLane } from "./browser-kernel-request-correlation.js"
import {
  BrowserKernelEventDispatcher,
  type KernelEvent,
  type KernelEventOwner,
} from "./browser-kernel-events.js"
import {
  BrowserKernelSubscriptionStore,
  type BrowserKernelSubscriptionStorage,
  type KernelEventContext,
  type KernelSubscriptionState,
} from "./browser-kernel-subscriptions.js"
import { BrowserKernelSubscriptionDirectory } from "./browser-kernel-subscription-directory.js"
import { BrowserKernelRelayEventHandler } from "./browser-kernel-relay-event-handler.js"
import type { RelayEventFrame } from "./browser-kernel-transport.js"

test("relay event handler decrypts new events and persists the cursor", async () => {
  const harness = relayEventHandlerHarness({
    decryptPayload: async () => JSON.stringify({
      event: "transport_resumed",
      session_id: "session-1",
      resumed_from_event_id: 4,
    } satisfies KernelEvent),
  })
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")

  await harness.handler.handle(eventFrame({ eventId: 5 }), "event")

  assert.equal(subscription.lastReceivedEventId, 5)
  assert.equal(harness.directory.readStored(subscription.key)?.lastReceivedEventId, 5)
  assert.deepEqual(harness.events[0]?.context, {
    scope: "session",
    sessionId: "session-1",
    attachmentId: "attachment-1",
    eventId: 5,
  })
  assert.equal(harness.events[0]?.lane, "event")
  assert.equal(harness.logs.at(-1)?.event, "relay_event_delivered")
  assert.equal(harness.logs.at(-1)?.fields.eventId, 5)
  assert.equal(harness.rejections.length, 0)
})

test("relay event handler reports a subscription the kernel ended, and keeps it from the consumers", async () => {
  const harness = relayEventHandlerHarness({
    decryptPayload: async () => JSON.stringify({ event: "subscription_ended", session_id: "session-1" } satisfies KernelEvent),
  })
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")

  await harness.handler.handle(eventFrame({ eventId: 5 }), "event")

  assert.deepEqual(harness.ended, [{ lane: "event", subscription }])
  assert.equal(harness.events.length, 0)
  assert.equal(subscription.lastReceivedEventId, 5)
})

test("row 2335: suppresses duplicate wire transport_resumed echoing the exact resumed cursor while delivering cursorless resumes", async () => {
  let payload = JSON.stringify({ event: "transport_resumed", session_id: "session-1", resumed_from_event_id: 42 } satisfies KernelEvent)
  const harness = relayEventHandlerHarness({
    decryptPayload: async () => payload,
  })
  const subscription = sessionSubscription()
  ;(subscription as { expectedKernelResumeFromEventId?: number | null }).expectedKernelResumeFromEventId = 42
  harness.directory.set(subscription)
  harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")

  await harness.handler.handle(eventFrame({ eventId: 43 }), "event")
  assert.equal(harness.events.length, 0, "matching wire cursor echo must be suppressed")
  assert.equal(subscription.lastReceivedEventId, 43, "cursor still advances on suppressed echo")

  ;(subscription as { expectedKernelResumeFromEventId?: number | null }).expectedKernelResumeFromEventId = 43
  payload = JSON.stringify({ event: "transport_resumed", session_id: "session-1", resumed_from_event_id: null } satisfies KernelEvent)
  await harness.handler.handle(eventFrame({ eventId: 44 }), "event")
  assert.equal(harness.events.length, 1, "cursorless kernel resume must still be delivered")
})

test("relay event handler quietly expires unknown subscription bindings", async () => {
  const harness = relayEventHandlerHarness()

  await harness.handler.handle(eventFrame({ eventId: 5 }), "event")

  assert.equal(harness.decryptCount, 0)
  assert.deepEqual(harness.logs, [{
    level: "debug",
    event: "relay_event_unbound_ignored",
    fields: {
      lane: "event",
      subscriptionId: "relay-subscription-1",
      eventId: 5,
    },
  }])
})

test("relay event handler quietly retires packets arriving after unsubscribe", async () => {
  const harness = relayEventHandlerHarness()
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")
  harness.directory.clear(subscription.key)
  await harness.handler.handle(eventFrame({ eventId: 5 }), "event")
  assert.equal(harness.decryptCount, 0)
  assert.equal(harness.events.length, 0)
  assert.deepEqual(harness.logs.map(({level,event}) => ({level,event})), [{level: "debug", event: "relay_event_retired_subscription"}])
})

test("events preceding registration are delivered in order", async () => {
  const harness = relayEventHandlerHarness()
  const first = harness.handler.handle(eventFrame({ eventId: 5 }), "event")
  const second = harness.handler.handle(eventFrame({ eventId: 6 }), "event")
  await new Promise(resolve => setTimeout(resolve, 20))
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")
  const third = harness.handler.handle(eventFrame({ eventId: 7 }), "event")
  await Promise.all([first, second, third])
  assert.deepEqual(harness.events.map(item => item.context?.eventId), [5, 6, 7])
  assert.equal(subscription.lastReceivedEventId, 7)
  assert.equal(harness.logs.filter(item => item.level === "warn").length, 0)
})

test("relay event handler ignores replayed events", async () => {
  const harness = relayEventHandlerHarness()
  const subscription = sessionSubscription({ lastReceivedEventId: 5 })
  harness.directory.set(subscription)
  harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")

  await harness.handler.handle(eventFrame({ eventId: 5 }), "event")

  assert.equal(harness.events.length, 0)
  assert.equal(harness.decryptCount, 0)
  assert.equal(harness.logs[0]?.event, "relay_event_replay_ignored")
  assert.equal(harness.logs[0]?.fields.lastReceivedEventId, 5)
})

test("relay event handler delivers non-contiguous global event ids without synthetic recovery", async () => {
  const harness = relayEventHandlerHarness({
    decryptPayload: async () => JSON.stringify({
      event: "transport_resumed",
      session_id: "session-1",
      resumed_from_event_id: 5,
    } satisfies KernelEvent),
  })
  const subscription = sessionSubscription({ lastReceivedEventId: 5 })
  harness.directory.set(subscription)
  harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")

  await harness.handler.handle(eventFrame({ eventId: 8 }), "event")

  assert.equal(subscription.lastReceivedEventId, 8)
  assert.equal(harness.events.length, 1)
  assert.equal(harness.events[0]?.context?.eventId, 8)
  assert.deepEqual(harness.events[0]?.event, {
    event: "transport_resumed",
    session_id: "session-1",
    resumed_from_event_id: 5,
  })
  assert.equal(harness.logs.some((log) => log.event === "relay_event_sequence_gap"), false)
  assert.equal(harness.logs.at(-1)?.event, "relay_event_delivered")
})

test("relay event handler preserves ingress order when decrypt completion is reversed", async () => {
  const first = deferred<string>()
  const second = deferred<string>()
  const harness = relayEventHandlerHarness({
    decryptPayload: async (payload) => payload.ciphertext === "first" ? first.promise : second.promise,
  })
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")

  const firstHandled = harness.handler.handle(eventFrame({ eventId: 5, ciphertext: "first" }), "event")
  const secondHandled = harness.handler.handle(eventFrame({ eventId: 6, ciphertext: "second" }), "event")
  await Promise.resolve()
  second.resolve(kernelEventJson(6))
  await Promise.resolve()
  assert.equal(harness.events.length, 0)

  first.resolve(kernelEventJson(5))
  await Promise.all([firstHandled, secondHandled])

  assert.deepEqual(harness.events.map((entry) => entry.context?.eventId), [5, 6])
  assert.equal(subscription.lastReceivedEventId, 6)
})

test("relay event handler delivers a valid in-flight event after relay rebind", async () => {
  const decrypted = deferred<string>()
  const harness = relayEventHandlerHarness({
    decryptPayload: async () => decrypted.promise,
  })
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  harness.directory.bindRelay(subscription, fakeRelayKeypair("old"), "sender")

  const handled = harness.handler.handle(eventFrame({ eventId: 5 }), "event")
  await waitFor(() => harness.decryptCount === 1)
  harness.directory.clearRelayBindings()
  harness.directory.bindRelay(subscription, fakeRelayKeypair("new"), "sender")
  decrypted.resolve(kernelEventJson(5))
  await handled

  assert.equal(subscription.lastReceivedEventId, 5)
  assert.equal(harness.directory.readStored(subscription.key)?.lastReceivedEventId, 5)
  assert.deepEqual(harness.events[0]?.context, {
    scope: "session",
    sessionId: "session-1",
    attachmentId: "attachment-1",
    eventId: 5,
  })
  assert.deepEqual(harness.events[0]?.event, {
    event: "transport_resumed",
    session_id: "session-1",
    resumed_from_event_id: 5,
  })
  assert.equal(harness.rejections.length, 0)
  assert.equal(harness.logs.at(-1)?.event, "relay_event_delivered")
})

test("relay event handler drops queued work that was not admitted before relay rebind", async () => {
  const firstDecrypted = deferred<string>()
  const harness = relayEventHandlerHarness({
    decryptPayload: async (payload) => payload.ciphertext === "first"
      ? firstDecrypted.promise
      : kernelEventJson(6),
  })
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  harness.directory.bindRelay(subscription, fakeRelayKeypair("old"), "sender")

  const firstHandled = harness.handler.handle(eventFrame({ eventId: 5, ciphertext: "first" }), "event")
  await waitFor(() => harness.decryptCount === 1)
  const queuedHandled = harness.handler.handle(eventFrame({ eventId: 6, ciphertext: "queued" }), "event")

  harness.directory.clearRelayBindings()
  harness.directory.bindRelay(subscription, fakeRelayKeypair("new"), "sender")
  firstDecrypted.resolve(kernelEventJson(5))
  await Promise.all([firstHandled, queuedHandled])

  assert.deepEqual(harness.events.map((entry) => entry.context?.eventId), [5])
  assert.equal(harness.decryptCount, 1)
  assert.equal(subscription.lastReceivedEventId, 5)
  assert.equal(harness.logs.at(-1)?.event, "relay_event_stale_binding_ignored")
  assert.equal(harness.logs.at(-1)?.fields.phase, "before_decrypt")
})

test("relay event handler drops session events whose payload targets another session", async () => {
  const harness = relayEventHandlerHarness({
    decryptPayload: async () => JSON.stringify({
      event: "heartbeat",
      session_id: "session-other",
    } satisfies KernelEvent),
  })
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")

  await harness.handler.handle(eventFrame({ eventId: 6 }), "event")

  assert.equal(subscription.lastReceivedEventId, null)
  assert.equal(harness.directory.readStored(subscription.key), null)
  assert.equal(harness.events.length, 0)
  assert.equal(harness.rejections.length, 0)
  assert.equal(harness.logs[0]?.event, "relay_event_session_mismatch")
  assert.equal(harness.logs[0]?.fields.eventSessionId, "session-other")
})

test("relay event handler drops mismatched session snapshot payloads", async () => {
  const harness = relayEventHandlerHarness({
    decryptPayload: async () => JSON.stringify({
      event: "session_snapshot",
      session: { id: "session-other" },
      provider_run: null,
      agent_activity: {},
    } satisfies KernelEvent),
  })
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")

  await harness.handler.handle(eventFrame({ eventId: 7 }), "event")

  assert.equal(subscription.lastReceivedEventId, null)
  assert.equal(harness.directory.readStored(subscription.key), null)
  assert.equal(harness.events.length, 0)
  assert.equal(harness.rejections.length, 0)
  assert.equal(harness.logs[0]?.event, "relay_event_session_mismatch")
  assert.equal(harness.logs[0]?.fields.event, "session_snapshot")
})

test("relay event handler rejects pending event lane work on decrypt failures", async () => {
  const harness = relayEventHandlerHarness({
    decryptPayload: async () => {
      throw new Error("decrypt failed")
    },
  })
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")

  await harness.handler.handle(eventFrame({ eventId: 5 }), "event")

  assert.deepEqual(harness.rejections, [{ message: "kernel event decrypt failed", lane: "event" }])
  assert.equal(harness.events.length, 0)
  assert.equal(harness.logs[0]?.event, "relay_event_decrypt_failed")
  assert.equal(harness.logs[0]?.fields.stage, "decrypt")
  assert.equal("message" in (harness.logs[0]?.fields ?? {}), false)
})

test("relay event handler reports JSON-stage failures without payload or error details", async () => {
  const harness = relayEventHandlerHarness({
    decryptPayload: async () => "{not-json",
  })
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")

  await harness.handler.handle(eventFrame({ eventId: 5 }), "event")

  assert.equal(subscription.lastReceivedEventId, null)
  assert.equal(harness.directory.readStored(subscription.key), null)
  assert.deepEqual(harness.rejections, [{ message: "kernel event JSON decode failed", lane: "event" }])
  assert.equal(harness.events.length, 0)
  assert.equal(harness.logs[0]?.event, "relay_event_json_failed")
  assert.equal(harness.logs[0]?.fields.stage, "json")
  assert.equal("message" in (harness.logs[0]?.fields ?? {}), false)
  assert.equal("payload" in (harness.logs[0]?.fields ?? {}), false)
})

test("relay event handler retries only the failed consumer without replaying terminal effects", async () => {
  let throwFromSecondConsumer = true
  let sessionRefreshes = 0
  let secondConsumerCalls = 0
  const dispatcher = new BrowserKernelEventDispatcher()
  dispatcher.add(event => {
    if (event.event === "workflow_run_updated") sessionRefreshes += 1
  })
  dispatcher.add(() => {
    secondConsumerCalls += 1
    if (throwFromSecondConsumer) {
      throw new Error("consumer failure must not be logged")
    }
  })
  const harness = relayEventHandlerHarness({
    decryptPayload: async () => JSON.stringify({
      event: "workflow_run_updated",
      session_id: "session-1",
      workflow_run: { id: "run-1" },
    } satisfies KernelEvent),
    emitKernelEvent: (event, context, _lane, owner) => dispatcher.emit(event, context, owner),
  })
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")
  dispatcher.registerOwner(subscription)

  await harness.handler.handle(eventFrame({ eventId: 5 }), "event")

  assert.equal(subscription.lastReceivedEventId, null)
  assert.equal(harness.directory.readStored(subscription.key), null)
  assert.deepEqual(harness.rejections, [{ message: "kernel event delivery failed", lane: "event" }])
  assert.equal(harness.logs[0]?.event, "relay_event_delivery_failed")
  assert.equal(harness.logs[0]?.fields.stage, "delivery")
  assert.equal("message" in (harness.logs[0]?.fields ?? {}), false)
  assert.equal(sessionRefreshes, 1)
  assert.equal(secondConsumerCalls, 1)

  throwFromSecondConsumer = false
  await harness.handler.handle(eventFrame({ eventId: 5 }), "event")

  assert.equal(subscription.lastReceivedEventId, 5)
  assert.equal(harness.directory.readStored(subscription.key)?.lastReceivedEventId, 5)
  assert.equal(harness.events.length, 2)
  assert.equal(sessionRefreshes, 1)
  assert.equal(secondConsumerCalls, 2)
  assert.equal(harness.logs.at(-1)?.event, "relay_event_delivered")

  await harness.handler.handle(eventFrame({ eventId: 5 }), "event")

  assert.equal(harness.events.length, 2)
  assert.equal(sessionRefreshes, 1)
  assert.equal(secondConsumerCalls, 2)
  assert.equal(harness.logs.at(-1)?.event, "relay_event_replay_ignored")
})

test("relay event handler does not advance past a failed event before its retry", async () => {
  let failEventFive = true
  const firstConsumerEvents: number[] = []
  const dispatcher = new BrowserKernelEventDispatcher()
  dispatcher.add((_event, context) => {
    firstConsumerEvents.push(context?.eventId ?? -1)
  })
  dispatcher.add((_event, context) => {
    if (context?.eventId === 5 && failEventFive) {
      throw new Error("consumer failure must be retried")
    }
  })
  const harness = relayEventHandlerHarness({
    decryptPayload: async () => JSON.stringify({
      event: "workflow_run_updated",
      session_id: "session-1",
      workflow_run: { id: "run-1" },
    } satisfies KernelEvent),
    emitKernelEvent: (event, context, _lane, owner) => dispatcher.emit(event, context, owner),
  })
  const subscription = sessionSubscription()
  harness.directory.set(subscription)
  harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")
  dispatcher.registerOwner(subscription)

  await harness.handler.handle(eventFrame({ eventId: 5, ciphertext: "five" }), "event")
  await harness.handler.handle(eventFrame({ eventId: 6, ciphertext: "six" }), "event")

  assert.equal(subscription.lastReceivedEventId, null)
  assert.deepEqual(firstConsumerEvents, [5])

  failEventFive = false
  await harness.handler.handle(eventFrame({ eventId: 5, ciphertext: "five" }), "event")
  assert.equal(subscription.lastReceivedEventId, 5)
  await harness.handler.handle(eventFrame({ eventId: 6, ciphertext: "six" }), "event")

  assert.equal(subscription.lastReceivedEventId, 6)
  assert.deepEqual(firstConsumerEvents, [5, 6])
})

function relayEventHandlerHarness(options: {
  readonly decryptPayload?: (payload: DecryptableRelayPayload) => Promise<string>
  readonly emitKernelEvent?: (
    event: KernelEvent,
    context: KernelEventContext,
    lane: KernelSocketLane,
    owner: KernelEventOwner,
  ) => void
} = {}): {
  readonly handler: BrowserKernelRelayEventHandler
  readonly directory: BrowserKernelSubscriptionDirectory
  readonly events: Array<{ event: KernelEvent; context?: KernelEventContext; lane: KernelSocketLane }>
  readonly rejections: Array<{ message: string; lane?: KernelSocketLane }>
  readonly logs: Array<{ level: string; event: string; fields: Record<string, unknown> }>
  readonly decryptCount: number
  readonly ended: Array<{ lane: KernelSocketLane; subscription: KernelSubscriptionState }>
} {
  let decryptCount = 0
  const directory = new BrowserKernelSubscriptionDirectory(
    new BrowserKernelSubscriptionStore("test", memoryStorage()),
  )
  const events: Array<{ event: KernelEvent; context?: KernelEventContext; lane: KernelSocketLane }> = []
  const rejections: Array<{ message: string; lane?: KernelSocketLane }> = []
  const logs: Array<{ level: string; event: string; fields: Record<string, unknown> }> = []
  const ended: Array<{ lane: KernelSocketLane; subscription: KernelSubscriptionState }> = []
  const handler = new BrowserKernelRelayEventHandler({
    subscriptionDirectory: directory,
    emitKernelEvent: (event, context, lane, owner) => {
      events.push({ event, context, lane })
      options.emitKernelEvent?.(event, context, lane, owner)
    },
    subscriptionEnded: (lane, subscription) => ended.push({ lane, subscription }),
    rejectPending: (message, lane) => rejections.push({ message, lane }),
    logTransport: (level, event, fields) => logs.push({ level, event, fields }),
    decryptPayload: async (_privateKey, payload) => {
      decryptCount += 1
      return options.decryptPayload?.(payload) ?? JSON.stringify({ event: "transport_resumed", session_id: "session-1" })
    },
  })
  return {
    handler,
    directory,
    events,
    rejections,
    logs,
    ended,
    get decryptCount() {
      return decryptCount
    },
  }
}

function sessionSubscription(input: {
  readonly lastReceivedEventId?: number | null
} = {}): KernelSubscriptionState {
  return {
    key: "session:session-1:attachment-1",
    sessionId: "session-1",
    attachmentId: "attachment-1",
    scope: "session",
    relaySubscriptionId: "relay-subscription-1",
    relayKeypair: null,
    lastReceivedEventId: input.lastReceivedEventId ?? null,
  }
}

function eventFrame(input: { readonly eventId: number; readonly ciphertext?: string }): RelayEventFrame {
  return {
    kind: "client_event",
    subscription_id: "relay-subscription-1",
    event_id: input.eventId,
    encrypted_event: fakeEncryptedPayload(input.ciphertext),
  }
}

function fakeRelayKeypair(identity = "default"): RelayKeypair {
  return {
    privateKey: { identity } as unknown as CryptoKey,
    publicKeyBase64: `public-key-${identity}`,
  }
}

function fakeEncryptedPayload(ciphertext = "ciphertext"): EncryptedRelayPayload {
  return {
    sender_public_key: "sender",
    nonce: "nonce",
    ciphertext,
  }
}

function kernelEventJson(resumedFromEventId: number): string {
  return JSON.stringify({
    event: "transport_resumed",
    session_id: "session-1",
    resumed_from_event_id: resumedFromEventId,
  } satisfies KernelEvent)
}

test("row 2394: coalesces superseded queued kernel_resource_changed snapshots so a waking page never flashes an already-ended answered call", async () => {
  const firstDecrypt = deferred<string>()
  const secondDecrypt = deferred<string>()
  const thirdDecrypt = deferred<string>()
  const payloads = new Map<string, Promise<string>>([
    ["calls-active", firstDecrypt.promise],
    ["inbox-update", secondDecrypt.promise],
    ["calls-ended", thirdDecrypt.promise],
  ])
  const harness = relayEventHandlerHarness({
    decryptPayload: async (payload) => payloads.get(typeof payload.ciphertext === "string" ? payload.ciphertext : "") ?? Promise.resolve(kernelEventJson(99)),
  })
  const subscription: KernelSubscriptionState = {
    ...sessionSubscription(),
    key: "kernel_resources:__kernel_resources__:attachment-1",
    sessionId: "__kernel_resources__",
    scope: "kernel_resources",
  }
  harness.directory.set(subscription)
  harness.directory.bindRelay(subscription, fakeRelayKeypair(), "sender")

  const first = harness.handler.handle(eventFrame({ eventId: 10, ciphertext: "calls-active" }), "inventory_event")
  const second = harness.handler.handle(eventFrame({ eventId: 11, ciphertext: "inbox-update" }), "inventory_event")
  const third = harness.handler.handle(eventFrame({ eventId: 12, ciphertext: "calls-ended" }), "inventory_event")

  firstDecrypt.resolve(JSON.stringify({
    event: "kernel_resource_changed",
    resource: "calls",
    params: {},
    revision: "rev-10",
    body: { snapshot: { data: { open_calls: [{ call_id: "c1", state: "active" }] } } },
  }))
  secondDecrypt.resolve(JSON.stringify({
    event: "kernel_resource_changed",
    resource: "person_inbox",
    params: {},
    revision: "rev-11",
    body: { snapshot: { data: { items: [] } } },
  }))
  thirdDecrypt.resolve(JSON.stringify({
    event: "kernel_resource_changed",
    resource: "calls",
    params: {},
    revision: "rev-12",
    body: { snapshot: { data: { open_calls: [] } } },
  }))

  await Promise.all([first, second, third])

  assert.equal(subscription.lastReceivedEventId, 12)
  const emitted = harness.events.map((item) => {
    const e = item.event as { readonly resource?: string; readonly revision?: string }
    return `${e.resource}:${e.revision}`
  })
  assert.deepEqual(
    emitted,
    ["person_inbox:rev-11", "calls:rev-12"],
    "superseded queued calls:active snapshot must not emit ahead of queued calls:ended snapshot",
  )

  // Uncontended live calls snapshot still delivers immediately.
  payloads.set("calls-live", Promise.resolve(JSON.stringify({
    event: "kernel_resource_changed",
    resource: "calls",
    params: {},
    revision: "rev-13",
    body: { snapshot: { data: { open_calls: [{ call_id: "c2", state: "active" }] } } },
  })))
  await harness.handler.handle(eventFrame({ eventId: 13, ciphertext: "calls-live" }), "inventory_event")
  assert.equal(harness.events.length, 3)
  assert.equal((harness.events[2]!.event as { readonly revision?: string }).revision, "rev-13")

  // If delivering a buffered earlier resource throws, stop before emitting the trailing event or advancing past the failure.
  let failInbox = true
  const failHarness = relayEventHandlerHarness({
    decryptPayload: async (payload) => payloads.get(typeof payload.ciphertext === "string" ? payload.ciphertext : "") ?? Promise.resolve(kernelEventJson(99)),
    emitKernelEvent: (event) => {
      if (failInbox && (event as { readonly resource?: string }).resource === "person_inbox") {
        failInbox = false
        throw new Error("consumer failure")
      }
    },
  })
  const sub2: KernelSubscriptionState = {
    ...sessionSubscription({ lastReceivedEventId: 9 }),
    key: "kernel_resources:__kernel_resources__:attachment-2",
    sessionId: "__kernel_resources__",
    scope: "kernel_resources",
  }
  failHarness.directory.set(sub2)
  failHarness.directory.bindRelay(sub2, fakeRelayKeypair(), "sender")
  const d1 = deferred<string>()
  const d2 = deferred<string>()
  payloads.set("f1", d1.promise)
  payloads.set("f2", d2.promise)
  const p1 = failHarness.handler.handle(eventFrame({ eventId: 10, ciphertext: "f1" }), "inventory_event")
  const p2 = failHarness.handler.handle(eventFrame({ eventId: 11, ciphertext: "f2" }), "inventory_event")
  d1.resolve(JSON.stringify({ event: "kernel_resource_changed", resource: "person_inbox", params: {}, revision: "r1", body: { snapshot: { data: {} } } }))
  d2.resolve(JSON.stringify({ event: "kernel_resource_changed", resource: "calls", params: {}, revision: "r2", body: { snapshot: { data: { open_calls: [] } } } }))
  await Promise.all([p1, p2])
  assert.equal(sub2.lastReceivedEventId, 9, "cursor must not advance past a failed buffered resource delivery")
  assert.equal(failHarness.rejections.length, 1)
})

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
