// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelRelayRenewal } from "./browser-kernel-relay-renewal.js"

function harness(renew?: () => Promise<void>, lifeMs = 300_000) {
  let now = 0, expiry = lifeMs, renewals = 0, expired = 0
  const failures: number[] = [], failureTimes: number[] = []
  let nextId = 0
  const tasks = new Map<number, { at: number; callback: () => void }>()
  const controller = new BrowserKernelRelayRenewal({
    expiresAtMs: () => expiry,
    renew: async () => { renewals++; if (renew) await renew(); else expiry = now + lifeMs },
    onExpired: () => { expired++ }, onRenewalFailed: (_error, attempt) => { failures.push(attempt); failureTimes.push(now) }, nowMs: () => now,
    timer: {
      setTimeout: (callback, delay) => { const id = ++nextId; tasks.set(id, { at: now + delay, callback }); return id as unknown as ReturnType<typeof setTimeout> },
      clearTimeout: (id) => { tasks.delete(id as unknown as number) },
    },
  })
  return { controller, tasks, failures, failureTimes, get renewals() { return renewals }, get expired() { return expired },
    get now() { return now },
    setExpiry: (value: number) => { expiry = value },
    async advance(ms: number) {
      now += ms
      for (const [id, task] of [...tasks].sort((a, b) => a[1].at - b[1].at)) {
        if (task.at <= now && tasks.has(id)) { tasks.delete(id); task.callback(); for (let i = 0; i < 10; i++) await Promise.resolve() }
      }
    },
  }
}

test("idle relay grants renew repeatedly without user traffic", async () => {
  const h = harness(); h.controller.start()
  for (let i = 0; i < 9; i++) await h.advance(150_000)
  assert.equal(h.renewals, 9); assert.equal(h.expired, 0)
  h.controller.stop(); assert.equal(h.tasks.size, 0)
})

test("a stalled issuer cannot extend the admitted deadline", async () => {
  let finish!: () => void
  const h = harness(() => new Promise<void>(resolve => { finish = resolve }))
  h.controller.start(); await h.advance(150_000); await h.advance(150_000)
  assert.equal(h.expired, 1); assert.equal(h.tasks.size, 0)
  h.setExpiry(900_000); finish(); await h.advance(1)
  assert.equal(h.tasks.size, 0); assert.equal(h.expired, 1)
})

test("transient refresh retries only within the original grant", async () => {
  const h = harness(async () => { throw new Error("network unavailable") })
  h.controller.start(); await h.advance(150_000); await h.advance(1_000)
  assert.equal(h.renewals, 2); assert.equal(h.expired, 0)
  await h.advance(149_000); assert.equal(h.expired, 1); assert.equal(h.tasks.size, 0)
})

test("revoked browser authorization stops before expiry", async () => {
  const h = harness(async () => { throw Object.assign(new Error("forbidden"), { status: 403 }) })
  h.controller.start(); await h.advance(150_000)
  assert.equal(h.expired, 1); assert.equal(h.tasks.size, 0)
})

test("identity recovery fences old renewal completion", async () => {
  let finish!: () => void
  const h = harness(() => new Promise<void>(resolve => { finish = resolve }))
  h.controller.start(); await h.advance(150_000); h.controller.stop()
  h.setExpiry(900_000); h.controller.start(); const timers = [...h.tasks.keys()]
  finish(); await h.advance(1)
  assert.deepEqual([...h.tasks.keys()], timers); assert.equal(h.expired, 0)
  h.controller.stop()
})

test("a grant renews at half its life, leaving the second half to retry", async () => {
  const h = harness(undefined, 900_000); h.controller.start()
  await h.advance(449_000); assert.equal(h.renewals, 0)
  await h.advance(1_000); assert.equal(h.renewals, 1); assert.equal(h.expired, 0)
  h.controller.stop()
})

test("an issuer outage across the old renewal window cannot strand an idle grant", async () => {
  let outage = false
  const h = harness(async () => { if (outage) throw new Error("kernel target is unavailable"); h.setExpiry(h.now + 900_000) }, 900_000)
  h.controller.start()
  await h.advance(450_000); assert.equal(h.renewals, 1)
  // The relay grant admitted at 450 s lasts to 1350 s; the issuer is down from 600 s to 960 s.
  outage = true
  for (let at = 450_000; at < 960_000; at += 1_000) await h.advance(1_000)
  outage = false
  for (let at = 960_000; at < 1_300_000; at += 1_000) await h.advance(1_000)
  assert.equal(h.expired, 0); assert.ok(h.renewals >= 3)
  h.controller.stop()
})

test("failed renewals back off, are reported and never outlast the grant", async () => {
  const h = harness(async () => { throw new Error("kernel target is unavailable") }, 100_000)
  h.controller.start()
  for (let at = 0; at < 100_000; at += 1_000) await h.advance(1_000)
  assert.deepEqual(h.failures, [1, 2, 3, 4, 5, 6])
  assert.deepEqual(h.failureTimes, [50_000, 51_000, 53_000, 57_000, 65_000, 81_000])
  assert.equal(h.expired, 1)
})

test("default timer cleanup preserves the browser global receiver", (t) => {
  const clear = globalThis.clearTimeout
  t.mock.method(globalThis, "clearTimeout", function (this: unknown, id: ReturnType<typeof setTimeout>) {
    assert.ok(this === undefined || this === globalThis, "browser timer called with a foreign receiver")
    clear(id)
  })
  const controller = new BrowserKernelRelayRenewal({
    expiresAtMs: () => Date.now() + 300_000,
    renew: async () => {},
    onExpired: () => {},
  })
  controller.start()
  try {
    assert.doesNotThrow(() => controller.stop())
  } finally {
    // A failed regression must not retain its own timers.
    const timers = controller as unknown as { timer: ReturnType<typeof setTimeout> | null; deadline: ReturnType<typeof setTimeout> | null }
    if (timers.timer !== null) clear(timers.timer)
    if (timers.deadline !== null) clear(timers.deadline)
  }
})

// readmission is authority only for the sockets holding it.
test("replacement admission survives the retired grant deadline during a bootstrap outage", async () => {
  const h = harness(async () => { throw new Error("temporary network failure") })
  h.controller.start(); await h.advance(120_000)
  h.setExpiry(900_000); h.controller.start()
  await h.advance(180_000)
  assert.equal(h.expired, 0, "replacement sockets are valid beyond the retired grant")
  await h.advance(540_000); assert.equal(h.expired, 0)
  await h.advance(60_000); assert.equal(h.expired, 1, "replacement grant still expires without a new admission")
})

test("changed socket admissions fence a stalled old renewal", async () => {
  let finish!: () => void
  const h = harness(() => new Promise<void>(resolve => { finish = resolve }))
  h.controller.start(); await h.advance(240_000)
  h.setExpiry(900_000); h.controller.start(); const timers = [...h.tasks.keys()]
  finish(); await h.advance(1)
  assert.deepEqual([...h.tasks.keys()], timers, "old renewal cannot replace new binding timers")
  await h.advance(59_999); assert.equal(h.expired, 0)
  h.controller.stop()
})

test("stopping inside onRenewed or onRenewalFailed leaves no leaked renewal timers", async () => {
  for (const mode of ["renewed", "failed"] as const) {
    let now = 0, expiry = 300_000, nextId = 0
    const tasks = new Map<number, { at: number; callback: () => void }>()
    const controller = new BrowserKernelRelayRenewal({
      expiresAtMs: () => expiry,
      renew: async () => {
        if (mode === "failed") throw new Error("transient_error")
        expiry = now + 300_000
      },
      onExpired: () => {},
      onRenewed: () => { if (mode === "renewed") controller.stop() },
      onRenewalFailed: () => { if (mode === "failed") controller.stop() },
      nowMs: () => now,
      timer: {
        setTimeout: (callback, delay) => { const id = ++nextId; tasks.set(id, { at: now + delay, callback }); return id as unknown as ReturnType<typeof setTimeout> },
        clearTimeout: (id) => { tasks.delete(id as unknown as number) },
      },
    })
    controller.start()
    now += 150_000
    for (const [id, task] of [...tasks].sort((a, b) => a[1].at - b[1].at)) {
      if (task.at <= now && tasks.has(id)) { tasks.delete(id); task.callback(); for (let i = 0; i < 10; i++) await Promise.resolve() }
    }
    assert.equal(tasks.size, 0, `stop() inside ${mode} callback must not leak a rescheduled timer`)
  }
})

test("a non-finite expiry returned after renew is rejected as a renewal failure instead of stalling", async () => {
  const h = harness(async () => { h.setExpiry(Number.NaN) })
  h.controller.start()
  await h.advance(150_000)
  assert.deepEqual(h.failures, [1], "NaN expiry after renew triggers failure retry instead of stalling")
  assert.equal(h.expired, 0)
  h.controller.stop()
})
