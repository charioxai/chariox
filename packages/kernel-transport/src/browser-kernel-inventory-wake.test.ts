// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import { BrowserKernelClient, type BrowserKernelBootstrap } from "./browser-kernel-client.js"
import { RelayFrameReceiver, relayBinaryHeaderBytes, relayBinaryPayloadBytes, relayRequestProgressGraceMs } from "./browser-relay-frame-transport.js"

function bootstrap(): BrowserKernelBootstrap {
  return {
    relayUrl: "wss://relay.example/socket",
    relayToken: "token",
    relayTokenExpiresAt: "2999-01-01T00:00:00.000Z",
    target: {
      daemonId: "daemon-1",
      kernelRef: "kernel-1",
      localDaemonProtocolVersion: 1040,
      status: "online",
    },
  }
}

test("row 1293: visibilitychange to visible recovers a half-open inventory_event lane within 1 s instead of waiting 30 s", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
  const docListeners = new Map<string, Set<() => void>>()
  const fakeDoc = {
    visibilityState: "hidden",
    addEventListener(type: string, fn: () => void) {
      (docListeners.get(type) ?? docListeners.set(type, new Set()).get(type)!).add(fn)
    },
    removeEventListener(type: string, fn: () => void) {
      docListeners.get(type)?.delete(fn)
    },
  }
  const priorDoc = (globalThis as Record<string, unknown>).document
  Object.defineProperty(globalThis, "document", { value: fakeDoc, configurable: true, writable: true })

  const client = new BrowserKernelClient(bootstrap())
  const timeouts: string[] = []
  let linkRestoredCalls = 0
  const internals = client as unknown as {
    subscriptionController: { subscribeToRoomList(): Promise<"subscribed" | "reused">; directory: { values(): unknown[] } }
    reconnectController: { canRecoverLane(lane: string): boolean; linkRestored(): void }
    socketLifecycle: { isCurrentOpen(lane: string): boolean }
    handleHeartbeatTimeout(lane: string, watchKey: string): void
  }
  t.mock.method(internals.subscriptionController, "subscribeToRoomList", async () => "subscribed")
  t.mock.method(internals.subscriptionController.directory, "values", () => [{ scope: "room_list" }])
  t.mock.method(internals.reconnectController, "canRecoverLane", (lane: string) => lane === "inventory_event")
  t.mock.method(internals.reconnectController, "linkRestored", () => { linkRestoredCalls++ })
  t.mock.method(internals.socketLifecycle, "isCurrentOpen", (lane: string) => lane === "inventory_event")
  t.mock.method(internals, "handleHeartbeatTimeout", (lane: string) => { timeouts.push(lane) })

  try {
    await client.subscribeToRoomList()
    // Tab stayed hidden while network blipped and 7 s passed with no inventory heartbeat.
    t.mock.timers.tick(7_000)
    assert.deepEqual(timeouts, [], "still well under the 30 s idle inventory watchdog")

    fakeDoc.visibilityState = "visible"
    for (const fn of docListeners.get("visibilitychange") ?? []) fn()
    assert.equal(linkRestoredCalls, 1, "returning to visible wakes any throttled reconnect timers")

    t.mock.timers.tick(1_000)
    assert.deepEqual(timeouts, ["inventory_event"], "stale half-open inventory_event lane recovers within 1 s on foreground")
  } finally {
    await client.close()
    if (priorDoc === undefined) delete (globalThis as Record<string, unknown>).document
    else Object.defineProperty(globalThis, "document", { value: priorDoc, configurable: true, writable: true })
  }
})

test("row 1293: online event recovers a stale inventory_event lane within 1 s while preserving full 5 s heartbeat + 1 s tolerance when healthy", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
  const globalListeners = new Map<string, Set<() => void>>()
  const origAdd = globalThis.addEventListener
  const origRemove = globalThis.removeEventListener
  Object.defineProperty(globalThis, "addEventListener", {
    configurable: true,
    writable: true,
    value: (type: string, fn: () => void) => {
      (globalListeners.get(type) ?? globalListeners.set(type, new Set()).get(type)!).add(fn)
    },
  })
  Object.defineProperty(globalThis, "removeEventListener", {
    configurable: true,
    writable: true,
    value: (type: string, fn: () => void) => {
      globalListeners.get(type)?.delete(fn)
    },
  })

  const client = new BrowserKernelClient(bootstrap())
  const owner = {}
  const timeouts: string[] = []
  const internals = client as unknown as {
    subscriptionController: { subscribeToRoomList(): Promise<"subscribed" | "reused">; directory: { values(): unknown[] } }
    reconnectController: { canRecoverLane(lane: string): boolean }
    socketLifecycle: { isCurrentOpen(lane: string): boolean }
    eventDispatcher: { registerOwner(owner: object): void }
    handleHeartbeatTimeout(lane: string, watchKey: string): void
    emitKernelEvent(event: { readonly event: string }, context: { readonly scope: "room_list"; readonly sessionId: string; readonly eventId: number }, lane: "inventory_event", owner: object): void
  }
  internals.eventDispatcher.registerOwner(owner)
  t.mock.method(internals.subscriptionController, "subscribeToRoomList", async () => "subscribed")
  t.mock.method(internals.subscriptionController.directory, "values", () => [{ scope: "room_list" }])
  t.mock.method(internals.reconnectController, "canRecoverLane", (lane: string) => lane === "inventory_event")
  t.mock.method(internals.socketLifecycle, "isCurrentOpen", (lane: string) => lane === "inventory_event")
  t.mock.method(internals, "handleHeartbeatTimeout", (lane: string) => { timeouts.push(lane) })

  try {
    await client.subscribeToRoomList()
    // Case A: healthy lane heard a heartbeat 2.5 s ago; online event must NOT drop it before the 5 s heartbeat + 1 s grace (t = 6 s).
    t.mock.timers.tick(2_500)
    for (const fn of globalListeners.get("online") ?? []) fn()
    t.mock.timers.tick(2_500)
    assert.deepEqual(timeouts, [], "healthy inventory_event lane must not time out at t=5.0 s before its 5 s heartbeat arrives")
    internals.emitKernelEvent(
      { event: "heartbeat" },
      { scope: "room_list", sessionId: "__room_list__", eventId: 1 },
      "inventory_event",
      owner,
    )
    t.mock.timers.tick(2_000)
    assert.deepEqual(timeouts, [], "inbound heartbeat re-armed the normal watchdog")

    // Case B: lane went silent for 6.5 s during a foreground network blip; online event must trip it within 1 s.
    t.mock.timers.tick(4_500)
    for (const fn of globalListeners.get("online") ?? []) fn()
    t.mock.timers.tick(1_000)
    assert.deepEqual(timeouts, ["inventory_event"], "stale half-open inventory_event lane recovers within 1 s after online event")
  } finally {
    await client.close()
    Object.defineProperty(globalThis, "addEventListener", { configurable: true, writable: true, value: origAdd })
    Object.defineProperty(globalThis, "removeEventListener", { configurable: true, writable: true, value: origRemove })
  }
})

test("row 1293: visibilitychange to visible after < 6 s silence arms remaining heartbeat grace on both sides of the threshold", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
  const docListeners = new Map<string, Set<() => void>>()
  const fakeDoc = {
    visibilityState: "hidden",
    addEventListener(type: string, fn: () => void) {
      (docListeners.get(type) ?? docListeners.set(type, new Set()).get(type)!).add(fn)
    },
    removeEventListener(type: string, fn: () => void) {
      docListeners.get(type)?.delete(fn)
    },
  }
  const priorDoc = (globalThis as Record<string, unknown>).document
  Object.defineProperty(globalThis, "document", { value: fakeDoc, configurable: true, writable: true })

  const client = new BrowserKernelClient(bootstrap())
  const owner = {}
  const timeouts: string[] = []
  const internals = client as unknown as {
    subscriptionController: { subscribeToRoomList(): Promise<"subscribed" | "reused">; directory: { values(): unknown[] } }
    reconnectController: { canRecoverLane(lane: string): boolean; linkRestored(): void }
    socketLifecycle: { isCurrentOpen(lane: string): boolean }
    eventDispatcher: { registerOwner(owner: object): void }
    handleHeartbeatTimeout(lane: string, watchKey: string): void
    emitKernelEvent(event: { readonly event: string }, context: { readonly scope: "room_list"; readonly sessionId: string; readonly eventId: number }, lane: "inventory_event", owner: object): void
  }
  internals.eventDispatcher.registerOwner(owner)
  t.mock.method(internals.subscriptionController, "subscribeToRoomList", async () => "subscribed")
  t.mock.method(internals.subscriptionController.directory, "values", () => [{ scope: "room_list" }])
  t.mock.method(internals.reconnectController, "canRecoverLane", (lane: string) => lane === "inventory_event")
  t.mock.method(internals.reconnectController, "linkRestored", () => {})
  t.mock.method(internals.socketLifecycle, "isCurrentOpen", (lane: string) => lane === "inventory_event")
  t.mock.method(internals, "handleHeartbeatTimeout", (lane: string) => { timeouts.push(lane) })

  try {
    await client.subscribeToRoomList()

    // Case A (well below threshold): foreground at 2,000 ms silence preserves full 5 s heartbeat + 1 s grace (4,000 ms left).
    t.mock.timers.tick(2_000)
    fakeDoc.visibilityState = "visible"
    for (const fn of docListeners.get("visibilitychange") ?? []) fn()
    t.mock.timers.tick(3_000)
    assert.deepEqual(timeouts, [], "healthy lane must not time out at t=5,000 ms before its 5 s heartbeat arrives")
    internals.emitKernelEvent(
      { event: "heartbeat" },
      { scope: "room_list", sessionId: "__room_list__", eventId: 1 },
      "inventory_event",
      owner,
    )
    t.mock.timers.tick(2_000)
    assert.deepEqual(timeouts, [], "inbound heartbeat re-armed the normal watchdog")

    // Case B (just below threshold: 5,999 ms silence): foregrounding must tighten to 1,000 ms, NOT wait 24 s.
    fakeDoc.visibilityState = "hidden"
    t.mock.timers.tick(3_999)
    assert.deepEqual(timeouts, [])
    fakeDoc.visibilityState = "visible"
    for (const fn of docListeners.get("visibilitychange") ?? []) fn()
    t.mock.timers.tick(999)
    assert.deepEqual(timeouts, [], "does not trip before the 1 s grace")
    t.mock.timers.tick(1)
    assert.deepEqual(timeouts, ["inventory_event"], "silent lane after 5,999 ms recovers in 1,000 ms on foreground instead of 24 s")
  } finally {
    await client.close()
    if (priorDoc === undefined) delete (globalThis as Record<string, unknown>).document
    else Object.defineProperty(globalThis, "document", { value: priorDoc, configurable: true, writable: true })
  }
})

test("row 1293: visibilitychange to visible at 30 s does not abort an actively progressing inventory transfer, and still times out if it stalls", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
  const docListeners = new Map<string, Set<() => void>>()
  const fakeDoc = {
    visibilityState: "hidden",
    addEventListener(type: string, fn: () => void) {
      (docListeners.get(type) ?? docListeners.set(type, new Set()).get(type)!).add(fn)
    },
    removeEventListener(type: string, fn: () => void) {
      docListeners.get(type)?.delete(fn)
    },
  }
  const priorDoc = (globalThis as Record<string, unknown>).document
  Object.defineProperty(globalThis, "document", { value: fakeDoc, configurable: true, writable: true })

  const client = new BrowserKernelClient(bootstrap())
  const socketCloseListeners = new Set<() => void>()
  const fakeSocket = {
    readyState: WebSocket.OPEN as number,
    addEventListener(type: string, fn: () => void) { if (type === "close") socketCloseListeners.add(fn) },
    removeEventListener(type: string, fn: () => void) { if (type === "close") socketCloseListeners.delete(fn) },
    close() { this.readyState = WebSocket.CLOSED; for (const fn of socketCloseListeners) fn() },
  }
  const receiver = new RelayFrameReceiver(fakeSocket, () => Date.now())
  const timeouts: string[] = []
  const internals = client as unknown as {
    subscriptionController: { subscribeToRoomList(): Promise<"subscribed" | "reused">; directory: { values(): unknown[] } }
    reconnectController: { canRecoverLane(lane: string): boolean; linkRestored(): void }
    socketLifecycle: { isCurrentOpen(lane: string): boolean; socketForLane(lane: string): unknown; isOpen(lane: string): boolean }
    handleHeartbeatTimeout(lane: string, watchKey: string): void
  }
  t.mock.method(internals.subscriptionController, "subscribeToRoomList", async () => "subscribed")
  t.mock.method(internals.subscriptionController.directory, "values", () => [{ scope: "room_list" }])
  t.mock.method(internals.reconnectController, "canRecoverLane", (lane: string) => lane === "inventory_event")
  t.mock.method(internals.reconnectController, "linkRestored", () => {})
  t.mock.method(internals.socketLifecycle, "isCurrentOpen", (lane: string) => lane === "inventory_event")
  t.mock.method(internals.socketLifecycle, "isOpen", (lane: string) => lane === "inventory_event")
  t.mock.method(internals.socketLifecycle, "socketForLane", (lane: string) => lane === "inventory_event" ? fakeSocket : null)
  t.mock.method(internals, "handleHeartbeatTimeout", (lane: string) => { timeouts.push(lane) })

  const chunk = (index: number, totalChunks: number): ArrayBuffer => {
    const totalBytes = totalChunks * relayBinaryPayloadBytes
    const buf = new ArrayBuffer(relayBinaryHeaderBytes + relayBinaryPayloadBytes)
    const view = new DataView(buf)
    view.setUint8(0, 67); view.setUint8(1, 88); view.setUint8(2, 66); view.setUint8(3, 49) // CXB1
    view.setUint32(4, 1)
    view.setUint32(8, index * relayBinaryPayloadBytes)
    view.setUint32(12, totalBytes)
    return buf
  }

  try {
    await client.subscribeToRoomList()
    // Feed 30 valid 16 KiB binary chunks of a 40-chunk transfer at 1 s intervals while hidden.
    for (let i = 0; i < 30; i++) {
      t.mock.timers.tick(1_000)
      assert.equal(receiver.receiveBinary(chunk(i, 40), () => {}), null)
    }
    assert.deepEqual(timeouts, [], "normal 30 s watchdog defers while chunks are arriving")

    // Foreground the tab at t = 30,000 ms while chunks are actively arriving.
    fakeDoc.visibilityState = "visible"
    for (const fn of docListeners.get("visibilitychange") ?? []) fn()
    assert.deepEqual(timeouts, [], "foregrounding must NOT immediately abort an actively progressing inventory transfer")

    // If the transfer now stalls with no more chunks, the progress deadline fires after relayRequestProgressGraceMs (15 s).
    t.mock.timers.tick(relayRequestProgressGraceMs - 1)
    assert.deepEqual(timeouts, [], "does not trip before progress grace expires")
    t.mock.timers.tick(1)
    assert.deepEqual(timeouts, ["inventory_event"], "stalled transfer still times out after progress grace")
  } finally {
    await client.close()
    if (priorDoc === undefined) delete (globalThis as Record<string, unknown>).document
    else Object.defineProperty(globalThis, "document", { value: priorDoc, configurable: true, writable: true })
  }
})

test("row 1293: post-wake chunks keep tracking the 15 s stall deadline from the last valid byte instead of reverting to 30 s", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
  const docListeners = new Map<string, Set<() => void>>()
  const fakeDoc = {
    visibilityState: "hidden",
    addEventListener(type: string, fn: () => void) {
      (docListeners.get(type) ?? docListeners.set(type, new Set()).get(type)!).add(fn)
    },
    removeEventListener(type: string, fn: () => void) {
      docListeners.get(type)?.delete(fn)
    },
  }
  const priorDoc = (globalThis as Record<string, unknown>).document
  Object.defineProperty(globalThis, "document", { value: fakeDoc, configurable: true, writable: true })

  const client = new BrowserKernelClient(bootstrap())
  const socketCloseListeners = new Set<() => void>()
  const fakeSocket = {
    readyState: WebSocket.OPEN as number,
    addEventListener(type: string, fn: () => void) { if (type === "close") socketCloseListeners.add(fn) },
    removeEventListener(type: string, fn: () => void) { if (type === "close") socketCloseListeners.delete(fn) },
    close() { this.readyState = WebSocket.CLOSED; for (const fn of socketCloseListeners) fn() },
  }
  const receiver = new RelayFrameReceiver(fakeSocket, () => Date.now())
  const timeouts: string[] = []
  const internals = client as unknown as {
    subscriptionController: { subscribeToRoomList(): Promise<"subscribed" | "reused">; directory: { values(): unknown[] } }
    reconnectController: { canRecoverLane(lane: string): boolean; linkRestored(): void }
    socketLifecycle: { isCurrentOpen(lane: string): boolean; socketForLane(lane: string): unknown; isOpen(lane: string): boolean }
    handleHeartbeatTimeout(lane: string, watchKey: string): void
  }
  t.mock.method(internals.subscriptionController, "subscribeToRoomList", async () => "subscribed")
  t.mock.method(internals.subscriptionController.directory, "values", () => [{ scope: "room_list" }])
  t.mock.method(internals.reconnectController, "canRecoverLane", (lane: string) => lane === "inventory_event")
  t.mock.method(internals.reconnectController, "linkRestored", () => {})
  t.mock.method(internals.socketLifecycle, "isCurrentOpen", (lane: string) => lane === "inventory_event")
  t.mock.method(internals.socketLifecycle, "isOpen", (lane: string) => lane === "inventory_event")
  t.mock.method(internals.socketLifecycle, "socketForLane", (lane: string) => lane === "inventory_event" ? fakeSocket : null)
  t.mock.method(internals, "handleHeartbeatTimeout", (lane: string) => { timeouts.push(lane) })

  const chunk = (index: number, totalChunks: number): ArrayBuffer => {
    const totalBytes = totalChunks * relayBinaryPayloadBytes
    const buf = new ArrayBuffer(relayBinaryHeaderBytes + relayBinaryPayloadBytes)
    const view = new DataView(buf)
    view.setUint8(0, 67); view.setUint8(1, 88); view.setUint8(2, 66); view.setUint8(3, 49)
    view.setUint32(4, 1)
    view.setUint32(8, index * relayBinaryPayloadBytes)
    view.setUint32(12, totalBytes)
    return buf
  }

  try {
    await client.subscribeToRoomList()
    for (let i = 0; i < 30; i++) {
      t.mock.timers.tick(1_000)
      assert.equal(receiver.receiveBinary(chunk(i, 40), () => {}), null)
    }

    // Show tab at t = 30,000 ms, receive one more chunk at t = 31,000 ms, then stall.
    fakeDoc.visibilityState = "visible"
    for (const fn of docListeners.get("visibilitychange") ?? []) fn()
    assert.deepEqual(timeouts, [])

    t.mock.timers.tick(1_000) // t = 31,000 ms
    assert.equal(receiver.receiveBinary(chunk(30, 40), () => {}), null)

    // At t = 45,000 ms (14 s after chunk 31), transfer is still within 15 s progress grace.
    t.mock.timers.tick(14_000)
    assert.deepEqual(timeouts, [], "still within 15 s of the post-wake chunk at t=45 s")

    // At t = 45,999 ms (14,999 ms after chunk 31), still within grace; at t = 46,000 ms (15,000 ms), must recover!
    t.mock.timers.tick(999)
    assert.deepEqual(timeouts, [])
    t.mock.timers.tick(1)
    assert.deepEqual(timeouts, ["inventory_event"], "stalled post-wake transfer must recover exactly 15 s after the last valid byte, not revert to 30 s")
  } finally {
    await client.close()
    if (priorDoc === undefined) delete (globalThis as Record<string, unknown>).document
    else Object.defineProperty(globalThis, "document", { value: priorDoc, configurable: true, writable: true })
  }
})
