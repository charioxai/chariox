// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { inventoryFreshMs, inventoryReadGapMs, startKernelInventoryStore } from "./kernel-inventory-store.js"
import { snapshot, virtualClock } from "./test-support.js"

function fixture(options: { readonly fails?: () => boolean } = {}) {
  const clock = virtualClock()
  const listeners = new Set<() => void>()
  let visible = true, ready = true
  let reads = 0, applied = 0, failed = 0
  const page = { visible: () => visible, onChange: (listener: () => void) => { listeners.add(listener); return () => { listeners.delete(listener) } } }
  const store = startKernelInventoryStore({
    now: clock.now, schedule: clock.schedule, jitter: delay => delay, retryDelaysMs: [1_000, 2_000], visibility: page,
    linkReady: () => ready, live: () => true,
    read: async () => { reads++; return options.fails?.() ? { kind: "failed", reason: "no answer" } as never : { kind: "snapshot", snapshot: snapshot([{ id: "r1" }]) } as never },
    apply: () => { applied++ }, failed: () => { failed++ }, readStarted: () => {}, readEnded: () => {},
  })
  return {
    clock, store, reads: () => reads, applied: () => applied, failed: () => failed,
    show(next: boolean) { visible = next; for (const listener of [...listeners]) listener() },
    link(next: boolean) { ready = next; store.linkChanged(next) },
  }
}

test("a cold store reads once the link is ready, and reads nothing more until something says the list changed", async () => {
  const f = fixture()
  f.link(true); await f.clock.advance(10)
  assert.equal(f.reads(), 1)
  assert.equal(f.store.state().phase, "fresh")
  f.store.revalidate("link-ready"); f.store.revalidate("visible"); await f.clock.advance(10)
  assert.equal(f.reads(), 1, "a confirmed list is not read again because someone asks whether it is current")
})

test("a seeded list that was confirmed a moment ago is fresh, an old one is read at once", async () => {
  const recent = fixture()
  recent.store.seed(recent.clock.now() - 1_000); recent.link(true); await recent.clock.advance(10)
  assert.equal(recent.reads(), 0)
  assert.equal(recent.store.state().phase, "fresh")
  const old = fixture()
  old.store.seed(old.clock.now() - inventoryFreshMs - 1); assert.equal(old.store.state().phase, "cached")
  old.link(true); await old.clock.advance(10)
  assert.equal(old.reads(), 1)
  const never = fixture()
  never.store.seed(null); never.link(true); await never.clock.advance(10)
  assert.equal(never.reads(), 1)
})

test("changes close together cost one read per gap, however many ask, and the list is stale until it is read", async () => {
  const f = fixture()
  f.link(true); await f.clock.advance(10)
  for (let index = 0; index < 5; index++) f.store.revalidate("changed")
  assert.equal(f.store.state().phase, "stale")
  await f.clock.advance(inventoryReadGapMs - 100)
  assert.equal(f.reads(), 1)
  await f.clock.advance(200)
  assert.equal(f.reads(), 2, "one queued read")
  assert.equal(f.store.state().phase, "fresh")
  await f.clock.advance(60_000 - 100)
  assert.equal(f.reads(), 2)
})

test("a change that arrives while the list is being read is not made fresh by that read", async () => {
  const f = fixture()
  let release = () => {}
  const slow = startKernelInventoryStore({
    now: f.clock.now, schedule: f.clock.schedule, jitter: delay => delay, retryDelaysMs: [1_000], visibility: undefined, linkReady: () => true, live: () => true,
    read: () => new Promise(resolve => { release = () => resolve({ kind: "snapshot", snapshot: snapshot([]) } as never) }),
    apply: () => {}, failed: () => {}, readStarted: () => {}, readEnded: () => {},
  })
  void slow.read(); await f.clock.advance(10)
  slow.revalidate("changed")
  release(); await f.clock.advance(10)
  assert.equal(slow.state().phase, "stale")
  slow.stop()
})

test("rows applied keep a list fresh past the age limit; a list nobody vouched for is read when the tab is shown", async () => {
  const f = fixture()
  f.link(true); await f.clock.advance(10)
  for (let spent = 0; spent < 5 * inventoryFreshMs; spent += 30_000) { await f.clock.advance(30_000); f.store.rowsApplied() }
  f.show(false); await f.clock.advance(10_000); f.show(true); await f.clock.advance(10)
  assert.equal(f.reads(), 1, "events kept vouching for the list")
  const quiet = fixture()
  quiet.link(true); await quiet.clock.advance(10)
  quiet.show(false); await quiet.clock.advance(inventoryFreshMs + 1_000); quiet.show(true); await quiet.clock.advance(10)
  assert.equal(quiet.reads(), 2, "a minute without word: one read when the tab is shown")
})

test("a hidden page starts no timers and reads nothing; shown again, one read for what it missed", async () => {
  const f = fixture()
  f.link(true); await f.clock.advance(10)
  f.show(false)
  for (let index = 0; index < 5; index++) { f.store.revalidate("changed"); await f.clock.advance(20_000) }
  assert.equal(f.reads(), 1)
  f.show(true); await f.clock.advance(10)
  assert.equal(f.reads(), 2)
  assert.equal(f.store.state().phase, "fresh")
})

test("a link that was lost and comes back is read again; one that never was ready has lost nothing", async () => {
  const f = fixture()
  f.store.seed(f.clock.now() - 1_000)
  f.link(false); f.link(true); await f.clock.advance(10)
  assert.equal(f.reads(), 0)
  f.link(false); assert.equal(f.store.state().phase, "stale")
  await f.clock.advance(10_000)
  f.link(true); await f.clock.advance(10)
  assert.equal(f.reads(), 1)
})

test("a failed read is tried again on growing pauses while the link is ready and the page shown, and a person's read ignores the gap", async () => {
  let failing = true
  const f = fixture({ fails: () => failing })
  f.link(true); await f.clock.advance(10)
  assert.equal(f.store.state().phase, "error")
  await f.clock.advance(1_000); assert.equal(f.reads(), 2)
  await f.clock.advance(2_000); assert.equal(f.reads(), 3)
  f.show(false); await f.clock.advance(60_000); assert.equal(f.reads(), 3, "a hidden page does not retry")
  failing = false
  f.show(true); await f.clock.advance(10)
  assert.equal(f.reads(), 4)
  assert.equal(f.store.state().phase, "fresh")
  await f.store.read(); await f.store.read()
  assert.equal(f.reads(), 6, "a read asked for in person goes out whatever the gap")
})

test("a page nobody sees reads a list it knows nothing of once, and does not try again when that fails", async () => {
  let failing = true
  const f = fixture({ fails: () => failing })
  f.show(false)
  f.link(true); await f.clock.advance(10)
  assert.equal(f.reads(), 1)
  await f.clock.advance(120_000)
  assert.equal(f.reads(), 1, "no retry while hidden")
  failing = false
  f.show(true); await f.clock.advance(10)
  assert.equal(f.reads(), 2)
  assert.equal(f.store.state().phase, "fresh")
})

test("row 2368: a read withheld by device_locked pauses retries while locked and reads once on unlock", async () => {
  const clock = virtualClock()
  const listeners = new Set<() => void>()
  let visible = true, locked = true
  let reads = 0, applied = 0, failed = 0
  const page = { visible: () => visible, onChange: (listener: () => void) => { listeners.add(listener); return () => { listeners.delete(listener) } } }
  const store = startKernelInventoryStore({
    now: clock.now, schedule: clock.schedule, jitter: delay => delay, retryDelaysMs: [1_000, 2_000], visibility: page,
    linkReady: () => true, live: () => true,
    read: async () => {
      reads++
      if (locked) throw Object.assign(new Error("This device is locked."), { code: "device_locked", kernelRefused: true })
      return { kind: "snapshot", snapshot: snapshot([{ id: "r1" }]) }
    },
    apply: () => { applied++ }, failed: () => { failed++ }, readStarted: () => {}, readEnded: () => {},
  })
  store.linkChanged(true); await clock.advance(10)
  assert.equal(reads, 1)
  assert.equal(failed, 0, "device_locked does not mark the Room list failed")
  await clock.advance(120_000)
  assert.equal(reads, 1, "no backoff retries while the device screen is locked")
  visible = false; for (const listener of [...listeners]) listener()
  visible = true; for (const listener of [...listeners]) listener()
  await clock.advance(10)
  assert.equal(reads, 1, "waking to the lock screen does not fire another doomed read")
  locked = false
  store.revalidate("changed"); await clock.advance(10)
  assert.equal(reads, 2, "unlock triggers one fresh read immediately")
  assert.equal(applied, 1)
  assert.equal(store.state().phase, "fresh")
  store.stop()
})

test("row 2368: unlock overtaking an in-flight device_locked Room-list read immediately re-reads instead of staying locked", async () => {
  const clock = virtualClock()
  let rejectInFlight!: (error: Error) => void
  let reads = 0, applied = 0
  const store = startKernelInventoryStore({
    now: clock.now, schedule: clock.schedule, jitter: delay => delay, retryDelaysMs: [1_000], visibility: undefined,
    linkReady: () => true, live: () => true,
    read: () => {
      reads++
      if (reads === 1) return new Promise((_, reject) => { rejectInFlight = reject })
      return Promise.resolve({ kind: "snapshot", snapshot: snapshot([{ id: "r1" }]) })
    },
    apply: () => { applied++ }, failed: () => {}, readStarted: () => {}, readEnded: () => {},
  })
  store.linkChanged(true); await clock.advance(10)
  assert.equal(reads, 1)
  // Unlock arrives while the pre-unlock read is still in flight.
  store.revalidate("changed")
  rejectInFlight(Object.assign(new Error("This device is locked."), { code: "device_locked", kernelRefused: true }))
  await clock.advance(10)
  assert.equal(reads, 2, "stale pre-unlock refusal must not block the post-unlock read")
  assert.equal(applied, 1)
  assert.equal(store.state().phase, "fresh")
  store.stop()
})
