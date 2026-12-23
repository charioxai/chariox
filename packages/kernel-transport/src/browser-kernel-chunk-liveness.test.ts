// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelClient } from "./browser-kernel-client.js"
import type { BrowserKernelControlLiveness, BrowserKernelControlLivenessDeps } from "./browser-kernel-control-liveness.js"
import type { BrowserKernelHeartbeatWatchdog, BrowserKernelHeartbeatWatchdogDeps } from "./browser-kernel-heartbeat-watchdog.js"
import type { BrowserKernelSocketLifecycle } from "./browser-kernel-socket-lifecycle.js"
import { relayChunkBytes } from "./browser-relay-frame-transport.js"

class FakeWebSocket {
  static readonly CONNECTING = 0
  static readonly OPEN = 1
  static readonly CLOSED = 3
  static readonly instances: FakeWebSocket[] = []
  readonly sent: string[] = []
  readyState: number = FakeWebSocket.CONNECTING
  closes = 0
  private readonly handlers = new Map<string, Set<(event: unknown) => void>>()
  binaryType = "blob"
  constructor(readonly url: string, readonly protocols?: string | string[]) { FakeWebSocket.instances.push(this) }
  addEventListener(type: string, handler: (event: unknown) => void): void {
    this.handlers.set(type, (this.handlers.get(type) ?? new Set()).add(handler))
  }
  removeEventListener(type: string, handler: (event: unknown) => void): void { this.handlers.get(type)?.delete(handler) }
  send(payload: string): void { this.sent.push(payload) }
  close(): void { this.closes++; this.readyState = FakeWebSocket.CLOSED; this.emit("close", { code: 1000, reason: "", wasClean: true }) }
  emit(type: string, event: unknown = {}): void {
    if (type === "open") this.readyState = FakeWebSocket.OPEN
    for (const handler of [...(this.handlers.get(type) ?? [])]) handler(event)
  }
}


for (const lane of ["control", "event", "inventory_event"] as const) {
  test(`chunked ${lane} response keeps the production client alive before reassembly`, async (t) => {
    t.mock.timers.enable({ apis: ["Date", "setTimeout"] })
    const globals = globalThis as unknown as Record<string, unknown>
    const originalWindow = globals.window
    const originalWebSocket = globalThis.WebSocket
    globalThis.WebSocket = FakeWebSocket as unknown as typeof WebSocket
    FakeWebSocket.instances.length = 0
    const client = new BrowserKernelClient({
      relayUrl: "wss://relay.example/socket", relayToken: "test-only", relayTokenExpiresAt: "2999-01-01T00:00:00Z",
      target: { kernelRef: "kernel-1", daemonId: "daemon-1", name: "kernel", status: "online" },
    })
    globals.window = { setTimeout: (callback: () => void, ms: number) => globalThis.setTimeout(callback, ms), clearTimeout: (id: number) => globalThis.clearTimeout(id) }
    const internals = client as unknown as {
      socketLifecycle: BrowserKernelSocketLifecycle
      controlLiveness: Pick<BrowserKernelControlLiveness, "noteRequest"> & { deps: BrowserKernelControlLivenessDeps }
      heartbeatWatchdog: Pick<BrowserKernelHeartbeatWatchdog, "noteActivity"> & { deps: BrowserKernelHeartbeatWatchdogDeps }
      frameRouter: { handle(data: unknown): Promise<void> }
    }
    const failures: string[] = []
    const frames: unknown[] = []
    let probes = 0
    t.mock.method(internals.controlLiveness.deps, "oldestPendingAtMs", () => 0)
    t.mock.method(internals.controlLiveness.deps, "probe", () => { probes++; return new Promise(() => {}) })
    t.mock.method(internals.controlLiveness.deps, "lost", (reason: string) => { failures.push(reason) })
    t.mock.method(internals.heartbeatWatchdog.deps, "isActive", () => true)
    t.mock.method(internals.heartbeatWatchdog.deps, "onTimeout", () => { failures.push("event lane silent") })
    t.mock.method(internals.frameRouter, "handle", async (data: unknown) => { frames.push(data) })
    try {
      const opened = internals.socketLifecycle.ensure(lane)
      for (let i = 0; i < 20 && !FakeWebSocket.instances.length; i++) await Promise.resolve()
      const socket = FakeWebSocket.instances[0]!
      assert(socket)
      socket.emit("open")
      socket.emit("message", { data: JSON.stringify({ kind: "client_connected", daemon_public_key: "kernel-public-key" }) })
      await opened
      internals.controlLiveness.noteRequest()
      if (lane !== "control") internals.heartbeatWatchdog.noteActivity(lane)
      const response = JSON.stringify({ kind: "client_response", payload: "x".repeat(3_221_697) })
      for (let offset = 0; offset < response.length; offset += relayChunkBytes) {
        // ~20 s transfer: longer than both the control quiet-link deadline and
        // event heartbeat timeout, without a complete logical frame in between.
        t.mock.timers.tick(100)
        socket.emit("message", { data: JSON.stringify({ kind: "transport_chunk", transfer_id: 1,
          offset, total_bytes: response.length, payload: response.slice(offset, offset + relayChunkBytes) }) })
        if (offset + relayChunkBytes < response.length) assert.equal(frames.length, 0)
      }
      assert(Date.now() >= 19_000)
      assert.equal(failures.length, 0, `validated partial bytes keep both watchdogs alive: ${failures.join(", ")}`)
      assert.deepEqual(frames, [response], "the complete response is delivered once")
      assert.equal(socket.closes, 0)
      if (lane === "control") assert.equal(probes, 0, "a busy control socket needs no silence probe")
      // Progress does not disable either watchdog: silence still loses the link (the inventory lane waits 30 s).
      for (let i = 0; i < 36; i++) t.mock.timers.tick(1000)
      assert.match(failures.join(", "), /kernel did not answer on the control socket/)
      if (lane !== "control") assert.match(failures.join(", "), /event lane silent/)
    } finally { await client.close(); globalThis.WebSocket = originalWebSocket; globals.window = originalWindow }
  })
}

// include the connector's activity callback, which runs
// before a complete event can be attributed to its subscription.
for (const traffic of ["sibling heartbeats", "unfinished chunks"] as const) {
  test(`event watchdog recovers a silent subscription despite ${traffic}`, async t => {
    t.mock.timers.enable({ apis: ["Date", "setTimeout"] })
    const globals = globalThis as unknown as Record<string, unknown>
    const originalWindow = globals.window, originalWebSocket = globalThis.WebSocket
    globalThis.WebSocket = FakeWebSocket as unknown as typeof WebSocket
    FakeWebSocket.instances.length = 0
    const client = new BrowserKernelClient({
      relayUrl: "wss://relay.example/socket", relayToken: "test-only", relayTokenExpiresAt: "2999-01-01T00:00:00Z",
      target: { kernelRef: "kernel-1", daemonId: "daemon-1", name: "kernel", status: "online" },
    })
    globals.window = { setTimeout: (callback: () => void, ms: number) => setTimeout(callback, ms), clearTimeout: (id: number) => clearTimeout(id) }
    const startedAt = Date.now()
    const internals = client as any
    const recoveries: string[] = []
    const owner = {}
    internals.eventDispatcher.registerOwner(owner)
    t.mock.method(internals.heartbeatWatchdog.deps, "isActive", () => true)
    t.mock.method(internals.reconnectController, "canRecoverLane", () => true)
    t.mock.method(internals.reconnectController, "handleEventSocketClosed", () => { recoveries.push("recover") })
    // Replace decryption only; socket framing/activity and the production
    // per-subscription dispatch and recovery paths remain in use.
    t.mock.method(internals.frameRouter, "handle", async () => {
      internals.emitKernelEvent({ event: "heartbeat" }, { scope: "session", sessionId: "healthy", attachmentId: "view", eventId: 1 }, "event", owner)
    })
    try {
      const opened = internals.socketLifecycle.ensure("event")
      for (let i = 0; i < 20 && !FakeWebSocket.instances.length; i++) await Promise.resolve()
      const socket = FakeWebSocket.instances[0]!
      assert.ok(socket)
      socket.emit("open")
      socket.emit("message", { data: JSON.stringify({ kind: "client_connected", daemon_public_key: "kernel-public-key" }) })
      await opened
      internals.heartbeatWatchdog.noteActivity("event", "session:healthy:view")
      internals.heartbeatWatchdog.noteActivity("event", "session:silent:view")
      for (let second = 1; second <= 35 && socket.closes === 0; second++) {
        socket.emit("message", { data: JSON.stringify(traffic === "sibling heartbeats"
          ? { kind: "client_event" }
          : { kind: "transport_chunk", transfer_id: 1, offset: second - 1, total_bytes: 100, payload: "x" }) })
        t.mock.timers.tick(1000)
      }
      assert.equal(socket.closes, 1, "a sibling or a never-ending transfer cannot suppress recovery forever")
      assert.deepEqual(recoveries, ["recover"])
      assert.ok(Date.now() - startedAt <= (traffic === "sibling heartbeats" ? 15_000 : 30_000), "partial transfers get at most one watchdog interval of deferral")
    } finally { await client.close(); globalThis.WebSocket = originalWebSocket; globals.window = originalWindow }
  })
}

// use the connector's real partial-transfer freshness and close path.
for (const chunkGapMs of [500, 2000, 4000]) {
  for (const outcome of ["completes", "stalls"] as const) {
    test(`long inventory transfer survives fresh chunks and reconnects when it ${outcome} with ${chunkGapMs} ms chunk gaps`, async t => {
      t.mock.timers.enable({ apis: ["Date", "setTimeout"] })
      t.mock.method(performance, "now", () => Date.now())
      const globals = globalThis as unknown as Record<string, unknown>
      const originalWindow = globals.window, originalWebSocket = globalThis.WebSocket
      globalThis.WebSocket = FakeWebSocket as unknown as typeof WebSocket
      FakeWebSocket.instances.length = 0
      const client = new BrowserKernelClient({
        relayUrl: "wss://relay.example/socket", relayToken: "test-only", relayTokenExpiresAt: "2999-01-01T00:00:00Z",
        target: { kernelRef: "kernel-1", daemonId: "daemon-1", name: "kernel", status: "online" },
      })
      globals.window = { setTimeout: (callback: () => void, ms: number) => setTimeout(callback, ms), clearTimeout: (id: number) => clearTimeout(id) }
      const internals = client as any
      const frames: unknown[] = [], recoveries: string[] = []
      t.mock.method(internals.heartbeatWatchdog.deps, "isActive", () => true)
      t.mock.method(internals.reconnectController, "canRecoverLane", () => true)
      t.mock.method(internals.reconnectController, "handleEventSocketClosed", () => { recoveries.push("recover") })
      t.mock.method(internals.frameRouter, "handle", async (frame: unknown) => { frames.push(frame) })
      try {
        const opened = internals.socketLifecycle.ensure("inventory_event")
        for (let i = 0; i < 20 && !FakeWebSocket.instances.length; i++) await Promise.resolve()
        const socket = FakeWebSocket.instances[0]!
        assert.ok(socket)
        socket.emit("open")
        socket.emit("message", { data: JSON.stringify({ kind: "client_connected", daemon_public_key: "kernel-public-key" }) })
        await opened
        internals.heartbeatWatchdog.noteActivity("inventory_event", "room_list")
        const response = JSON.stringify({ kind: "client_event", payload: "x".repeat(3_221_697) })
        let chunks = 0
        const chunkBytes = chunkGapMs === 500 ? relayChunkBytes / 2 : relayChunkBytes
        const startedAt = Date.now()
        for (let offset = 0; offset < response.length; offset += chunkBytes) {
          // Full wire-sized chunks can arrive more than a second apart. The
          // watchdog must use request progress grace between those chunks.
          t.mock.timers.tick(chunkGapMs)
          socket.emit("message", { data: JSON.stringify({ kind: "transport_chunk", transfer_id: 1,
            offset, total_bytes: response.length, payload: response.slice(offset, offset + chunkBytes) }) })
          chunks++
          assert.equal(socket.closes, 0, `fresh inventory chunk ${chunks} must retain its socket`)
          if (outcome === "stalls" && Date.now() - startedAt >= 120_000) break
        }
        assert.ok(Date.now() - startedAt >= 120_000, "the inventory makes progress beyond multiple watchdog intervals")
        assert.deepEqual(recoveries, [])
        assert.deepEqual(frames, outcome === "completes" ? [response] : [])
        for (let second = 0; second < 36; second++) t.mock.timers.tick(1000)
        assert.equal(socket.closes, 1, "a completed or stalled transfer must not suppress subsequent silence recovery")
        assert.deepEqual(recoveries, ["recover"])
      } finally { await client.close(); globalThis.WebSocket = originalWebSocket; globals.window = originalWindow }
    })
  }
}
