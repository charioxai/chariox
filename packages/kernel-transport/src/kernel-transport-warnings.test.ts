// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { TransportWarningLimiter } from "./kernel-transport-warnings.js"

function harness() {
  const timers: { run: () => void; at: number; cancelled: boolean }[] = []
  let now = 0
  const summaries: Record<string, number>[] = []
  const limiter = new TransportWarningLimiter(repeats => summaries.push({ ...repeats }), {
    setTimeout: ((run: () => void, ms: number) => { const timer = { run, at: now + ms, cancelled: false }; timers.push(timer); return timer }) as unknown as typeof setTimeout,
    clearTimeout: ((timer: { cancelled: boolean }) => { timer.cancelled = true }) as unknown as typeof clearTimeout,
  }, 30_000)
  const advance = (ms: number) => { now += ms; for (const timer of timers.filter(timer => !timer.cancelled && timer.at <= now)) { timer.cancelled = true; timer.run() } }
  return { limiter, summaries, advance }
}

test("a kernel that stays down warns once per kind, then once per window with the counts", () => {
  const { limiter, summaries, advance } = harness()
  const logged: string[] = []
  // The owner's console showed 17 to 18 warnings in the first 30 seconds of a dead kernel, four kinds among them.
  const events = ["relay_websocket_connect_failed", "local_carrier_switch_failed", "relay_control_replay_failed", ...Array.from({ length: 14 }, () => "relay_event_reconnect_failed")]
  for (const event of events) { if (limiter.admit(event)) logged.push(event); advance(1_500) }
  assert.deepEqual(logged, ["relay_websocket_connect_failed", "local_carrier_switch_failed", "relay_control_replay_failed", "relay_event_reconnect_failed"], "one full warning for each kind")
  assert.deepEqual(summaries, [], "the repeats are not logged one by one")
  advance(30_000)
  assert.deepEqual(summaries, [{ relay_event_reconnect_failed: 13 }], "they are summarised once for the window")
  assert.equal(limiter.admit("relay_event_reconnect_failed"), false)
  assert.equal(limiter.admit("relay_event_reconnect_failed"), false)
  advance(30_000)
  assert.deepEqual(summaries[1], { relay_event_reconnect_failed: 2 }, "repeats that go on are summarised again")
  advance(120_000)
  assert.equal(summaries.length, 2, "and nothing is logged once they stop")
})

test("a new kind of warning is logged in full, and a disposed limiter logs nothing more", () => {
  const { limiter, summaries, advance } = harness()
  assert.equal(limiter.admit("a"), true)
  assert.equal(limiter.admit("a"), false)
  assert.equal(limiter.admit("b"), true)
  limiter.dispose()
  assert.equal(limiter.admit("a"), false, "repeats after dispose never re-arm a summary timer")
  assert.equal(limiter.admit("c"), false, "new events after dispose are never admitted")
  advance(60_000)
  assert.deepEqual(summaries, [])
})
