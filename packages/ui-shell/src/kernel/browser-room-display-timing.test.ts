// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { browserDisplayTiming, roomDisplayTiming } from "@chariox/kernel-transport/browser-room-display-timing"

test("display timing dispatches via ownerDocument defaultView.CustomEvent and clamps negative duration", () => {
  const dom = new JSDOM("<!doctype html><body><canvas id='c'></canvas></body>")
  const canvas = dom.window.document.getElementById("c") as HTMLCanvasElement
  const detached = dom.window.document.createElement("canvas")
  const events: Array<{ type: string; detail: Record<string, unknown> }> = []
  dom.window.document.addEventListener("chariox:browser-display-timing", e => {
    events.push({ type: e.type, detail: (e as CustomEvent).detail })
  })
  dom.window.document.addEventListener("chariox:room-display-timing", e => {
    events.push({ type: e.type, detail: (e as CustomEvent).detail })
  })

  // Future started timestamp (minor clock skew) must clamp duration_ms to 0, not negative.
  const futureStart = performance.timeOrigin + performance.now() + 5000
  browserDisplayTiming(canvas, "client_present", futureStart, { sequence: 3, encodedBytes: 512 })
  roomDisplayTiming(detached, "client_decode", futureStart, { stream: 1 })
  // Unknown stage or non-finite start is ignored.
  browserDisplayTiming(canvas, "unknown_stage", futureStart)
  browserDisplayTiming(canvas, "client_present", Number.NaN)

  assert.equal(events.length, 2)
  assert.equal(events[0]!.type, "chariox:browser-display-timing")
  assert.equal(events[0]!.detail.duration_ms, 0)
  assert.equal(events[0]!.detail.sequence, 3)
  assert.equal(events[0]!.detail.detached, undefined)

  assert.equal(events[1]!.type, "chariox:room-display-timing")
  assert.equal(events[1]!.detail.duration_ms, 0)
  assert.equal(events[1]!.detail.detached, 1)
  dom.window.close()
})
