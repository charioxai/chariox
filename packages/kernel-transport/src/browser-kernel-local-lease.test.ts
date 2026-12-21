// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { LocalBrowserLeaseKeeper, localLeaseRenewalMarginMs, localLeaseRetryDelayMs } from "./browser-kernel-local-lease.js"
import { LocalDirectSecurityError } from "./browser-kernel-local-relay-request.js"

test("two network-change failures recover while the kernel lease remains valid", async () => {
  let attempts = 0
  const h = harness(async () => { if (++attempts <= 2) throw new Error("network changed"); return [] })
  const lease = h.add()
  await h.tick()
  await h.tick()
  assert.equal(lease.closed, false, "transport retries must use the existing lease budget")
  assert.equal(h.delay, localLeaseRetryDelayMs)
  await h.tick()
  assert.equal(attempts, 3)
  assert.equal(lease.closed, false)
  assert.equal(h.failures, 0)
  assert.equal(h.delay, renewalDelayMs)
})

test("transport retries stop at the kernel-issued deadline", async () => {
  const h = harness(async () => { throw new Error("network unavailable") })
  const lease = h.add()
  await h.tick()
  while (h.now < lease.expiresAtMs) {
    assert.equal(lease.closed, false)
    await h.tick()
  }
  assert.equal(lease.closed, true)
  assert.equal(h.failures, 1)
  assert.equal(h.scheduled, null)
})

test("a delayed relay renewal cannot revive a retired socket", async () => {
  let resolve!: (refused: readonly { socket: WebSocket; expiresAtMs: number }[]) => void
  const h = harness(() => new Promise((r) => { resolve = r }))
  const lease = h.add()
  void h.tick()
  lease.close()
  resolve([])
  await settle()
  assert.equal(h.scheduled, null)
  assert.equal(h.failures, 0)
})

test("one renewal per interval serves every local socket of the kernel", async () => {
  const batches: number[] = []
  const h = harness(async (leases) => { batches.push(leases.length); return [] })
  h.add(); h.add()
  const late = h.add()
  assert.equal(h.delay, renewalDelayMs)
  await h.tick()
  assert.deepEqual(batches, [3])
  late.close()
  await h.tick()
  assert.deepEqual(batches, [3, 2])
  assert.equal(h.delay, renewalDelayMs)
})

test("a single lost renewal recovers on retry", async () => {
  let attempts = 0
  const h = harness(async () => { if (++attempts === 1) throw new Error("renewal response lost"); return [] })
  const lease = h.add()
  await h.tick()
  await h.tick()
  assert.equal(attempts, 2)
  assert.equal(lease.closed, false)
  assert.equal(h.delay, renewalDelayMs)
  // The miss is forgiven after a success, so a later single miss is retried too.
  attempts = 0
  await h.tick()
  assert.equal(lease.closed, false)
  assert.equal(h.delay, localLeaseRetryDelayMs)
})

test("a security failure retires the sockets without a retry", async () => {
  const h = harness(async () => { throw new LocalDirectSecurityError("kernel refused local lease renewal") })
  const lease = h.add()
  await h.tick()
  assert.equal(lease.closed, true)
  assert.equal(h.failures, 1)
})

test("a refused lease retires only that socket", async () => {
  let refuse: WebSocket | null = null
  const h = harness(async (leases) => leases.filter((lease) => lease.socket === refuse))
  const kept = h.add()
  const refused = h.add()
  refuse = refused.socket
  await h.tick()
  assert.equal(refused.closed, true)
  assert.equal(kept.closed, false)
  assert.equal(h.failures, 1)
  assert.equal(h.delay, renewalDelayMs)
})

test("withdrawn consent retires local sockets at the next renewal", async () => {
  let renewals = 0
  let consented = true
  const h = harness(async () => { renewals += 1; return [] }, () => consented)
  const lease = h.add()
  consented = false
  await h.tick()
  assert.equal(renewals, 0)
  assert.equal(lease.closed, true)
  assert.equal(h.scheduled, null)
})

// T1b (b3, 2026-11-19: 177 relay sockets in 10 min from a HIDDEN staging tab and 208 from a visible one, 135/128 of them lease
// renewals, each a fresh relay connection; the kernel's grant lives 30 s): a hidden tab renews nothing and lets its direct
// sockets go back to the relay lanes, and a visible tab renews on the lease's own clock.
test("T1b a hidden tab renews no lease: its direct sockets go back to the relay lanes without a failure", async () => {
  let renewals = 0
  let visible = false
  const h = harness(async () => { renewals += 1; return [] }, () => true, () => visible)
  const lease = h.add()
  await h.tick()
  assert.equal(renewals, 0, "no relay connection is opened for a hidden tab")
  assert.equal(lease.closed, true, "its direct socket closes, so its lanes use the relay")
  assert.equal(h.failures, 0, "this is not a failure: the direct carrier is not cooled down")
  assert.equal(h.scheduled, null)
  visible = true
})

test("T1b a visible tab renews on the lease's clock, ten seconds before it ends, not every ten seconds", async () => {
  const renewedAt: number[] = []
  const h = harness(async (leases) => { renewedAt.push(h.now); for (const lease of leases) lease.expiresAtMs = h.now + 30_000; return [] })
  h.add()
  assert.equal(h.delay, 20_000, "the first renewal waits until ten seconds before the 30 s lease ends")
  await h.tick()
  assert.equal(renewedAt.length, 1)
  assert.equal(h.delay, 20_000, "and so does every next one")
})

// c#733 review P2: the grant's end is the server's clock. A browser clock 15 s behind the server sees a 30 s grant as 45 s long;
// renewing ten seconds before that end would come after the grant has really ended.
test("T1b a browser clock behind the server still renews before the grant really ends", async () => {
  const h = harness(async () => [])
  h.add(45_000)
  assert.ok((h.delay ?? Infinity) <= 30_000 - localLeaseRenewalMarginMs, `renewal in ${h.delay} ms must land before the 30 s grant ends on the server`)
})

// Row 236: a page clock 25 s ahead of the kernel sees a fresh 30 s grant end in 5 s. The renewal still waits until ten seconds before
// the grant's real end (20 s after it arrived), and the lease is not given up while the kernel still holds it.
test("LEASE-CLOCK a browser clock ahead of a kernel that states the grant's lifetime renews on that lifetime, not every second", async () => {
  const h = harness(async () => [], undefined, undefined, 25_000)
  const lease = h.add(5_000, 30_000)
  assert.equal(h.delay, 20_000, "ten seconds before the grant really ends")
  for (let index = 0; index < 6; index += 1) await h.tick()
  assert.equal(lease.closed, false, "the kernel's grant never ended")
  assert.equal(h.failures, 0)
  assert.equal(h.delay, 20_000)
})

function harness(
  renew: (leases: readonly { socket: WebSocket; expiresAtMs: number }[]) => Promise<readonly { socket: WebSocket; expiresAtMs: number }[]>,
  consented = () => true,
  visible = () => true,
  /** How far the kernel's clock is behind this browser's: the ends it writes look that much earlier here. */
  kernelBehindMs = 0,
) {
  let scheduled: (() => void) | null = null
  let delay: number | null = null
  let failures = 0
  let now = 1_000
  // Node does not provide browser WebSocket constants in every supported runtime.
  if (!globalThis.WebSocket) globalThis.WebSocket = { OPEN: 1 } as typeof WebSocket
  const keeper = new LocalBrowserLeaseKeeper<{ socket: WebSocket; expiresAtMs: number; lifetimeMs?: number }>({
    // Like renewLeases: a lease the kernel renewed lives another 30 s.
    renew: async (leases) => { const refused = await renew(leases); for (const lease of leases) if (!refused.includes(lease)) lease.expiresAtMs = now - kernelBehindMs + 30_000; return refused },
    consented,
    visible,
    nowMs: () => now,
    onFailure: () => { failures += 1 },
    setTimeout: (callback, delayMs) => {
      delay = delayMs
      scheduled = callback
      return 1
    },
  })
  return {
    /** `lifetimeMs`: how long the grant looks on this browser's clock (30 s when the clocks agree). */
    /** `statedMs`: the lifetime a protocol 1014 kernel states for the grant (`expires_in_ms`); omitted, the kernel is an older one. */
    add: (lifetimeMs = 30_000, statedMs?: number) => {
      let closed = false
      const socket = Object.assign(new EventTarget(), {
        readyState: 1,
        close: () => { closed = true; socket.readyState = 3; socket.dispatchEvent(new Event("close")) },
      })
      const expiresAtMs = now + lifetimeMs
      keeper.add({ socket: socket as unknown as WebSocket, expiresAtMs, ...(statedMs ? { lifetimeMs: statedMs } : {}) })
      return { socket: socket as unknown as WebSocket, expiresAtMs, close: () => socket.close(), get closed() { return closed } }
    },
    get now() { return now },
    get failures() { return failures },
    get scheduled() { return scheduled },
    get delay() { return delay },
    tick: async () => { now += delay ?? 0; const next = scheduled; scheduled = null; next?.(); await settle() },
  }
}

/** A lease the kernel renews lives 30 s again; it is renewed ten seconds before it ends. */
const renewalDelayMs = 30_000 - localLeaseRenewalMarginMs

async function settle(): Promise<void> {
  for (let index = 0; index < 5; index += 1) await Promise.resolve()
}
