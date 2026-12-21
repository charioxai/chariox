// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import { BrowserKernelHeartbeatWatchdog } from "./browser-kernel-heartbeat-watchdog.js"
import { RelayFrameReceiver, relayBinaryHeaderBytes, relayBinaryPayloadBytes } from "./browser-relay-frame-transport.js"

type FakeTimer = {
  id: number
  callback: () => void
  delayMs: number
}

function fakeTimer() {
  const timers: FakeTimer[] = []
  const callbacks = new Map<number, () => void>()
  let nextId = 1
  return {
    timers,
    callbacks,
    timer: {
      setTimeout(callback: () => void, delayMs: number): number {
        const id = nextId++
        timers.push({ id, callback, delayMs })
        callbacks.set(id, callback)
        return id
      },
      clearTimeout(id: number): void {
        const index = timers.findIndex((entry) => entry.id === id)
        if (index >= 0) {
          timers.splice(index, 1)
        }
      },
    },
    fire(): void {
      const next = timers.shift()
      next?.callback()
    },
    fireCleared(id: number): void {
      callbacks.get(id)?.()
    },
  }
}

test("heartbeat watchdog trips onTimeout when activity stops", () => {
  const clock = fakeTimer()
  let timeouts = 0
  const watchdog = new BrowserKernelHeartbeatWatchdog({
    timeoutMs: 15_000,
    isActive: () => true,
    onTimeout: (lane) => {
      assert.equal(lane, "event")
      timeouts += 1
    },
    timer: clock.timer,
  })

  watchdog.noteActivity("event")
  assert.equal(clock.timers.length, 1)
  assert.equal(clock.timers[0].delayMs, 15_000)

  clock.fire()
  assert.equal(timeouts, 1)
  // Re-arms so it keeps watching if the reconnect does not restore the stream.
  assert.equal(clock.timers.length, 1)
})

test("heartbeat watchdog resets on each activity so a live stream never trips", () => {
  const clock = fakeTimer()
  let timeouts = 0
  const watchdog = new BrowserKernelHeartbeatWatchdog({
    timeoutMs: 15_000,
    isActive: () => true,
    onTimeout: () => {
      timeouts += 1
    },
    timer: clock.timer,
  })

  for (let i = 0; i < 5; i += 1) {
    watchdog.noteActivity("event")
  }
  // Only ever one pending timer; each note replaced the prior one.
  assert.equal(clock.timers.length, 1)
  assert.equal(timeouts, 0)
})

test("heartbeat watchdog ignores a cleared callback that was already queued", () => {
  const clock = fakeTimer()
  let timeouts = 0
  const watchdog = new BrowserKernelHeartbeatWatchdog({
    timeoutMs: 15_000,
    isActive: () => true,
    onTimeout: () => {
      timeouts += 1
    },
    timer: clock.timer,
  })

  watchdog.noteActivity("event")
  const clearedTimerId = clock.timers[0].id
  watchdog.noteActivity("event")
  assert.equal(clock.timers.length, 1)

  clock.fireCleared(clearedTimerId)
  assert.equal(timeouts, 0)
  assert.equal(clock.timers.length, 1, "stale callback must not replace the live timer")
})

test("heartbeat watchdog stays disarmed when there is nothing to watch", () => {
  const clock = fakeTimer()
  let active = false
  const watchdog = new BrowserKernelHeartbeatWatchdog({
    timeoutMs: 15_000,
    isActive: () => active,
    onTimeout: () => undefined,
    timer: clock.timer,
  })

  watchdog.noteActivity("event")
  assert.equal(clock.timers.length, 0, "no subscription -> no watchdog")

  active = true
  watchdog.noteActivity("event")
  assert.equal(clock.timers.length, 1)

  watchdog.stop()
  assert.equal(clock.timers.length, 0)
})

test("heartbeat watchdog does not trip after becoming inactive", () => {
  const clock = fakeTimer()
  let active = true
  let timeouts = 0
  const watchdog = new BrowserKernelHeartbeatWatchdog({
    timeoutMs: 15_000,
    isActive: () => active,
    onTimeout: () => {
      timeouts += 1
    },
    timer: clock.timer,
  })

  watchdog.noteActivity("event")
  active = false
  clock.fire()
  assert.equal(timeouts, 0, "timeout is a no-op once inactive")
})

test("heartbeat watchdog tracks event lanes independently", () => {
  const clock = fakeTimer()
  const timedOut: string[] = []
  const watchdog = new BrowserKernelHeartbeatWatchdog({
    timeoutMs: 15_000,
    isActive: () => true,
    onTimeout: (lane) => timedOut.push(lane),
    timer: clock.timer,
  })

  watchdog.noteActivity("event")
  watchdog.noteActivity("inventory_event")
  assert.equal(clock.timers.length, 2)

  watchdog.noteActivity("event")
  assert.equal(clock.timers.length, 2, "event activity must not reset inventory liveness")

  clock.fire()
  assert.deepEqual(timedOut, ["inventory_event"])
})

test("heartbeat watchdog does not let an active sibling mask a silent terminal subscription", () => {
  const clock = fakeTimer()
  const timedOut: string[] = []
  const watchdog = new BrowserKernelHeartbeatWatchdog({
    timeoutMs: 15_000,
    isActive: () => true,
    onTimeout: (_lane, watchKey) => timedOut.push(watchKey ?? "lane"),
    timer: clock.timer,
  })

  watchdog.noteActivity("event", "session:session-95:attachment-95")
  watchdog.noteActivity("event", "session:session-5:attachment-5")
  assert.equal(clock.timers.length, 2)
  // Agent-5 remains live on the same socket lane. Agent-95 has gone silent and
  // must still reach its own timeout boundary.
  watchdog.noteActivity("event", "session:session-5:attachment-5")
  clock.fire()

  assert.deepEqual(timedOut, ["session:session-95:attachment-95"])
})

test("heartbeat watchdog can stop every subscription on one lane", () => {
  const clock = fakeTimer()
  const timedOut: string[] = []
  const watchdog = new BrowserKernelHeartbeatWatchdog({
    timeoutMs: 15_000,
    isActive: () => true,
    onTimeout: (_lane, watchKey) => timedOut.push(watchKey),
    timer: clock.timer,
  })

  watchdog.noteActivity("event", "session:session-1:attachment-1")
  watchdog.noteActivity("event", "session:session-2:attachment-2")
  watchdog.noteActivity("inventory_event", "room_list")

  watchdog.stopLane("event")
  assert.equal(clock.timers.length, 1)
  clock.fire()
  assert.deepEqual(timedOut, ["room_list"])
})

test("heartbeat watchdog cleans an inactive watch without reopening an old generation", () => {
  const clock = fakeTimer()
  let active = true
  const timedOut: string[] = []
  const watchdog = new BrowserKernelHeartbeatWatchdog({
    timeoutMs: 15_000,
    isActive: () => active,
    onTimeout: (_lane, watchKey) => timedOut.push(watchKey),
    timer: clock.timer,
  })
  const watchKey = "session:session-95:attachment-95"
  const internals = watchdog as unknown as {
    lanes: Map<string, string>
    timerGenerations: Map<string, number>
    timerIds: Map<string, number>
  }

  watchdog.noteActivity("event", watchKey)
  const staleTimerId = clock.timers[0].id
  const armedGeneration = internals.timerGenerations.get(watchKey)
  assert.equal(internals.lanes.get(watchKey), "event")
  assert.equal(typeof armedGeneration, "number")

  active = false
  clock.fire()

  assert.equal(internals.lanes.has(watchKey), false, "inactive watches must leave the lane map")
  assert.equal(internals.timerIds.has(watchKey), false)
  const cleanedGeneration = internals.timerGenerations.get(watchKey)
  assert.ok(
    cleanedGeneration !== undefined && cleanedGeneration > (armedGeneration as number),
    "cleanup must retain a newer generation tombstone",
  )

  active = true
  watchdog.noteActivity("event", watchKey)
  const rearmedGeneration = internals.timerGenerations.get(watchKey)
  assert.ok(
    rearmedGeneration !== undefined && rearmedGeneration > (cleanedGeneration as number),
    "reusing a watch key must advance beyond the cleaned generation",
  )

  clock.fireCleared(staleTimerId)
  assert.deepEqual(timedOut, [], "a stale callback must not affect the rearmed watch")
  assert.equal(clock.timers.length, 1)

  clock.fire()
  assert.deepEqual(timedOut, [watchKey])
})

// incomplete frames have no subscription identity yet.
test("partial bytes defer a subscription timeout only once until its own event arrives", () => {
  const clock = fakeTimer()
  const timeouts: string[] = []
  const watchdog = new BrowserKernelHeartbeatWatchdog({
    timeoutMs: 15_000, isActive: () => true, isReceiving: () => true,
    onTimeout: (_lane, key) => timeouts.push(key), timer: clock.timer,
  })
  watchdog.noteActivity("event", "session:silent:view")
  watchdog.noteActivity("event", "session:healthy:view")
  clock.fire()
  clock.fire()
  assert.deepEqual(timeouts, [], "both watches allow one partial frame to finish")
  watchdog.noteActivity("event", "session:healthy:view")
  clock.fire()
  assert.deepEqual(timeouts, ["session:silent:view"], "another subscription cannot renew the deferral")
  watchdog.stop("session:silent:view")
  clock.fire()
  assert.deepEqual(timeouts, ["session:silent:view"], "its own decoded event restores the healthy watch's allowance")
  clock.fire()
  assert.deepEqual(timeouts, ["session:silent:view", "session:healthy:view"])
})

test("stalled partial transfers do not defer a subscription timeout", () => {
  const clock = fakeTimer()
  let timeouts = 0
  const watchdog = new BrowserKernelHeartbeatWatchdog({
    timeoutMs: 15_000, isActive: () => true, isReceiving: () => false,
    onTimeout: () => { timeouts++ }, timer: clock.timer,
  })
  watchdog.noteActivity("inventory_event")
  clock.fire()
  assert.equal(timeouts, 1)
})

// inventory has one watch, so fresh chunks cannot hide a sibling.
test("heartbeat timeout respects same-lane inventory chunk progress", () => {
  const clock = fakeTimer()
  let progressing = true
  const timeouts: string[] = []
  const watchdog = new BrowserKernelHeartbeatWatchdog({
    timeoutMs: 30_000, isActive: () => true,
    isReceiving: lane => lane === "inventory_event" && progressing,
    onTimeout: (_lane, key) => timeouts.push(key), timer: clock.timer,
  })
  watchdog.noteActivity("inventory_event", "room_list")
  for (let interval = 0; interval < 8; interval++) clock.fire()
  assert.deepEqual(timeouts, [], "fresh inventory progress can outlast many heartbeat intervals")
  progressing = false
  clock.fire()
  assert.deepEqual(timeouts, ["room_list"], "stalled inventory still reconnects")
})

test("row 1293: tightened watchdog samples remaining grace once so crossing the boundary between reads never falls back to 30 s", () => {
  const clock = fakeTimer()
  let now = 0
  const receiver = new RelayFrameReceiver(undefined, () => now)
  const buf = new ArrayBuffer(relayBinaryHeaderBytes + relayBinaryPayloadBytes)
  const view = new DataView(buf)
  view.setUint8(0, 67); view.setUint8(1, 88); view.setUint8(2, 66); view.setUint8(3, 49)
  view.setUint32(4, 1); view.setUint32(8, 0); view.setUint32(12, 2 * relayBinaryPayloadBytes)
  assert.equal(receiver.receiveBinary(buf, () => {}), null)

  // Advance clock across the 15,000 ms boundary if sampled twice during one callback.
  let reads = 0
  const sampleClock = () => {
    reads++
    return reads === 1 ? 14_999.9 : 15_000.1
  }
  const timedOut: string[] = []
  const watchdog = new BrowserKernelHeartbeatWatchdog({
    timeoutMs: 30_000,
    isActive: () => true,
    isReceiving: () => { now = sampleClock(); return receiver.receiving(15_000) },
    receivingRemainingMs: () => { now = sampleClock(); return receiver.remainingGraceMs(15_000) },
    onTimeout: (_lane, key) => timedOut.push(key),
    timer: clock.timer,
  })

  watchdog.noteActivity("inventory_event")
  watchdog.tighten("inventory_event", 15_000)
  // First read sees 0.1 ms remaining -> must sample only ONCE and re-arm for 1 ms, NOT 30,000 ms.
  clock.fire()
  assert.equal(reads, 1, "tightened watchdog must sample remaining grace only once per check")
  assert.deepEqual(timedOut, [])
  assert.equal(clock.timers[0]?.delayMs, 1, "positive sub-ms remainder re-arms for 1 ms, never 30 s")

  // Next check sees expired (15,000.1 ms) -> must time out immediately on that single sample.
  clock.fire()
  assert.equal(reads, 2)
  assert.deepEqual(timedOut, ["inventory_event"])
})
