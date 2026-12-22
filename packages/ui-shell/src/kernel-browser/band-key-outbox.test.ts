// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { BandKeyOutbox } from "./band-key-outbox.js"

test("BandKeyOutbox does not stay pending after a dropped click in drain", () => {
  let now = 0
  const outbox = new BandKeyOutbox({ now: () => now, maxAgeMs: 15_000, max: 16, pointerMaxAgeMs: 2_000 })

  // Tab-strip click (y < 36) cannot be reaimed across a width change.
  assert.equal(outbox.push({ kind: "click", x: 200, y: 15 }, "900x88"), true)
  assert.equal(outbox.push({ kind: "text", text: "a" }), true)
  assert.equal(outbox.pending, true)

  now = 100
  assert.deepEqual(outbox.drain("600x88"), [])
  // Empty outbox must never keep ChromeBand in pending/queueing mode.
  assert.equal(outbox.pending, false)

  // Trailing unmodified typing right after the dropped click stays suppressed during the bounded window.
  assert.equal(outbox.acceptLive({ kind: "text", text: "b" }), false)
  assert.equal(outbox.acceptLive({ kind: "key", key: "Enter" }), false)

  // Middle/right clicks and wheel scrolls pass through immediately without clearing typing suppression.
  assert.equal(outbox.acceptLive({ kind: "click", x: 100, y: 15, button: "middle" }), true)
  assert.equal(outbox.acceptLive({ kind: "scroll", x: 100, y: 15, delta_x: 0, delta_y: 120 }), true)
  assert.equal(outbox.acceptLive({ kind: "text", text: "c" }), false)

  // A new primary click passes through immediately and restores typing.
  assert.equal(outbox.acceptLive({ kind: "click", x: 200, y: 56 }), true)
  assert.equal(outbox.acceptLive({ kind: "text", text: "d" }), true)
})

test("BandKeyOutbox control shortcuts clear post-drop suppression and expire after pointerMaxAgeMs", () => {
  let now = 0
  const outbox = new BandKeyOutbox({ now: () => now, maxAgeMs: 15_000, max: 16, pointerMaxAgeMs: 2_000 })

  outbox.push({ kind: "click", x: 200, y: 15 }, "900x88")
  now = 2_500
  assert.deepEqual(outbox.drain("900x88"), [])
  assert.equal(outbox.pending, false)

  // Ctrl+L clears suppression immediately so subsequent typing works.
  assert.equal(outbox.acceptLive({ kind: "text", text: "x" }), false)
  assert.equal(outbox.acceptLive({ kind: "key", key: "l", modifiers: 2 }), true)
  assert.equal(outbox.acceptLive({ kind: "text", text: "y" }), true)

  // Without any click or shortcut, suppression expires after pointerMaxAgeMs.
  outbox.push({ kind: "click", x: 200, y: 15 }, "900x88")
  now = 3_000
  assert.deepEqual(outbox.drain("600x88"), [])
  assert.equal(outbox.acceptLive({ kind: "text", text: "z" }), false)
  now = 5_001
  assert.equal(outbox.acceptLive({ kind: "text", text: "z" }), true)
})

test("BandKeyOutbox expires an aged-out click instead of stranding pending or lost state", () => {
  let now = 0
  const outbox = new BandKeyOutbox({ now: () => now, maxAgeMs: 15_000, max: 16 })

  outbox.push({ kind: "click", x: 200, y: 15 }, "900x88")
  now = 15_001
  assert.equal(outbox.pending, false)
  assert.equal(outbox.acceptLive({ kind: "text", text: "a" }), true)
})

test("BandKeyOutbox preserves control shortcuts queued after a dropped click in drain", () => {
  let now = 0
  const outbox = new BandKeyOutbox({ now: () => now, maxAgeMs: 15_000, max: 16, pointerMaxAgeMs: 2_000 })

  outbox.push({ kind: "click", x: 200, y: 15 }, "900x88")
  outbox.push({ kind: "text", text: "x" })
  outbox.push({ kind: "key", key: "l", modifiers: 2 })
  outbox.push({ kind: "text", text: "g" })
  now = 100

  assert.deepEqual(outbox.drain("600x88"), [
    { kind: "key", key: "l", modifiers: 2 },
    { kind: "text", text: "g" },
  ])
  assert.equal(outbox.pending, false)
  assert.equal(outbox.acceptLive({ kind: "text", text: "o" }), true)
})
