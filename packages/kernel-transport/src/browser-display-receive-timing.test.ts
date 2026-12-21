// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { copyDisplayReceive, stampDisplayReceive } from "./browser-display-receive-timing.js"

const receivedAt = Symbol.for("chariox.display.receivedAt")
const eventId = Symbol.for("chariox.display.eventId")

test("stampDisplayReceive and copyDisplayReceive stay non-enumerable and allow re-stamping without throwing", () => {
  const frame: Record<string | symbol, unknown> = { event_id: 7 }
  stampDisplayReceive(frame, 100.5)
  assert.equal(frame[receivedAt], 100.5)
  assert.equal(frame[eventId], 7)
  assert.equal(JSON.stringify(frame), '{"event_id":7}')

  // Re-stamping the same object with an updated receive timestamp or event id must update instead of throwing TypeError.
  stampDisplayReceive(frame, 250.25, 9)
  assert.equal(frame[receivedAt], 250.25)
  assert.equal(frame[eventId], 9)

  const target: Record<string | symbol, unknown> = {}
  stampDisplayReceive(target, 50, 1)
  copyDisplayReceive(frame, target)
  assert.equal(target[receivedAt], 250.25)
  assert.equal(target[eventId], 9)
  assert.equal(Object.keys(target).length, 0)
})

test("stampDisplayReceive ignores non-finite values without clobbering existing stamps", () => {
  const frame: Record<string | symbol, unknown> = {}
  stampDisplayReceive(frame, 42, 3)
  stampDisplayReceive(frame, Number.NaN, Number.POSITIVE_INFINITY)
  assert.equal(frame[receivedAt], 42)
  assert.equal(frame[eventId], 3)
})
