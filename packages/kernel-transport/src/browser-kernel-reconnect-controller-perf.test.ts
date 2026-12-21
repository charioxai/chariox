// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelReconnectController } from "./browser-kernel-reconnect-controller.js"
import { BrowserKernelSubscriptionStore } from "./browser-kernel-subscriptions.js"
import { BrowserKernelSubscriptionDirectory } from "./browser-kernel-subscription-directory.js"

test("BrowserKernelReconnectController avoids double recoverableSubscriptions and filter/some/map chains", () => {
  const directory = new BrowserKernelSubscriptionDirectory(new BrowserKernelSubscriptionStore("k1"))
  directory.set({
    key: "s1",
    scope: "session",
    sessionId: "room-1",
    attachmentId: "att-1",
    relaySubscriptionId: "sub-1",
    relayKeypair: null,
    lastReceivedEventId: 10,
  } as never)
  directory.set({
    key: "inv",
    scope: "kernel_resources",
    sessionId: "",
    attachmentId: null,
    relaySubscriptionId: "sub-2",
    relayKeypair: null,
    lastReceivedEventId: null,
  } as never)

  const timers: (() => void)[] = []
  const controller = new BrowserKernelReconnectController({
    subscriptionDirectory: directory,
    hasEventHandlers: () => true,
    sendRelaySubscribe: async () => {},
    emitKernelEvent: () => {},
    logTransport: () => {},
    timer: {
      setTimeout: cb => { timers.push(cb); return timers.length },
      clearTimeout: () => {},
    },
    random: () => 0,
    nowMs: () => 1000,
  })

  const origFilter = Array.prototype.filter
  const origSome = Array.prototype.some
  const origMap = Array.prototype.map
  let filterCalls = 0
  let someCalls = 0
  let mapCalls = 0
  Array.prototype.filter = function (this: unknown, ...args: Parameters<typeof origFilter>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("browser-kernel-reconnect-controller.js:")) filterCalls++
    return origFilter.apply(this, args)
  } as typeof origFilter
  Array.prototype.some = function (this: unknown, ...args: Parameters<typeof origSome>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("browser-kernel-reconnect-controller.js:")) someCalls++
    return origSome.apply(this, args)
  } as typeof origSome
  Array.prototype.map = function (this: unknown, ...args: Parameters<typeof origMap>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("browser-kernel-reconnect-controller.js:")) mapCalls++
    return origMap.apply(this, args)
  } as typeof origMap
  try {
    assert.equal(controller.canRecoverLane("event"), true)
    controller.schedule()
    assert.equal(timers.length, 1)
    assert.equal(filterCalls, 0, "recoverableSubscriptions should collect via indexed loop without Array.prototype.filter")
    assert.equal(someCalls, 0, "canRecoverLane should scan via indexed loop without Array.prototype.some")
    assert.equal(mapCalls, 0, "schedule log payload should map via indexed loop without Array.prototype.map")
  } finally {
    controller.clear()
    Array.prototype.filter = origFilter
    Array.prototype.some = origSome
    Array.prototype.map = origMap
  }
})
