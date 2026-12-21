// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import type { KernelSocketLane } from "./browser-kernel-request-correlation.js"
import type { OpenBrowserKernelWebSocketInput } from "./browser-kernel-socket-connector.js"
import { BrowserKernelSocketLifecycle } from "./browser-kernel-socket-lifecycle.js"
import { BrowserKernelRenewalDeniedError } from "./browser-kernel-bootstrap-state.js"
import { clearKernelTargetAway, isKernelTargetAway } from "./kernel-target-away.js"
import { KernelTargetPresence } from "./browser-kernel-target-presence.js"

test("socket lifecycle refreshes bootstrap and opens lane sockets", async () => {
  const harness = socketLifecycleHarness()

  const socket = await harness.lifecycle.ensure("control")

  assert.equal(socket, harness.sockets[0])
  assert.equal(harness.refreshCount, 1)
  assert.equal(harness.lifecycle.daemonPublicKey("control"), "control-public-key")
  assert.deepEqual(harness.openInputs.map((input) => ({
    lane: input.lane,
    relayUrl: input.relayUrl,
    relayToken: input.relayToken,
    target: input.target,
    attempt: input.attempt,
  })), [{
    lane: "control",
    relayUrl: "wss://relay.example.test",
    relayToken: "relay-token",
    target: { daemon_id: "daemon-1" },
    attempt: 1,
  }])
})

test("a restarting kernel is not asked for a local connection grant through the relay", async () => {
  let now = 0
  const presence = new KernelTargetPresence({ nowMs: () => now, probe: async () => { throw new Error("Selected relay kernel target is not online; next: start it") } })
  let localAttempts = 0
  const harness = socketLifecycleHarness({ targetPresence: presence, openLocalSocket: async () => { localAttempts += 1; return null } })
  presence.note("target daemon disconnected from relay")
  await assert.rejects(harness.lifecycle.ensure("inventory_event"), /not online/)
  assert.equal(localAttempts, 0, "the local grant request is a relay socket the relay would refuse")
  assert.equal(harness.openInputs.length, 0)
})

test("a restarting kernel costs one refused socket, then connects wait for the target to be online", async () => {
  let now = 0
  let online = false
  const presence = new KernelTargetPresence({ nowMs: () => now, probe: async () => { if (!online) throw new Error("Selected relay kernel target is not online; next: start it") } })
  const harness = socketLifecycleHarness({ targetPresence: presence, failRelayUrls: new Set(["wss://relay.example.test"]) })
  await assert.rejects(harness.lifecycle.ensure("event"))
  assert.equal(harness.openInputs.length, 1)
  presence.note("target daemon is not connected to relay")
  for (now = 1_000; now < 15_000; now += 2_000) {
    await assert.rejects(harness.lifecycle.ensure("event"), /not online/)
    await assert.rejects(harness.lifecycle.ensure("inventory_event"), /not online/)
  }
  assert.equal(harness.openInputs.length, 1, "no socket while the target is away")
})

for (const [carrier, closeReason] of [["relay", "target daemon disconnected from relay"], ["direct link", "daemon shutting down"]]) test(`a refused connect while the kernel is back from a hot reload does not wait for a Cloud refresh (${carrier} close)`, async () => {
  let now = 0
  const presence = new KernelTargetPresence({ nowMs: () => now, probe: async () => { throw new Error("the Cloud is not asked") } })
  let refreshes = 0
  let failMessage = "target daemon is not connected to relay"
  const harness = socketLifecycleHarness({
    targetPresence: presence,
    failRelayUrls: new Set(["wss://relay.example.test"]),
    failMessage: () => failMessage,
    refreshBootstrapAfterFailure: async () => {
      refreshes += 1
      await new Promise(resolve => setTimeout(resolve, 50))
    },
  })
  presence.note(closeReason, true)
  for (now = 250; now < 2_000; now += 250) {
    await assert.rejects(harness.lifecycle.ensure("event"), /not connected/)
  }
  assert.equal(refreshes, 0, "a reloading kernel's refusal is no reason to read the Cloud")
  assert.equal(harness.openInputs.length, 7)
  // Any other failure, such as an expired relay token, still renews through the Cloud.
  failMessage = "relay token expired"
  await assert.rejects(harness.lifecycle.ensure("event"), /expired/)
  assert.equal(refreshes, 1)
})

test("a direct link closed for a hot reload reaches the reconnect controller and the reload window, before any reconnect", async () => {
  let now = 0, refreshes = 0, localOpens = 0
  const presence = new KernelTargetPresence({ nowMs: () => now, probe: async () => { throw new Error("the Cloud is not asked") } })
  const inputs: Parameters<NonNullable<ConstructorParameters<typeof BrowserKernelSocketLifecycle>[0]["openLocalSocket"]>>[0][] = []
  const harness = socketLifecycleHarness({
    targetPresence: presence,
    failRelayUrls: new Set(["wss://relay.example.test"]),
    failMessage: () => "target daemon is not connected to relay",
    refreshBootstrapAfterFailure: async () => { refreshes += 1; await new Promise(resolve => setTimeout(resolve, 50)) },
    openLocalSocket: async (input) => {
      if (localOpens++ > 0) return null
      const socket = new FakeSocket(); inputs.push(input)
      input.onConnected(socket as unknown as WebSocket, "local-key")
      return socket as unknown as WebSocket
    },
  })
  await harness.lifecycle.ensure("control")
  inputs[0]!.onMessage(JSON.stringify({ kind: "close", reason: "daemon shutting down", kernel_reload: true }))
  assert.deepEqual(harness.closes.map(close => close.kernelReload), [true], "the reconnect controller hears that it is a reload")
  for (now = 250; now < 2_000; now += 250) await assert.rejects(harness.lifecycle.ensure("event"), /not connected/)
  assert.equal(refreshes, 0, "the first refused reconnects of a reload do not read the Cloud")
})

test("a kernel back from a restart tells the direct carrier before the local attempt", async () => {
  let now = 0
  let online = false
  let returned = 0
  const presence = new KernelTargetPresence({ nowMs: () => now, probe: async () => { if (!online) throw new Error("Selected relay kernel target is not online; next: start it") } })
  const returnedBeforeAttempt: number[] = []
  const harness = socketLifecycleHarness({
    targetPresence: presence,
    onTargetReturned: () => { returned += 1 },
    openLocalSocket: async () => { returnedBeforeAttempt.push(returned); return null },
  })
  presence.note("target daemon disconnected from relay")
  await assert.rejects(harness.lifecycle.ensure("event"), /not online/)
  assert.equal(returned, 0, "still away")
  online = true
  now = 60_000
  await harness.lifecycle.ensure("event")
  assert.equal(returned, 1)
  assert.deepEqual(returnedBeforeAttempt, [1], "the cooldown is reset before the direct attempt")
  await harness.lifecycle.ensure("inventory_event")
  assert.equal(returned, 1, "a kernel that never left reports nothing")
})

test("Row 774: openLocal and refreshed relay fallback both clear targetPresence via noteConnected", async t => {
  const localRef = "daemon-local-774"
  const fallbackRef = "daemon-fallback-774"
  t.after(() => { clearKernelTargetAway(localRef); clearKernelTargetAway(fallbackRef) })

  // 1) openLocal return path clears away state on targetPresence.
  let now = 0
  let probes = 0
  const localPresence = new KernelTargetPresence({ nowMs: () => now, targetRef: () => localRef, probe: async () => { probes += 1 } })
  localPresence.note("target daemon disconnected from relay")
  assert.equal(isKernelTargetAway(localRef), true)
  now = 10_000
  const localHarness = socketLifecycleHarness({
    targetPresence: localPresence,
    openLocalSocket: async (input) => {
      const socket = new FakeSocket()
      input.onConnected(socket as unknown as WebSocket, "local-key")
      return socket as unknown as WebSocket
    },
  })
  await localHarness.lifecycle.ensure("control")
  assert.equal(isKernelTargetAway(localRef), false, "openLocal clears target-away mark via noteConnected()")
  const probesAfterLocal = probes
  assert.equal(await localPresence.admit(), null, "openLocal leaves targetPresence clear without re-probing")
  assert.equal(probes, probesAfterLocal)

  // 2) openRelayUrls fallback after bootstrap refresh clears away state recorded by the first failure.
  let fallbackProbes = 0
  let relayUrls = ["wss://relay-old.example.test"]
  const fallbackPresence = new KernelTargetPresence({
    nowMs: () => 0,
    targetRef: () => fallbackRef,
    probe: async () => { fallbackProbes += 1; throw new Error("Selected relay kernel target is not online") },
  })
  const fallbackHarness = socketLifecycleHarness({
    targetPresence: fallbackPresence,
    relayUrls: () => relayUrls,
    failRelayUrls: new Set(["wss://relay-old.example.test"]),
    failMessage: () => "target daemon is not connected to relay",
    refreshBootstrapAfterFailure: async () => { relayUrls = ["wss://relay-new.example.test"] },
  })
  await fallbackHarness.lifecycle.ensure("control")
  assert.equal(isKernelTargetAway(fallbackRef), false, "refreshed relay fallback clears target-away mark via noteConnected()")
  assert.equal(await fallbackPresence.admit(), null, "refreshed relay fallback leaves targetPresence clear")
  assert.equal(fallbackProbes, 0)
})

test("clearing an empty lane does not report a carrier change", async () => {
  let changes = 0
  const harness = socketLifecycleHarness({ onCarrierChanged: () => { changes += 1 } })
  harness.lifecycle.clear("inventory_event")
  assert.equal(changes, 0)
  await harness.lifecycle.ensure("inventory_event")
  assert.equal(changes, 1)
  await harness.lifecycle.close("inventory_event")
  assert.equal(changes, 2)
  await harness.lifecycle.close("inventory_event")
  assert.equal(changes, 2)
})

test("socket lifecycle reuses open and in-flight lane sockets", async () => {
  const harness = socketLifecycleHarness({ deferOpen: true })

  const first = harness.lifecycle.ensure("event")
  const second = harness.lifecycle.ensure("event")
  await flushMicrotasks()

  assert.equal(harness.openInputs.length, 1)
  harness.resolveOpen?.(harness.sockets[0]!)
  assert.equal(await first, harness.sockets[0])
  assert.equal(await second, harness.sockets[0])
  assert.equal(await harness.lifecycle.ensure("event"), harness.sockets[0])
  assert.equal(harness.refreshCount, 1)
  assert.equal(harness.openInputs.length, 1)
})

test("replacing a closing socket reports retirement before its delayed close callback", async () => {
  const harness = socketLifecycleHarness()
  const oldSocket = await harness.lifecycle.ensure("control")
  harness.sockets[0]!.readyState = WebSocket.CLOSING

  const replacement = await harness.lifecycle.ensure("control")

  assert.notEqual(replacement, oldSocket)
  assert.deepEqual(harness.closes, [{
    lane: "control",
    message: "relay socket retired before close callback",
    code: undefined,
  }])
  harness.openInputs[0]!.onClosed(oldSocket, "delayed close", { code: 1006 })
  assert.equal(harness.closes.length, 1)
  assert.equal(await harness.lifecycle.ensure("control"), replacement)
})

test("socket lifecycle ignores stale socket callbacks after lane clear", async () => {
  const harness = socketLifecycleHarness({ deferOpen: true })

  const pending = harness.lifecycle.ensure("event")
  await flushMicrotasks()

  harness.lifecycle.clear("event")
  harness.resolveOpens[0]?.(harness.sockets[0]!)

  await assert.rejects(pending, /stale browser websocket connection attempt/)
  assert.equal(harness.sockets[0]?.readyState, WebSocket.CLOSED)
  assert.equal(harness.lifecycle.daemonPublicKey("event"), null)
  assert.equal(harness.lifecycle.isOpen("event"), false)

  harness.openInputs[0]?.onMessage("stale-frame")
  harness.openInputs[0]?.onClosed(harness.sockets[0]! as unknown as WebSocket, "stale close", {
    code: 1006,
    wasClean: false,
  })

  assert.deepEqual(harness.messages, [])
  assert.deepEqual(harness.closes, [])
  assert.ok(harness.logs.every(log => log.event === "relay_websocket_close_requested"))
})

test("socket lifecycle keeps newer lane connect when stale connect settles", async () => {
  const harness = socketLifecycleHarness({ deferOpen: true })

  const staleConnect = harness.lifecycle.ensure("event").catch((error: unknown) => error)
  await flushMicrotasks()
  harness.lifecycle.clear("event")
  const currentConnect = harness.lifecycle.ensure("event")
  await flushMicrotasks()

  assert.equal(harness.openInputs.length, 2)
  harness.resolveOpens[0]?.(harness.sockets[0]!)
  assert.match(String(await staleConnect), /stale browser websocket connection attempt/)
  await flushMicrotasks()
  void harness.lifecycle.ensure("event")
  await flushMicrotasks()

  assert.equal(harness.openInputs.length, 2)
  harness.resolveOpens[1]?.(harness.sockets[1]!)
  assert.equal(await currentConnect, harness.sockets[1])
  assert.equal(harness.lifecycle.daemonPublicKey("event"), "event-public-key")
})

test("socket lifecycle coalesces bootstrap refresh across lane reconnects", async () => {
  const harness = socketLifecycleHarness()

  const [controlSocket, eventSocket] = await Promise.all([
    harness.lifecycle.ensure("control"),
    harness.lifecycle.ensure("event"),
  ])

  assert.equal(controlSocket, harness.sockets[0])
  assert.equal(eventSocket, harness.sockets[1])
  assert.equal(harness.refreshCount, 1)
  assert.deepEqual(harness.openInputs.map((input) => input.lane), ["control", "event"])
})

test("socket lifecycle keeps terminal and inventory event lanes independent", async () => {
  const harness = socketLifecycleHarness()

  const [terminalSocket, inventorySocket] = await Promise.all([
    harness.lifecycle.ensure("event"),
    harness.lifecycle.ensure("inventory_event"),
  ])

  assert.equal(terminalSocket, harness.sockets[0])
  assert.equal(inventorySocket, harness.sockets[1])
  assert.deepEqual(harness.openInputs.map((input) => input.lane), ["event", "inventory_event"])
  assert.equal(harness.lifecycle.daemonPublicKey("event"), "event-public-key")
  assert.equal(harness.lifecycle.daemonPublicKey("inventory_event"), "inventory_event-public-key")

  await harness.lifecycle.close("event")

  assert.equal(harness.lifecycle.isOpen("event"), false)
  assert.equal(harness.lifecycle.isOpen("inventory_event"), true)
})

test("socket lifecycle falls back to the next relay endpoint during connect", async () => {
  const harness = socketLifecycleHarness({
    relayUrls: [
      "wss://primary.example.test/socket?token=secret",
      "wss://secondary.example.test/socket",
    ],
    failRelayUrls: new Set(["wss://primary.example.test/socket?token=secret"]),
  })

  const socket = await harness.lifecycle.ensure("control")

  assert.equal(socket, harness.sockets[0])
  assert.deepEqual(harness.openInputs.map((input) => ({
    relayUrl: input.relayUrl,
    attempt: input.attempt,
  })), [{
    relayUrl: "wss://primary.example.test/socket?token=secret",
    attempt: 1,
  }, {
    relayUrl: "wss://secondary.example.test/socket",
    attempt: 2,
  }])
  assert.deepEqual(harness.logs, [{
    level: "info",
    event: "relay_websocket_endpoint_retry",
    fields: {
      lane: "control",
      failedRelayUrl: "wss://primary.example.test/socket",
      nextRelayUrl: "wss://secondary.example.test/socket",
      target: { daemon_id: "daemon-1" },
    },
  }])
})

test("socket lifecycle diagnostics never echo a malformed relay URL", async () => {
  const malformed = "invalid relay?token=capability"
  const harness = socketLifecycleHarness({
    relayUrls: [malformed, "wss://secondary.example.test/socket"],
    failRelayUrls: new Set([malformed]),
  })

  await harness.lifecycle.ensure("control")

  assert.equal(harness.logs[0]?.fields.failedRelayUrl, "[invalid relay URL]")
  assert.doesNotMatch(JSON.stringify(harness.logs), /capability/)
})

test("socket lifecycle deprioritizes recently failed relay endpoints on later connects", async () => {
  const harness = socketLifecycleHarness({
    relayUrls: [
      "wss://primary.example.test/socket",
      "wss://secondary.example.test/socket",
    ],
    failRelayUrls: new Set(["wss://primary.example.test/socket"]),
    nowMs: () => 1_000,
  })

  await harness.lifecycle.ensure("control")
  await harness.lifecycle.close("control")
  await harness.lifecycle.ensure("control")

  assert.deepEqual(harness.openInputs.map((input) => input.relayUrl), [
    "wss://primary.example.test/socket",
    "wss://secondary.example.test/socket",
    "wss://secondary.example.test/socket",
  ])
})

test("socket lifecycle keeps endpoint cooldowns across relay URL query rotation", async () => {
  let relayUrls = [
    "wss://primary.example.test/socket?token=old",
    "wss://secondary.example.test/socket",
  ]
  const harness = socketLifecycleHarness({
    relayUrls: () => relayUrls,
    failRelayUrls: new Set(["wss://primary.example.test/socket?token=old"]),
    nowMs: () => 1_000,
  })

  await harness.lifecycle.ensure("control")
  await harness.lifecycle.close("control")
  relayUrls = [
    "wss://primary.example.test/socket?token=new",
    "wss://secondary.example.test/socket",
  ]
  await harness.lifecycle.ensure("control")

  assert.deepEqual(harness.openInputs.map((input) => input.relayUrl), [
    "wss://primary.example.test/socket?token=old",
    "wss://secondary.example.test/socket",
    "wss://secondary.example.test/socket",
  ])
})

test("socket lifecycle deduplicates relay endpoint candidates across URL query rotation", async () => {
  const harness = socketLifecycleHarness({
    relayUrls: [
      "wss://primary.example.test/socket?token=old",
      "wss://primary.example.test/socket?token=new",
      "wss://secondary.example.test/socket",
    ],
    failRelayUrls: new Set(["wss://primary.example.test/socket?token=old"]),
  })

  await harness.lifecycle.ensure("control")

  assert.deepEqual(harness.openInputs.map((input) => input.relayUrl), [
    "wss://primary.example.test/socket?token=old",
    "wss://secondary.example.test/socket",
  ])
})

test("socket lifecycle deprioritizes relay endpoint after abnormal runtime close", async () => {
  const harness = socketLifecycleHarness({
    relayUrls: [
      "wss://primary.example.test/socket?token=secret",
      "wss://secondary.example.test/socket",
    ],
    nowMs: () => 1_000,
  })

  const socket = await harness.lifecycle.ensure("event")
  harness.openInputs[0]?.onClosed(socket, "relay dropped", { code: 1006, wasClean: false })
  harness.lifecycle.clear("event")
  await harness.lifecycle.ensure("event")

  assert.deepEqual(harness.openInputs.map((input) => input.relayUrl), [
    "wss://primary.example.test/socket?token=secret",
    "wss://secondary.example.test/socket",
  ])
  assert.deepEqual(harness.logs, [{
    level: "info",
    event: "relay_websocket_endpoint_runtime_close",
    fields: {
      lane: "event",
      relayUrl: "wss://primary.example.test/socket",
      cooldownMs: 30_000,
      target: { daemon_id: "daemon-1" },
      code: 1006,
      reason: undefined,
      wasClean: false,
      readyState: undefined,
    },
  }])
})

test("socket lifecycle skips cooling endpoints and refreshes bootstrap when alternates fail", async () => {
  let relayUrls = [
    "wss://primary.example.test/socket",
    "wss://secondary.example.test/socket",
  ]
  const failingRelayUrls = new Set(["wss://secondary.example.test/socket"])
  let refreshAfterFailureCount = 0
  const harness = socketLifecycleHarness({
    relayUrls: () => relayUrls,
    failRelayUrls: failingRelayUrls,
    refreshBootstrapAfterFailure: async () => {
      refreshAfterFailureCount += 1
      relayUrls = ["wss://fresh.example.test/socket"]
    },
    nowMs: () => 1_000,
  })

  const socket = await harness.lifecycle.ensure("event")
  harness.openInputs[0]?.onClosed(socket, "relay dropped", { code: 1006, wasClean: false })
  harness.lifecycle.clear("event")
  await harness.lifecycle.ensure("event")

  assert.equal(refreshAfterFailureCount, 1)
  assert.deepEqual(harness.openInputs.map((input) => input.relayUrl), [
    "wss://primary.example.test/socket",
    "wss://secondary.example.test/socket",
    "wss://fresh.example.test/socket",
  ])
})

test("socket lifecycle does not penalize relay endpoint after normal clean close", async () => {
  const harness = socketLifecycleHarness({
    relayUrls: [
      "wss://primary.example.test/socket",
      "wss://secondary.example.test/socket",
    ],
  })

  const socket = await harness.lifecycle.ensure("control")
  harness.openInputs[0]?.onClosed(socket, "normal close", { code: 1000, wasClean: true })
  harness.lifecycle.clear("control")
  await harness.lifecycle.ensure("control")

  assert.deepEqual(harness.openInputs.map((input) => input.relayUrl), [
    "wss://primary.example.test/socket",
    "wss://primary.example.test/socket",
  ])
  assert.ok(harness.logs.every(log => log.event === "relay_websocket_close_requested"))
})

test("socket lifecycle restores endpoint order after failure cooldown expires", async () => {
  let nowMs = 1_000
  const failingRelayUrls = new Set(["wss://primary.example.test/socket"])
  const harness = socketLifecycleHarness({
    relayUrls: [
      "wss://primary.example.test/socket",
      "wss://secondary.example.test/socket",
    ],
    failRelayUrls: failingRelayUrls,
    nowMs: () => nowMs,
  })

  await harness.lifecycle.ensure("control")
  await harness.lifecycle.close("control")
  failingRelayUrls.clear()
  nowMs += 31_000
  await harness.lifecycle.ensure("control")

  assert.deepEqual(harness.openInputs.map((input) => input.relayUrl), [
    "wss://primary.example.test/socket",
    "wss://secondary.example.test/socket",
    "wss://primary.example.test/socket",
  ])
})

test("socket lifecycle refreshes bootstrap after exhausting relay endpoints", async () => {
  let refreshAfterFailureCount = 0
  let relayUrls = ["wss://stale.example.test/socket"]
  const harness = socketLifecycleHarness({
    relayUrls: () => relayUrls,
    failRelayUrls: new Set(["wss://stale.example.test/socket"]),
    refreshBootstrapAfterFailure: async () => {
      refreshAfterFailureCount += 1
      relayUrls = ["wss://fresh.example.test/socket"]
    },
  })

  const socket = await harness.lifecycle.ensure("control")

  assert.equal(socket, harness.sockets[0])
  assert.equal(refreshAfterFailureCount, 1)
  assert.deepEqual(harness.openInputs.map((input) => ({
    relayUrl: input.relayUrl,
    attempt: input.attempt,
  })), [{
    relayUrl: "wss://stale.example.test/socket",
    attempt: 1,
  }, {
    relayUrl: "wss://fresh.example.test/socket",
    attempt: 2,
  }])
  assert.equal(harness.logs[0]?.event, "relay_websocket_endpoint_set_refresh")
})

test("socket lifecycle does not retry an unchanged connection identity after bootstrap refresh", async () => {
  let refreshAfterFailureCount = 0
  const relayUrl = "wss://offline.example.test/socket"
  const harness = socketLifecycleHarness({
    relayUrls: [relayUrl],
    failRelayUrls: new Set([relayUrl]),
    refreshBootstrapAfterFailure: async () => {
      refreshAfterFailureCount += 1
    },
  })

  await assert.rejects(harness.lifecycle.ensure("event"), /failed/)

  assert.equal(refreshAfterFailureCount, 1)
  assert.deepEqual(harness.openInputs.map((input) => input.relayUrl), [relayUrl])
})

test("socket lifecycle routes current socket messages and closes", async () => {
  const harness = socketLifecycleHarness()
  const socket = await harness.lifecycle.ensure("event")

  harness.openInputs[0]?.onMessage("frame")
  harness.openInputs[0]?.onClosed(socket, "closed", { code: 1006 })

  assert.deepEqual(harness.messages, [{ lane: "event", data: "frame" }])
  assert.deepEqual(harness.closes, [{ lane: "event", message: "closed", code: 1006 }])

  await harness.lifecycle.close("event")
  assert.equal(harness.lifecycle.daemonPublicKey("event"), null)
  assert.equal(harness.lifecycle.isOpen("event"), false)
})

test("socket lifecycle prefers an admitted local socket and keeps lane fencing", async () => {
  const local = new FakeSocket()
  const localInputs: Array<{ readonly lane: KernelSocketLane; readonly relayUrls: readonly string[]; readonly version: number | undefined }> = []
  const harness = socketLifecycleHarness({
    openLocalSocket: async (input) => {
      localInputs.push({ lane: input.lane, relayUrls: input.relayUrls, version: input.localDaemonProtocolVersion })
      input.onConnected(local as unknown as WebSocket, "local-public-key")
      return local as unknown as WebSocket
    },
  })

  assert.equal(await harness.lifecycle.ensure("event"), local)
  assert.deepEqual(localInputs, [{ lane: "event", relayUrls: ["wss://relay.example.test"], version: 456 }])
  assert.equal(harness.openInputs.length, 0)
  assert.equal(harness.lifecycle.daemonPublicKey("event"), "local-public-key")
})

test("closing an admitted local lane cancels its signal", async () => {
  let input!: import("./browser-kernel-local-direct.js").OpenLocalSocketInput
  const socket = new FakeSocket()
  const harness = socketLifecycleHarness({ openLocalSocket: async (value) => {
    input = value
    value.onConnected(socket as unknown as WebSocket, "local-key")
    return socket as unknown as WebSocket
  } })
  await harness.lifecycle.ensure("inventory_event")
  assert.equal(input.signal?.aborted, false)
  await harness.lifecycle.close("inventory_event")
  assert.equal(input.signal?.aborted, true)
})

test("socket lifecycle falls back to the relay when the local carrier declines", async () => {
  const harness = socketLifecycleHarness({ openLocalSocket: async () => null })

  assert.equal(await harness.lifecycle.ensure("control"), harness.sockets[0])
  assert.equal(harness.openInputs.length, 1)
  assert.equal(harness.lifecycle.daemonPublicKey("control"), "control-public-key")
})

test("Direct only never falls back to the relay when the local carrier declines, and Auto still does", async () => {
  let directOnly = true
  const harness = socketLifecycleHarness({ openLocalSocket: async () => null, directOnly: () => directOnly })
  await assert.rejects(harness.lifecycle.ensure("control"), (error: Error) => !/direct|relay|auto/i.test(error.message))
  assert.ok(harness.logs.some(entry => entry.level === "debug" && entry.event === "direct_only_unavailable"), "the path reason goes to the log")
  assert.equal(harness.openInputs.length, 0, "no relay socket was opened")
  directOnly = false
  assert.equal(await harness.lifecycle.ensure("control"), harness.sockets[0])
  assert.equal(harness.openInputs.length, 1)
})

test("Direct only keeps waiting for a slow direct attempt instead of yielding to the relay", async () => {
  let finish!: (socket: WebSocket | null) => void
  const harness = socketLifecycleHarness({ directOnly: () => true, openLocalSocket: async input => {
    input.onDiscoveryPending?.()
    return new Promise<WebSocket | null>(resolve => { finish = resolve })
  } })
  const opening = harness.lifecycle.ensure("control")
  const settled = Promise.race([opening.then(() => "settled", () => "settled"), new Promise(resolve => setTimeout(() => resolve("waiting"), 50))])
  assert.equal(await settled, "waiting")
  assert.equal(harness.openInputs.length, 0)
  finish(null)
  await assert.rejects(opening, (error: Error) => !/direct|relay|auto/i.test(error.message))
})

test("a late local open closes after its lane generation advances", async () => {
  let finish!: (socket: WebSocket) => void
  let input!: Parameters<NonNullable<ConstructorParameters<typeof BrowserKernelSocketLifecycle>[0]["openLocalSocket"]>>[0]
  const harness = socketLifecycleHarness({ openLocalSocket: async (next) => {
    input = next
    return new Promise<WebSocket>((resolve) => { finish = resolve })
  } })
  const opening = harness.lifecycle.ensure("control")
  for (let turn = 0; turn < 40 && !input; turn++) await Promise.resolve()
  assert.ok(input)
  harness.lifecycle.clear("control")
  const socket = new FakeSocket()
  input.onConnected(socket as unknown as WebSocket, "local-key")
  finish(socket as unknown as WebSocket)
  await assert.rejects(opening, /stale browser websocket connection attempt/)
  assert.equal(socket.readyState, WebSocket.CLOSED)
  assert.equal(harness.lifecycle.isOpen("control"), false)
  input.onMessage("late frame")
  assert.deepEqual(harness.messages, [])
})

test("direct failure fences all lanes before the relay replacement sends", async () => {
  const inputs: Parameters<NonNullable<ConstructorParameters<typeof BrowserKernelSocketLifecycle>[0]["openLocalSocket"]>>[0][] = []
  const locals: FakeSocket[] = []
  let direct = true
  const harness = socketLifecycleHarness({ openLocalSocket: async (input) => {
    if (!direct) return null
    const socket = new FakeSocket()
    locals.push(socket); inputs.push(input)
    input.onConnected(socket as unknown as WebSocket, "local-key")
    return socket as unknown as WebSocket
  } })
  for (const lane of ["control", "event", "inventory_event"] as const) await harness.lifecycle.ensure(lane)
  direct = false
  inputs[0]!.onClosed(locals[0] as unknown as WebSocket, "socket failed", { code: 1006, reason: "", wasClean: false, readyState: WebSocket.CLOSED })
  assert.equal(locals.every((socket) => socket.readyState === WebSocket.CLOSED), true)
  assert.equal(harness.closes.length, 3)
  const replacement = await harness.lifecycle.ensure("control")
  assert.equal(replacement, harness.sockets[0])
  for (const input of inputs) input.onMessage("late old-carrier response")
  assert.deepEqual(harness.messages, [])
  assert.equal(harness.openInputs.length, 1)
})

test("one failed local lane retires the existing local epoch before relay fallback", async () => {
  const local = new FakeSocket()
  let attempts = 0
  const harness = socketLifecycleHarness({ openLocalSocket: async (input) => {
    attempts++
    if (attempts > 1) return null
    input.onConnected(local as unknown as WebSocket, "local-key")
    return local as unknown as WebSocket
  } })
  await harness.lifecycle.ensure("control")
  const event = await harness.lifecycle.ensure("event")
  assert.equal(local.readyState, WebSocket.CLOSED)
  assert.equal(harness.lifecycle.isOpen("control"), false)
  assert.equal(harness.lifecycle.carrier("event"), "relay")
  assert.equal(event, harness.sockets[0])
  assert.equal(harness.openInputs.length, 1)
})

test("a kernel lease close frame retires the complete direct epoch", async () => {
  const inputs: Parameters<NonNullable<ConstructorParameters<typeof BrowserKernelSocketLifecycle>[0]["openLocalSocket"]>>[0][] = []
  const locals: FakeSocket[] = []
  const harness = socketLifecycleHarness({ openLocalSocket: async (input) => {
    const socket = new FakeSocket(); inputs.push(input); locals.push(socket)
    input.onConnected(socket as unknown as WebSocket, "local-key")
    return socket as unknown as WebSocket
  } })
  await harness.lifecycle.ensure("control")
  await harness.lifecycle.ensure("inventory_event")
  inputs[0]!.onMessage(JSON.stringify({ kind: "close", reason: "local browser lease expired" }))
  assert.equal(locals.every(socket => socket.readyState === WebSocket.CLOSED), true)
  assert.equal(harness.closes.length, 2)
  inputs[0]!.onClosed(locals[0] as unknown as WebSocket, "later websocket close", {})
  assert.equal(harness.closes.length, 2)
  assert.deepEqual(harness.messages, [])
})
test("the direct path is proven on every lane while the relay keeps carrying them, then adopted without a second attempt", async () => {
  let direct = false
  const locals = new Map<KernelSocketLane, FakeSocket>()
  const inputs = new Map<KernelSocketLane, import("./browser-kernel-local-direct.js").OpenLocalSocketInput>()
  let attempts = 0
  const harness = socketLifecycleHarness({ openLocalSocket: async (input) => {
    attempts++
    if (!direct) return null
    const socket = new FakeSocket(); locals.set(input.lane, socket); inputs.set(input.lane, input)
    input.onConnected(socket as unknown as WebSocket, "local-key")
    return socket as unknown as WebSocket
  } })
  await harness.lifecycle.ensure("control")
  await harness.lifecycle.ensure("event")
  assert.equal(harness.lifecycle.carrier("control"), "relay")
  direct = true
  attempts = 0
  assert.equal(await harness.lifecycle.stageLocal(["control", "event"]), true)
  assert.equal(attempts, 2)
  assert.equal(harness.lifecycle.carrier("control"), "relay", "the relay keeps carrying the lane while direct is proven")
  assert.equal(harness.lifecycle.carrier("event"), "relay")
  assert.equal(harness.sockets.every(socket => socket.readyState === WebSocket.OPEN), true)
  // The carrier switch retires the relay lanes, then reopens them: the proven sockets carry them at once.
  await harness.lifecycle.close("control")
  await harness.lifecycle.close("event")
  assert.equal(await harness.lifecycle.ensure("control"), locals.get("control"))
  assert.equal(await harness.lifecycle.ensure("event"), locals.get("event"))
  assert.equal(attempts, 2, "no second direct attempt: the switch adopts what was proven")
  assert.equal(harness.lifecycle.carrier("control"), "local")
  assert.equal(harness.lifecycle.daemonPublicKey("event"), "local-key")
  inputs.get("control")!.onClosed(locals.get("control") as unknown as WebSocket, "direct path silent", {})
  assert.equal(harness.lifecycle.isOpen("event"), false, "an adopted socket belongs to the local epoch")
})

test("a direct path that cannot be proven leaves the relay lanes untouched", async () => {
  let direct = false
  const proven: FakeSocket[] = []
  const harness = socketLifecycleHarness({ openLocalSocket: async (input) => {
    if (!direct || input.lane === "event") return null
    const socket = new FakeSocket(); proven.push(socket)
    input.onConnected(socket as unknown as WebSocket, "local-key")
    return socket as unknown as WebSocket
  } })
  await harness.lifecycle.ensure("control")
  await harness.lifecycle.ensure("event")
  direct = true
  assert.equal(await harness.lifecycle.stageLocal(["control", "event"]), false)
  assert.equal(proven.length, 1)
  assert.equal(proven[0]!.readyState, WebSocket.CLOSED, "a partly proven path is not kept")
  assert.equal(harness.lifecycle.carrier("control"), "relay")
  assert.equal(harness.lifecycle.carrier("event"), "relay")
  assert.deepEqual(harness.closes, [])
})

test("a proven lane that closes while the next lane awaits admission fails the whole proof", async () => {
  let direct = false
  const inputs = new Map<KernelSocketLane, import("./browser-kernel-local-direct.js").OpenLocalSocketInput>()
  const locals = new Map<KernelSocketLane, FakeSocket>()
  let admitEvent!: () => void
  const harness = socketLifecycleHarness({ openLocalSocket: async (input) => {
    if (!direct) return null
    const socket = new FakeSocket(); locals.set(input.lane, socket); inputs.set(input.lane, input)
    if (input.lane === "event") await new Promise<void>(resolve => { admitEvent = resolve })
    input.onConnected(socket as unknown as WebSocket, "local-key")
    return socket as unknown as WebSocket
  } })
  await harness.lifecycle.ensure("control")
  await harness.lifecycle.ensure("event")
  direct = true
  const proof = harness.lifecycle.stageLocal(["control", "event"])
  while (!inputs.has("event")) await Promise.resolve()
  locals.get("control")!.close()
  inputs.get("control")!.onClosed(locals.get("control") as unknown as WebSocket, "direct path silent", {})
  admitEvent()
  assert.equal(await proof, false, "the complete replacement no longer exists")
  assert.equal(locals.get("event")!.readyState, WebSocket.CLOSED, "the partial proof is dropped")
  assert.equal(harness.lifecycle.carrier("control"), "relay")
  assert.equal(harness.lifecycle.carrier("event"), "relay")
  assert.equal(harness.sockets.every(socket => socket.readyState === WebSocket.OPEN), true)
  assert.deepEqual(harness.closes, [], "the relay lanes are untouched")
})

test("a Relay-only choice between staging and adoption keeps the lane on the relay", async () => {
  let direct = false
  let allowed = true
  const locals: FakeSocket[] = []
  const harness = socketLifecycleHarness({
    directAllowed: () => allowed,
    openLocalSocket: async (input) => {
      if (!direct || !allowed) return null
      const socket = new FakeSocket(); locals.push(socket)
      input.onConnected(socket as unknown as WebSocket, "local-key")
      return socket as unknown as WebSocket
    },
  })
  await harness.lifecycle.ensure("control")
  direct = true
  assert.equal(await harness.lifecycle.stageLocal(["control"]), true)
  allowed = false
  await harness.lifecycle.close("control")
  const socket = await harness.lifecycle.ensure("control")
  assert.equal(socket, harness.sockets.at(-1), "the relay carries the lane")
  assert.equal(harness.lifecycle.carrier("control"), "relay")
  assert.equal(locals[0]!.readyState, WebSocket.CLOSED, "the staged direct socket is not adopted")
})

test("a failed direct carrier hands its lanes to the relay instead of reporting them lost", async () => {
  const lost: string[] = []
  const inputs: import("./browser-kernel-local-direct.js").OpenLocalSocketInput[] = []
  const locals: FakeSocket[] = []
  const harness = socketLifecycleHarness({
    onLocalCarrierLost: message => lost.push(message),
    openLocalSocket: async (input) => {
      const socket = new FakeSocket(); inputs.push(input); locals.push(socket)
      input.onConnected(socket as unknown as WebSocket, "local-key")
      return socket as unknown as WebSocket
    },
  })
  await harness.lifecycle.ensure("control")
  await harness.lifecycle.ensure("event")
  inputs[0]!.onClosed(locals[0] as unknown as WebSocket, "direct path silent", {})
  assert.deepEqual(lost, ["direct path silent"])
  assert.deepEqual(harness.closes, [], "no lane reports a lost transport: the view keeps its state")
  assert.equal(locals.every(socket => socket.readyState === WebSocket.CLOSED), true)
  assert.equal(harness.lifecycle.isOpen("control"), false)
})

function socketLifecycleHarness(options: {
  readonly deferOpen?: boolean
  readonly relayTokenExpiresAtMs?: number
  readonly refreshBootstrap?: () => Promise<void>
  readonly relayUrls?: readonly string[] | (() => readonly string[])
  readonly failRelayUrls?: ReadonlySet<string>
  readonly failMessage?: () => string
  readonly targetPresence?: KernelTargetPresence
  readonly onTargetReturned?: () => void
  readonly refreshBootstrapAfterFailure?: () => Promise<void>
  readonly nowMs?: () => number
  readonly openLocalSocket?: ConstructorParameters<typeof BrowserKernelSocketLifecycle>[0]["openLocalSocket"]
  readonly onLocalReady?: () => void
  readonly onCarrierChanged?: () => void
  readonly onLocalCarrierLost?: (message: string) => void
  readonly directOnly?: () => boolean
  readonly directAllowed?: () => boolean
} = {}): {
  readonly lifecycle: BrowserKernelSocketLifecycle
  readonly sockets: FakeSocket[]
  readonly openInputs: OpenBrowserKernelWebSocketInput[]
  readonly logs: Array<{ level: string; event: string; fields: Record<string, unknown> }>
  readonly messages: Array<{ lane: KernelSocketLane; data: unknown }>
  readonly closes: Array<{ lane: KernelSocketLane; message: string; code?: number; kernelReload?: boolean }>
  readonly refreshCount: number
  readonly resolveOpens: Array<(socket: FakeSocket) => void>
  resolveOpen?: (socket: FakeSocket) => void
} {
  const sockets: FakeSocket[] = []
  const openInputs: OpenBrowserKernelWebSocketInput[] = []
  const logs: Array<{ level: string; event: string; fields: Record<string, unknown> }> = []
  const messages: Array<{ lane: KernelSocketLane; data: unknown }> = []
  const closes: Array<{ lane: KernelSocketLane; message: string; code?: number; kernelReload?: boolean }> = []
  let refreshCount = 0
  let resolveOpen: ((socket: FakeSocket) => void) | undefined
  const resolveOpens: Array<(socket: FakeSocket) => void> = []
  const lifecycle = new BrowserKernelSocketLifecycle({
    refreshBootstrap: async () => {
      refreshCount += 1
      await options.refreshBootstrap?.()
    },
    relayUrl: () => "wss://relay.example.test",
    refreshBootstrapAfterFailure: options.refreshBootstrapAfterFailure,
    targetPresence: options.targetPresence,
    onTargetReturned: options.onTargetReturned,
    relayUrls: () => typeof options.relayUrls === "function"
      ? options.relayUrls()
      : options.relayUrls ?? ["wss://relay.example.test"],
    relayToken: () => "relay-token",
    relayTokenExpiresAtMs: options.relayTokenExpiresAtMs === undefined ? undefined : () => options.relayTokenExpiresAtMs!,
    requireRelayTarget: () => ({ daemon_id: "daemon-1" }),
    safeRelayTarget: () => ({ daemon_id: "daemon-1" }),
    logTransport: (level, event, fields) => {
      logs.push({ level, event, fields })
    },
    onMessage: (data, lane) => messages.push({ lane, data }),
    onClosed: (lane, message, diagnostic) => closes.push({ lane, message, code: diagnostic.code, ...(diagnostic.kernelReload ? { kernelReload: true } : {}) }),
    nowMs: options.nowMs,
    openLocalSocket: options.openLocalSocket,
    directOnly: options.directOnly,
    directAllowed: options.directAllowed,
    onLocalReady: options.onLocalReady,
    onCarrierChanged: options.onCarrierChanged,
    onLocalCarrierLost: options.onLocalCarrierLost,
    localDaemonProtocolVersion: () => 456,
    openSocket: (input) => {
      openInputs.push(input)
      if (options.failRelayUrls?.has(input.relayUrl)) {
        input.onSettled()
        return Promise.reject(new Error(options.failMessage?.() ?? `failed ${input.relayUrl}`))
      }
      const socket = new FakeSocket()
      sockets.push(socket)
      if (!options.deferOpen) {
        input.onConnected(socket as unknown as WebSocket, `${input.lane}-public-key`)
        input.onSettled()
        return Promise.resolve(socket as unknown as WebSocket)
      }
      return new Promise<WebSocket>((resolve) => {
        resolveOpen = (resolvedSocket) => {
          input.onConnected(resolvedSocket as unknown as WebSocket, `${input.lane}-public-key`)
          input.onSettled()
          resolve(resolvedSocket as unknown as WebSocket)
        }
        resolveOpens.push(resolveOpen)
      })
    },
  })
  return {
    lifecycle,
    sockets,
    openInputs,
    logs,
    messages,
    closes,
    get refreshCount() {
      return refreshCount
    },
    resolveOpens,
    get resolveOpen() {
      return resolveOpen
    },
  }
}

class FakeSocket {
  readyState: number = WebSocket.OPEN
  readonly sent: unknown[] = []
  send(data: string): void { this.sent.push(JSON.parse(data)) }
  private closeHandler: (() => void) | null = null

  addEventListener(type: string, handler: () => void): void {
    if (type === "close") {
      this.closeHandler = handler
    }
  }

  close(): void {
    this.readyState = WebSocket.CLOSED
    this.closeHandler?.()
  }
}

test("relay renewal preserves all three sockets and bindings", async () => {
  const h = socketLifecycleHarness()
  const lanes = ["control", "event", "inventory_event"] as const
  for (const lane of lanes) await h.lifecycle.ensure(lane)
  const renewal = h.lifecycle.renewAuthorization("renewed-grant", 900_000)
  await flushMicrotasks()
  for (const [index, lane] of lanes.entries()) {
    assert.deepEqual(h.sockets[index]!.sent, [{ kind: "client_connect", auth_token: "renewed-grant", target: { daemon_id: "daemon-1" } }])
    assert.equal(h.lifecycle.handleRenewalAcknowledgement({ kind: "client_connected", target: { daemon_id: "daemon-1" }, daemon_public_key: `${lane}-public-key` }, lane), true)
  }
  await renewal
  assert.equal(h.lifecycle.admittedExpiryMs(), 900_000, "retained sockets advance only after matching renewal acknowledgements")
  for (const [index, lane] of lanes.entries()) assert.equal(await h.lifecycle.ensure(lane), h.sockets[index])
  assert.equal(h.openInputs.length, 3)
  assert.deepEqual(h.closes, [])
})

test("renewal refuses a changed kernel key and discards retired socket acknowledgements", async () => {
  const h = socketLifecycleHarness(); await h.lifecycle.ensure("event")
  const badKey = h.lifecycle.renewAuthorization("renewed-grant")
  h.lifecycle.handleRenewalAcknowledgement({ kind: "client_connected", target: { daemon_id: "daemon-1" }, daemon_public_key: "foreign-key" }, "event")
  await assert.rejects(badKey, BrowserKernelRenewalDeniedError)
  const retired = h.lifecycle.renewAuthorization("next-grant")
  h.lifecycle.clear("event")
  await assert.rejects(retired, /socket retired/)
  assert.equal(h.lifecycle.handleRenewalAcknowledgement({ kind: "client_connected", target: { daemon_id: "daemon-1" }, daemon_public_key: "event-public-key" }, "event"), false)
})

async function flushMicrotasks(): Promise<void> {
  for (let attempt = 0; attempt < 5; attempt += 1) {
    await Promise.resolve()
  }
}

for (const pending of ["onDiscoveryPending"] as const) test(`${pending} yields relay traffic and cancellation across recovery`, async () => {
  const probes: import("./browser-kernel-local-direct.js").OpenLocalSocketInput[] = []
  const h = socketLifecycleHarness({ openLocalSocket: async (input) => {
    probes.push(input)
    queueMicrotask(() => input[pending]?.())
    return new Promise(() => {})
  } })
  const first = h.lifecycle.ensure("control").catch((error: unknown) => error)
  for (let i = 0; i < 30; i++) await Promise.resolve()
  assert.equal(h.openInputs.length, 1, "relay is blocked by optional permission")
  assert.equal(await first, h.sockets[0])
  const signal = (probes[0] as unknown as { signal: AbortSignal }).signal
  assert.equal(signal.aborted, false, "permission request must survive relay fallback")
  h.openInputs[0]!.onMessage("real-relay-frame")
  assert.deepEqual(h.messages, [{ lane: "control", data: "real-relay-frame" }])
  await h.lifecycle.close("control")
  assert.equal(signal.aborted, true)
  h.lifecycle.advanceAuthenticationGeneration(2)
  assert.equal(await h.lifecycle.ensure("event"), h.sockets[1])
  assert.equal(probes.length, 2, "retired permission blocked the next generation")
  await h.lifecycle.close("event")
})


for (const pending of ["onDiscoveryPending"] as const) test(`late ${pending} proof preserves the serving relay until migration`, async () => {
  let finish!: (socket: WebSocket) => void
  let input!: import("./browser-kernel-local-direct.js").OpenLocalSocketInput
  let ready = 0
  const h = socketLifecycleHarness({ onLocalReady: () => ready++, openLocalSocket: async (next) => {
    input = next
    queueMicrotask(() => input[pending]?.())
    return new Promise<WebSocket>((resolve) => { finish = resolve })
  } })
  const relay = await h.lifecycle.ensure("control")
  assert.equal(input.signal?.aborted, false)
  const probe = new FakeSocket()
  input.onConnected(probe as unknown as WebSocket, "local-key")
  finish(probe as unknown as WebSocket)
  for (let i = 0; i < 30; i++) await Promise.resolve()
  assert.equal(h.lifecycle.carrier("control"), "relay")
  assert.equal(await h.lifecycle.ensure("control"), relay)
  assert.equal(probe.readyState, WebSocket.CLOSED)
  assert.equal(ready, 1)
  await h.lifecycle.close("control")

})
test("a replacement grant cannot extend another live socket's old admission", async () => {
  const h = socketLifecycleHarness({relayTokenExpiresAtMs: 300_000})
  await h.lifecycle.ensure("control"); await h.lifecycle.ensure("event")
  assert.equal(h.lifecycle.admittedExpiryMs(), 300_000)
  h.lifecycle.clear("control")
  await h.lifecycle.ensure("control")
  const controlRenewal = h.lifecycle.renewAuthorization("replacement-grant", 900_000)
  await flushMicrotasks()
  h.lifecycle.handleRenewalAcknowledgement({kind:"client_connected",target:{daemon_id:"daemon-1"},daemon_public_key:"control-public-key"}, "control")
  assert.equal(h.lifecycle.admittedExpiryMs(), 300_000, "old event lane retains its deadline")
  h.lifecycle.handleRenewalAcknowledgement({kind:"client_connected",target:{daemon_id:"daemon-1"},daemon_public_key:"event-public-key"}, "event")
  await controlRenewal
  assert.equal(h.lifecycle.admittedExpiryMs(), 900_000)
  h.lifecycle.clear("event"); h.lifecycle.clear("control")
  assert.equal(h.lifecycle.admittedExpiryMs(), Number.POSITIVE_INFINITY)
})

test("relay token renewal never writes a relay handshake to the direct carrier", async () => {
  const socket = new FakeSocket()
  const h = socketLifecycleHarness({ openLocalSocket: async input => {
    input.onConnected(socket as unknown as WebSocket, "local-key")
    return socket as unknown as WebSocket
  } })
  await h.lifecycle.ensure("control")
  await h.lifecycle.renewAuthorization("renewed", Date.now() + 300_000)
  assert.equal(h.lifecycle.carrier("control"), "local")
  assert.equal(h.lifecycle.admittedExpiryMs(), Number.POSITIVE_INFINITY)
  await h.lifecycle.close("control")
})

// a badge must follow its admitted control lane, not catalog status.
test("current control connection ignores metadata state and fences retired authentication", async () => {
  const h = socketLifecycleHarness()
  assert.equal(h.lifecycle.isCurrentOpen('control'), false)
  await h.lifecycle.ensure('control')
  assert.equal(h.lifecycle.isCurrentOpen('control'), true)
  h.lifecycle.advanceAuthenticationGeneration(1)
  assert.equal(h.lifecycle.isOpen('control'), true)
  assert.equal(h.lifecycle.isCurrentOpen('control'), false)
  await h.lifecycle.ensure('control')
  assert.equal(h.lifecycle.isCurrentOpen('control'), true)
  h.sockets.at(-1)!.readyState = WebSocket.CLOSED
  assert.equal(h.lifecycle.isCurrentOpen('control'), false)
})

test("direct lane forwards receivedAt timestamps to onMessage", async () => {
  const received: Array<{ lane: KernelSocketLane; data: unknown; receivedAt?: number }> = []
  const socket = new FakeSocket()
  let directOnMessage: ((data: unknown, receivedAt?: number) => void) | undefined
  const lifecycle = new BrowserKernelSocketLifecycle({
    refreshBootstrap: async () => {},
    relayUrl: () => "wss://relay.example.test",
    relayToken: () => "relay-token",
    requireRelayTarget: () => ({ daemon_id: "daemon-1" }),
    safeRelayTarget: () => ({ daemon_id: "daemon-1" }),
    logTransport: () => {},
    onMessage: (data, lane, receivedAt) => received.push({ lane, data, receivedAt }),
    onClosed: () => {},
    openLocalSocket: async (input) => {
      directOnMessage = input.onMessage
      input.onConnected(socket as unknown as WebSocket, "local-key")
      return socket as unknown as WebSocket
    },
  })
  await lifecycle.ensure("control")
  directOnMessage?.("frame-1", 12345.67)
  assert.deepEqual(received, [{ lane: "control", data: "frame-1", receivedAt: 12345.67 }])
  await lifecycle.close("control")
})

test("lane cleared while refreshing expired ICE servers does not start a stale openLocalSocket", async () => {
  let localOpens = 0
  let now = 1_000
  let resolveRefresh!: () => void
  let refreshCount = 0
  const lifecycle = new BrowserKernelSocketLifecycle({
    nowMs: () => now,
    refreshBootstrap: async () => {
      refreshCount += 1
      if (refreshCount === 3) {
        await new Promise<void>((resolve) => { resolveRefresh = resolve })
      }
    },
    relayUrl: () => "wss://relay.example.test",
    relayToken: () => "relay-token",
    requireRelayTarget: () => ({ daemon_id: "daemon-1" }),
    safeRelayTarget: () => ({ daemon_id: "daemon-1" }),
    logTransport: () => {},
    onMessage: () => {},
    onClosed: () => {},
    openSocket: async (input) => {
      const sock = new FakeSocket()
      input.onConnected(sock as unknown as WebSocket, "relay-key", [{ urls: ["turn:relay.example.test:3478"], expires_at_ms: 5_000 }])
      input.onSettled()
      return sock as unknown as WebSocket
    },
    openLocalSocket: async () => {
      localOpens += 1
      return null
    },
  })
  // Seed expired TURN ICE servers via an initial relay open, then clear the lane so the next open takes the direct path.
  await lifecycle.ensure("control")
  await lifecycle.close("control")
  localOpens = 0
  now = 10_000
  const pending = lifecycle.ensure("control")
  await flushMicrotasks()
  assert.equal(refreshCount, 3, "reacquireIceServersViaRelay is awaiting refreshBootstrap")
  // Clear the lane while freshIceServers() is awaiting refreshBootstrap.
  lifecycle.clear("control")
  resolveRefresh()
  await assert.rejects(pending, /stale/)
  assert.equal(localOpens, 0, "stale ICE refresh must not launch openLocalSocket after lane clear")
})
