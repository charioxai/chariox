// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { waitForDisplayDecoderSlot, type RoomDisplayVideoDecoder } from "./browser-room-display-decoder-queue.js"

function pressuredDecoder() {
  const events = new EventTarget()
  let queued = 8
  const decoder = {
    state: "configured",
    get decodeQueueSize() { return queued },
    addEventListener: events.addEventListener.bind(events),
    removeEventListener: events.removeEventListener.bind(events),
  } as RoomDisplayVideoDecoder
  let timeout = () => {}
  let clears = 0
  const timers = {
    setTimeout: (callback: () => void) => { timeout = callback; return 1 },
    clearTimeout: () => { clears++ },
  }
  return { decoder, timers, drain: () => { queued = 7; events.dispatchEvent(new Event("dequeue")) },
    timeout: () => timeout(), clears: () => clears }
}

test("decoder pressure waits for dequeue capacity", async () => {
  const fixture = pressuredDecoder(), lifetime = new AbortController()
  let settled = false
  const ready = waitForDisplayDecoderSlot(fixture.decoder, lifetime.signal, fixture.timers)
    .then(value => { settled = true; return value })
  await Promise.resolve()
  assert.equal(settled, false)
  fixture.drain()
  assert.equal(await ready, true)
  assert.equal(fixture.clears(), 1)
})

test("closing a pressured decoder settles its owned wait", async () => {
  const fixture = pressuredDecoder(), lifetime = new AbortController()
  const ready = waitForDisplayDecoderSlot(fixture.decoder, lifetime.signal, fixture.timers)
  lifetime.abort()
  assert.equal(await ready, false)
  assert.equal(fixture.clears(), 1)
})

test("a stalled decoder fails within the owned deadline", async () => {
  const fixture = pressuredDecoder(), lifetime = new AbortController()
  const ready = waitForDisplayDecoderSlot(fixture.decoder, lifetime.signal, fixture.timers)
  fixture.timeout()
  await assert.rejects(ready, /decoder stalled/)
  assert.equal(fixture.clears(), 1)
})

test("waitForDisplayDecoderSlot settles idempotently and skips arming a timer if capacity frees during setup", async () => {
  const fixture = pressuredDecoder(), lifetime = new AbortController()
  const ready = waitForDisplayDecoderSlot(fixture.decoder, lifetime.signal, fixture.timers)
  fixture.drain()
  // A racing timeout/abort after dequeue must not call clearTimeout a second time.
  fixture.timeout()
  lifetime.abort()
  assert.equal(await ready, true)
  assert.equal(fixture.clears(), 1, "clearTimeout runs exactly once even when dequeue, timeout, and abort race")

  // If decodeQueueSize drops below threshold right as the dequeue listener attaches, no timer is armed at all.
  let armed = 0
  let queued = 8
  const decoder = {
    state: "configured",
    get decodeQueueSize() { return queued },
    addEventListener() { queued = 7 },
    removeEventListener() {},
  } as unknown as RoomDisplayVideoDecoder
  const timers = { setTimeout: () => { armed++; return 1 }, clearTimeout: () => {} }
  assert.equal(await waitForDisplayDecoderSlot(decoder, new AbortController().signal, timers), true)
  assert.equal(armed, 0, "no stall timer armed when slot opens before check completes")
})
