// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"

import {
  advanceWheelGesture,
  hasNestedHorizontalScroller,
  wheelGestureIdleMs,
  wheelSwitchCooldownMs,
  wheelSwitchThreshold,
  type WheelGesture,
  type WheelSample,
} from "./room-canvas-wheel.js"

interface TestScrollNode {
  parentElement: TestScrollNode | null
  scrollLeft: number
  scrollWidth: number
  clientWidth: number
  scrollTop: number
  scrollHeight: number
  clientHeight: number
  overflowX: string
  overflowY: string
}

interface ScrollOptions {
  left?: number
  width?: number
  clientWidth?: number
  top?: number
  height?: number
  clientHeight?: number
  overflowX?: string
  overflowY?: string
}

function scrollNode(parentElement: TestScrollNode | null, options: ScrollOptions = {}): TestScrollNode {
  return {
    parentElement,
    scrollLeft: options.left ?? 0,
    scrollWidth: options.width ?? 100,
    clientWidth: options.clientWidth ?? 100,
    scrollTop: options.top ?? 0,
    scrollHeight: options.height ?? 100,
    clientHeight: options.clientHeight ?? 100,
    overflowX: options.overflowX ?? "hidden",
    overflowY: options.overflowY ?? "hidden",
  }
}

const overflowXFor = (node: TestScrollNode) => node.overflowX

test("a vertically scrollable pane interior does not block horizontal Room navigation", () => {
  const strip = scrollNode(null, { width: 1100, clientWidth: 1100, overflowX: "hidden" })
  const terminal = scrollNode(strip, { height: 300, clientHeight: 100, overflowY: "auto" })
  const workPile = scrollNode(strip, { height: 300, clientHeight: 100, overflowY: "auto" })

  assert.equal(hasNestedHorizontalScroller(terminal, strip, overflowXFor), false)
  assert.equal(hasNestedHorizontalScroller(workPile, strip, overflowXFor), false)
})

test("a wide code block or table blocks horizontal pane switching mid-scroll AND at both edges", () => {
  const strip = scrollNode(null, { width: 1100, clientWidth: 1100, overflowX: "hidden" })
  const codeBlock = scrollNode(strip, { width: 900, clientWidth: 400, overflowX: "auto" })
  const line = scrollNode(codeBlock)

  // Left edge
  codeBlock.scrollLeft = 0
  assert.equal(hasNestedHorizontalScroller(line, strip, overflowXFor), true)
  // Mid-scroll
  codeBlock.scrollLeft = 250
  assert.equal(hasNestedHorizontalScroller(line, strip, overflowXFor), true)
  // Right edge — still blocks so scrolling a wide code block never leaks into pane switching
  codeBlock.scrollLeft = 500
  assert.equal(hasNestedHorizontalScroller(line, strip, overflowXFor), true)
})

test("a non-overflowing code block does not block horizontal pane switching", () => {
  const strip = scrollNode(null, { width: 1100, clientWidth: 1100, overflowX: "hidden" })
  const narrowCode = scrollNode(strip, { width: 400, clientWidth: 400, overflowX: "auto" })
  const line = scrollNode(narrowCode)

  assert.equal(hasNestedHorizontalScroller(line, strip, overflowXFor), false)
})

test("switch threshold scales as a clear fraction of the pane width with sensible bounds", () => {
  assert.equal(wheelSwitchThreshold(480), 140)
  assert.equal(wheelSwitchThreshold(600), 150)
  assert.equal(wheelSwitchThreshold(800), 200)
  assert.equal(wheelSwitchThreshold(1200), 260)
  assert.equal(wheelSwitchThreshold(800, true), 80)
})

function runSamples(samples: readonly WheelSample[], start = 0, maxTile = 4) {
  let gesture: WheelGesture | null = null
  let tile = start
  const switches: number[] = []
  const prevented: boolean[] = []
  for (const sample of samples) {
    const step = advanceWheelGesture(gesture, sample)
    gesture = step.gesture
    prevented.push(step.preventDefault)
    if (step.navigate !== 0) {
      switches.push(step.navigate)
      tile = Math.max(0, Math.min(maxTile, tile + step.navigate))
    }
  }
  return { tile, switches, prevented, gesture }
}

test("Row 1258: vertical reading with slight sideways drift never switches panes or prevents vertical scroll", () => {
  const samples: WheelSample[] = [
    { at: 0, dx: 4, dy: 30, paneWidth: 560 },
    { at: 16, dx: 6, dy: 42, paneWidth: 560 },
    { at: 32, dx: 8, dy: 38, paneWidth: 560 },
    { at: 48, dx: 10, dy: 24, paneWidth: 560 },
    // Tail of vertical scroll where dx briefly exceeds dy
    { at: 64, dx: 18, dy: 4, paneWidth: 560 },
    { at: 80, dx: 16, dy: 2, paneWidth: 560 },
    { at: 96, dx: 14, dy: 0, paneWidth: 560 },
  ]
  const res = runSamples(samples)
  assert.deepEqual(res.switches, [])
  assert.equal(res.tile, 0)
  assert.ok(res.prevented.every(value => !value), "vertical reading never calls preventDefault")
})

test("Row 1258: small horizontal drift and diagonal scroll never switch panes", () => {
  // Small horizontal drift (< 140px threshold for 560px pane), repeated across separate gestures
  const smallDrift: WheelSample[] = [
    { at: 0, dx: 30, dy: 0, paneWidth: 560 },
    { at: 20, dx: 40, dy: 0, paneWidth: 560 },
    { at: 40, dx: 35, dy: 0, paneWidth: 560 }, // total 105 < 140
    { at: 400, dx: 50, dy: 0, paneWidth: 560 },
    { at: 420, dx: 50, dy: 0, paneWidth: 560 }, // new gesture: total 100 < 140
  ]
  assert.deepEqual(runSamples(smallDrift).switches, [])

  // Diagonal drift (|dx| = 300 > threshold, but |dx| < 2 * |dy|)
  const diagonal: WheelSample[] = Array.from({ length: 10 }, (_, i) => ({
    at: i * 16,
    dx: 30,
    dy: 20,
    paneWidth: 560,
  }))
  assert.deepEqual(runSamples(diagonal).switches, [])
})

test("Row 1258: a deliberate horizontal swipe switches exactly one pane and ignores the entire momentum tail", () => {
  const swipeAndMomentum: WheelSample[] = [
    { at: 0, dx: 35, dy: 2, paneWidth: 560 },
    { at: 16, dx: 50, dy: 3, paneWidth: 560 },
    { at: 32, dx: 65, dy: 2, paneWidth: 560 }, // crosses 140px -> switches once
    { at: 48, dx: 60, dy: 1, paneWidth: 560 },
    // Long momentum tail with fluctuations and > 160ms duration
    { at: 80, dx: 40, dy: 0, paneWidth: 560 },
    { at: 120, dx: 25, dy: 0, paneWidth: 560 },
    { at: 170, dx: 10, dy: 0, paneWidth: 560 },
    { at: 220, dx: 22, dy: 0, paneWidth: 560 }, // jitter spike during momentum
    { at: 280, dx: 12, dy: 0, paneWidth: 560 },
    { at: 360, dx: 6, dy: 0, paneWidth: 560 },
    { at: 460, dx: 3, dy: 0, paneWidth: 560 },
    { at: 580, dx: 2, dy: 0, paneWidth: 560 },
  ]
  const res = runSamples(swipeAndMomentum)
  assert.deepEqual(res.switches, [1])
  assert.equal(res.tile, 1)
})

test("Row 1258: a second deliberate swipe works only after gesture ends AND cooldown passes", () => {
  const first: WheelSample[] = [
    { at: 0, dx: 80, dy: 0, paneWidth: 560 },
    { at: 16, dx: 80, dy: 0, paneWidth: 560 }, // switches at t=16
  ]
  // Too soon: idle ended (240ms > 220ms) but cooldown (350ms) has not elapsed (256 - 16 = 240 < 350)
  const duringCooldown: WheelSample[] = [
    ...first,
    { at: 16 + wheelGestureIdleMs + 20, dx: 160, dy: 0, paneWidth: 560 },
  ]
  assert.deepEqual(runSamples(duringCooldown).switches, [1])

  // After both idle gap AND cooldown pass, a second deliberate swipe switches cleanly (either direction)
  const secondAt = 16 + Math.max(wheelGestureIdleMs, wheelSwitchCooldownMs) + 30
  const twoSwipes: WheelSample[] = [
    ...first,
    { at: secondAt, dx: -80, dy: 0, paneWidth: 560 },
    { at: secondAt + 16, dx: -80, dy: 0, paneWidth: 560 },
  ]
  const res = runSamples(twoSwipes, 1)
  assert.deepEqual(res.switches, [1, -1])
  assert.equal(res.tile, 1)
})

test("Row 1258: reversing direction mid-swipe cancels accumulated delta instead of firing", () => {
  const wobble: WheelSample[] = [
    { at: 0, dx: 90, dy: 0, paneWidth: 560 },
    { at: 16, dx: -90, dy: 0, paneWidth: 560 },
    { at: 32, dx: 90, dy: 0, paneWidth: 560 },
  ]
  assert.deepEqual(runSamples(wobble).switches, [])
})

test("Row 1258: content-blocked scroll locks the entire gesture so pointer drift off content never switches", () => {
  const samples: WheelSample[] = [
    { at: 0, dx: 80, dy: 0, paneWidth: 560, blockedByContent: true },
    { at: 16, dx: 80, dy: 0, paneWidth: 560, blockedByContent: true },
    // Pointer drifts outside code block mid-momentum -> still blocked until gesture ends
    { at: 32, dx: 180, dy: 0, paneWidth: 560, blockedByContent: false },
    { at: 64, dx: 120, dy: 0, paneWidth: 560, blockedByContent: false },
  ]
  const res = runSamples(samples)
  assert.deepEqual(res.switches, [])
  assert.ok(res.prevented.every(value => !value))
})

test("Row 1258: Shift + wheel switches once per gesture on a discrete wheel click", () => {
  const samples: WheelSample[] = [
    { at: 0, dx: 100, dy: 0, paneWidth: 560, shiftKey: true },
    { at: 30, dx: 100, dy: 0, paneWidth: 560, shiftKey: true }, // same gesture -> ignored
    { at: 400, dx: -100, dy: 0, paneWidth: 560, shiftKey: true }, // after idle + cooldown -> switches back
  ]
  assert.deepEqual(runSamples(samples, 1).switches, [1, -1])
})

test("Row 1258: decaying momentum never skips a pane across 500 randomized timing and jitter profiles", () => {
  let seed = 1977
  const random = () => {
    seed = (seed * 48271) % 2147483647
    return seed / 2147483647
  }
  for (let run = 0; run < 500; run += 1) {
    const direction = random() > 0.5 ? 1 : -1
    const paneWidth = 480 + Math.round(random() * 720)
    const threshold = wheelSwitchThreshold(paneWidth)
    const samples: WheelSample[] = [
      { at: 0, dx: direction * Math.ceil(threshold * 0.55), dy: 1, paneWidth },
      { at: 16, dx: direction * Math.ceil(threshold * 0.6), dy: 1, paneWidth },
    ]
    let at = 16
    let magnitude = 70
    for (let index = 0; index < 14; index += 1) {
      at += 18 + Math.round(random() * 90)
      magnitude = Math.max(1, magnitude * (0.55 + random() * 0.55))
      samples.push({ at, dx: direction * magnitude, dy: (random() - 0.5) * 4, paneWidth })
    }
    const res = runSamples(samples, 2)
    assert.deepEqual(res.switches, [direction], `run ${run} (paneWidth=${paneWidth}) must switch exactly once`)
  }
})
