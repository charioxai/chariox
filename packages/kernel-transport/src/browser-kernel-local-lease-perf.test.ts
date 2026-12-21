// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { LocalBrowserLeaseKeeper, type LocalBrowserLease } from "./browser-kernel-local-lease.js"

function makeLease(expiresAtMs: number): LocalBrowserLease {
  const socket = {
    readyState: 1,
    addEventListener() {},
    close() {},
  } as unknown as WebSocket
  return { socket, expiresAtMs, lifetimeMs: 30_000 }
}

test("LocalBrowserLeaseKeeper computes renewalDelay and runs renew without map/filter/some arrays", async () => {
  const prevWs = globalThis.WebSocket
  Object.assign(globalThis, { WebSocket: { OPEN: 1 } })
  const callbacks: (() => void)[] = []
  let now = 1000
  const keeper = new LocalBrowserLeaseKeeper<LocalBrowserLease>({
    renew: async () => [],
    consented: () => true,
    nowMs: () => now,
    onFailure: () => { throw new Error("unexpected failure") },
    setTimeout: cb => { callbacks.push(cb); return callbacks.length },
  })

  const origMap = Array.prototype.map
  const origFilter = Array.prototype.filter
  const origSome = Array.prototype.some
  let mapCalls = 0
  let filterCalls = 0
  let someCalls = 0
  Array.prototype.map = function (this: unknown, ...args: Parameters<typeof origMap>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("browser-kernel-local-lease.js:")) mapCalls++
    return origMap.apply(this, args)
  } as typeof origMap
  Array.prototype.filter = function (this: unknown, ...args: Parameters<typeof origFilter>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("browser-kernel-local-lease.js:")) filterCalls++
    return origFilter.apply(this, args)
  } as typeof origFilter
  Array.prototype.some = function (this: unknown, ...args: Parameters<typeof origSome>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("browser-kernel-local-lease.js:")) someCalls++
    return origSome.apply(this, args)
  } as typeof origSome
  try {
    keeper.add(makeLease(31_000))
    keeper.add(makeLease(31_000))
    assert.equal(callbacks.length, 1)
    now = 21_000
    callbacks.shift()!()
    await Promise.resolve()
    await Promise.resolve()
    assert.equal(callbacks.length, 1, "rescheduled after successful renew")
    assert.equal(mapCalls, 0, "renewalDelay should find earliest without Array.prototype.map")
    assert.equal(filterCalls, 0, "renew should collect open leases without Array.prototype.filter")
    assert.equal(someCalls, 0, "renew should check expiry without Array.prototype.some")
  } finally {
    Array.prototype.map = origMap
    Array.prototype.filter = origFilter
    Array.prototype.some = origSome
    Object.assign(globalThis, { WebSocket: prevWs })
  }
})
