// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import { BrowserKernelControlLiveness } from "./browser-kernel-control-liveness.js"

function harness(probeOutcome: "answered" | "timed out" | "pending") {
  let now = 0
  let pendingSince: number | null = null
  const timers: Array<() => void> = []
  const lost: string[] = []
  let probes = 0
  const liveness = new BrowserKernelControlLiveness({
    oldestPendingAtMs: () => pendingSince,
    probe: async () => {
      probes += 1
      if (probeOutcome === "answered") return { RelayStatus: {} }
      if (probeOutcome === "timed out") throw new Error("kernel request timed out")
      return new Promise(() => undefined)
    },
    lost: reason => { lost.push(reason) },
    now: () => now,
    timer: { setTimeout: (callback) => timers.push(callback), clearTimeout: () => undefined },
    silenceMs: 6_000,
  })
  return {
    liveness,
    lost,
    probes: () => probes,
    request(atMs: number) { pendingSince = atMs; liveness.noteRequest() },
    settle() { pendingSince = null },
    async advance(toMs: number) {
      now = toMs
      const due = timers.splice(0)
      for (const callback of due) callback()
      await new Promise(resolve => setImmediate(resolve))
    },
  }
}

// a phone's network switch leaves the control socket open but dead.
test("a control request that hears nothing is probed, and an unanswered probe loses the socket", async () => {
  const h = harness("timed out")
  h.request(0)
  await h.advance(3_000)
  assert.equal(h.probes(), 0, "a short wait is not silence")
  await h.advance(6_000)
  assert.equal(h.probes(), 1)
  assert.deepEqual(h.lost, ["kernel did not answer on the control socket"])
})

test("an answered probe keeps the socket and waits a whole silence before asking again", async () => {
  const h = harness("answered")
  h.request(0)
  await h.advance(6_000)
  assert.equal(h.probes(), 1)
  await h.advance(9_000)
  assert.equal(h.probes(), 1, "the probe's answer counts as activity")
  await h.advance(12_000)
  assert.equal(h.probes(), 2)
  assert.deepEqual(h.lost, [])
})

test("activity on the socket and settled requests never probe", async () => {
  const h = harness("timed out")
  h.request(0)
  h.liveness.noteInbound()
  await h.advance(5_000)
  h.liveness.noteInbound()
  await h.advance(9_000)
  assert.equal(h.probes(), 0, "a large response still arriving is not silence")
  h.settle()
  await h.advance(60_000)
  await h.advance(120_000)
  assert.equal(h.probes(), 0)
  assert.deepEqual(h.lost, [])
})

test("a probe nobody answers on a link that carries nothing loses the socket", async () => {
  const h = harness("pending")
  h.request(0)
  await h.advance(6_000)
  await h.advance(12_000)
  assert.equal(h.probes(), 1, "one probe at a time")
  assert.deepEqual(h.lost, [])
  await h.advance(14_000)
  assert.deepEqual(h.lost, ["kernel did not answer on the control socket"])
})

// A 3 MB catalog on another socket of a busy phone link delays the probe's answer.
test("a probe stuck behind data arriving on other sockets is not a lost socket", async () => {
  const h = harness("pending")
  h.request(0)
  await h.advance(6_000)
  await h.advance(10_000)
  h.liveness.noteLinkInbound()
  await h.advance(16_000)
  h.liveness.noteLinkInbound()
  await h.advance(22_000)
  assert.deepEqual(h.lost, [])
  await h.advance(24_000)
  assert.deepEqual(h.lost, ["kernel did not answer on the control socket"], "the link went quiet too")
})

// a 50 s catalog transfer on a slow link keeps the control socket busy past the probe's own 30 s deadline.
function stuckProbeHarness() {
  let now = 0
  const timers: Array<() => void> = []
  const lost: string[] = []
  let expire!: () => void
  const liveness = new BrowserKernelControlLiveness({
    oldestPendingAtMs: () => 0,
    probe: () => new Promise((_resolve, reject) => { expire = () => reject(new Error("kernel request timed out")) }),
    lost: reason => { lost.push(reason) },
    now: () => now,
    timer: { setTimeout: (callback) => timers.push(callback), clearTimeout: () => undefined },
    silenceMs: 6_000,
  })
  return {
    liveness, lost, expire: () => expire(),
    async advance(toMs: number) {
      now = toMs
      for (const callback of timers.splice(0)) callback()
      await new Promise(resolve => setImmediate(resolve))
    },
  }
}

test("a probe whose deadline passes while response chunks keep arriving does not lose the socket", async () => {
  const h = stuckProbeHarness()
  h.liveness.noteRequest()
  await h.advance(6_000)
  for (let at = 8_000; at <= 36_000; at += 2_000) { await h.advance(at); h.liveness.noteInbound() }
  h.expire()
  await new Promise(resolve => setImmediate(resolve))
  assert.deepEqual(h.lost, [], "chunks arrived up to a second before the probe deadline")
})

test("a probe whose deadline passes after the chunks stopped still loses the socket", async () => {
  const h = stuckProbeHarness()
  h.liveness.noteRequest()
  await h.advance(6_000)
  await h.advance(10_000); h.liveness.noteInbound()
  await h.advance(36_000)
  h.expire()
  await new Promise(resolve => setImmediate(resolve))
  assert.deepEqual(h.lost, ["kernel did not answer on the control socket"], "26 s of silence after the last chunk is a dead socket")
})

test("V3: probeNow() detects a half-open idle socket within 2.5s and leaves a live idle socket open", async () => {
  const dead = harness("pending")
  dead.liveness.probeNow(2_500)
  assert.equal(dead.probes(), 1, "probeNow sends immediately even with zero pending control requests")
  await dead.advance(2_499)
  assert.deepEqual(dead.lost, [], "still within probeNow deadline")
  await dead.advance(2_500)
  assert.deepEqual(dead.lost, ["kernel did not answer on the control socket"], "unanswered visibility probe loses half-open socket promptly")

  const live = harness("answered")
  live.liveness.probeNow(2_500)
  await live.advance(50)
  assert.equal(live.probes(), 1)
  assert.deepEqual(live.lost, [], "an answered visibility probe keeps the idle socket open")
  await live.advance(10_000)
  assert.equal(live.probes(), 1, "no further probes while idle")
})
