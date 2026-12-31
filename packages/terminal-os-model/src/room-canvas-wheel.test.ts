// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"

import {
  advanceWheelGesture,
  hasNestedHorizontalScroller,
  wheelGestureIdleMs,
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

test("Row 1258 + 3289: same-gesture continuation is ignored, while a second deliberate swipe after a gap switches cleanly", () => {
  const first: WheelSample[] = [
    { at: 0, dx: 80, dy: 0, paneWidth: 560 },
    { at: 16, dx: 80, dy: 0, paneWidth: 560 }, // switches at t=16
  ]
  // Immediate same-gesture continuation (no gap, no fall, same direction) must NOT switch a second time.
  const sameGestureContinuation: WheelSample[] = [
    ...first,
    { at: 32, dx: 80, dy: 0, paneWidth: 560 },
    { at: 48, dx: 60, dy: 0, paneWidth: 560 },
  ]
  assert.deepEqual(runSamples(sameGestureContinuation).switches, [1])

  // After the idle gap passes, a second deliberate swipe switches cleanly (either direction).
  const secondAt = 16 + wheelGestureIdleMs + 20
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

/**
 * Synthetic macOS-modeled horizontal trackpad swipe + exponential inertial run-out.
 * Built from documented 60/120 Hz macOS wheel inertia behaviour (no raw Row 1258 recording remains on disk).
 */
function macSwipeWithRunout(
  startAt: number,
  direction: -1 | 1,
  options: { readonly paneWidth?: number; readonly activeDeltas?: readonly number[]; readonly tailStart?: number; readonly tailDecay?: number; readonly tailDurationMs?: number; readonly frameMs?: number } = {},
): WheelSample[] {
  const paneWidth = options.paneWidth ?? 560
  const frameMs = options.frameMs ?? 16
  const activeDeltas = options.activeDeltas ?? [26, 48, 66, 58]
  const tailDecay = options.tailDecay ?? 0.84
  const tailDurationMs = options.tailDurationMs ?? 1400
  const samples: WheelSample[] = []
  let at = startAt
  for (const mag of activeDeltas) {
    samples.push({ at, dx: direction * mag, dy: 1, paneWidth })
    at += frameMs
  }
  let mag = options.tailStart ?? (activeDeltas[activeDeltas.length - 1]! * 0.78)
  const endAt = startAt + tailDurationMs
  let step = 0
  while (at <= endAt && mag >= 1) {
    samples.push({ at, dx: direction * Math.round(mag), dy: 0, paneWidth })
    step += 1
    // Real macOS inertia stretches tick intervals from 16 ms to 60–95 ms near the end of the tail.
    const dt = mag > 8 ? frameMs : mag > 3 ? 32 : Math.min(90, 40 + step * 3)
    at += dt
    mag *= tailDecay
  }
  return samples
}

/** Merge a second swipe starting at `nextStartAt` by truncating the previous swipe's run-out at `nextStartAt`. */
function spliceSwipes(swipes: ReadonlyArray<{ readonly startAt: number; readonly samples: readonly WheelSample[] }>): WheelSample[] {
  const out: WheelSample[] = []
  for (let i = 0; i < swipes.length; i += 1) {
    const nextStart = swipes[i + 1]?.startAt ?? Infinity
    for (const sample of swipes[i]!.samples) {
      if (sample.at < nextStart) out.push(sample)
    }
  }
  return out
}

test("Row 3289: a single fast or slow Mac-modeled swipe with a 1.5s run-out switches strictly once", () => {
  const fastRight = macSwipeWithRunout(0, 1, { activeDeltas: [42, 74, 92, 80], tailStart: 64, tailDecay: 0.86, tailDurationMs: 1500 })
  assert.deepEqual(runSamples(fastRight, 0, 12).switches, [1])

  const fastLeft = macSwipeWithRunout(0, -1, { activeDeltas: [40, 70, 88, 76], tailStart: 60, tailDecay: 0.86, tailDurationMs: 1500 })
  assert.deepEqual(runSamples(fastLeft, 5, 12).switches, [-1])

  // Slow deliberate swipe (~15 px per 16 ms frame) + decaying tail -> switches once.
  const slowRight = macSwipeWithRunout(0, 1, {
    activeDeltas: [14, 15, 16, 16, 16, 16, 16, 16, 16, 15],
    tailStart: 12,
    tailDecay: 0.78,
    tailDurationMs: 900,
  })
  assert.deepEqual(runSamples(slowRight, 0, 12).switches, [1])
})

test("Row 3289: 2, 3, and 10 quick consecutive swipes during ongoing Mac run-out switch every pane in both directions", () => {
  for (const direction of [1, -1] as const) {
    const start = direction === 1 ? 0 : 12
    for (const count of [2, 3, 10]) {
      const planned = Array.from({ length: count }, (_, index) => {
        const startAt = index * 220
        return {
          startAt,
          samples: macSwipeWithRunout(startAt, direction, { activeDeltas: [28, 48, 62, 54], tailStart: 40, tailDecay: 0.76, tailDurationMs: 1400 }),
        }
      })
      const res = runSamples(spliceSwipes(planned), start, 12)
      assert.equal(res.switches.length, count, `${count} quick swipes (dir=${direction}) must switch ${count} panes, got ${res.switches.length}`)
      assert.ok(res.switches.every(step => step === direction))
      assert.equal(res.tile, start + direction * count)
    }
  }
})

test("Row 3289: quick consecutive slow swipes during slow run-out each switch one pane", () => {
  const planned = [0, 340, 680].map(startAt => ({
    startAt,
    samples: macSwipeWithRunout(startAt, 1, {
      activeDeltas: [14, 16, 16, 16, 16, 16, 16, 16, 16, 14],
      tailStart: 10,
      tailDecay: 0.65,
      tailDurationMs: 700,
    }),
  }))
  const res = runSamples(spliceSwipes(planned), 0, 5)
  assert.deepEqual(res.switches, [1, 1, 1])
  assert.equal(res.tile, 3)
})

test("Row 3289: immediate back-and-forth reversals during run-out switch without waiting, while a 2px lift bounce is ignored", () => {
  // Forward swipe switches at t=32, then 48ms later (mid-run-out) user immediately swipes back, then forward, then back.
  const backAndForth = spliceSwipes([
    { startAt: 0, samples: macSwipeWithRunout(0, 1, { activeDeltas: [45, 60, 55] }) },
    { startAt: 96, samples: macSwipeWithRunout(96, -1, { activeDeltas: [45, 60, 55] }) },
    { startAt: 200, samples: macSwipeWithRunout(200, 1, { activeDeltas: [45, 60, 55] }) },
    { startAt: 310, samples: macSwipeWithRunout(310, -1, { activeDeltas: [45, 60, 55] }) },
  ])
  const res = runSamples(backAndForth, 1, 5)
  assert.deepEqual(res.switches, [1, -1, 1, -1])
  assert.equal(res.tile, 1)

  // A tiny 2px opposite bounce during run-out must NOT reopen into a second forward switch.
  const tinyBounce: WheelSample[] = [
    { at: 0, dx: 55, dy: 0, paneWidth: 560 },
    { at: 16, dx: 65, dy: 0, paneWidth: 560 },
    { at: 32, dx: 40, dy: 0, paneWidth: 560 }, // switches +1
    { at: 48, dx: -2, dy: 0, paneWidth: 560 }, // 2px finger-lift bounce
    { at: 64, dx: 30, dy: 0, paneWidth: 560 },
    { at: 80, dx: 20, dy: 0, paneWidth: 560 },
  ]
  assert.deepEqual(runSamples(tinyBounce, 1, 5).switches, [1])
})

test("Row 3289: a second swipe after a 60–400ms quiet gap (60 Hz and 120 Hz, light and strong) switches immediately with no rest-time wait", () => {
  for (const hz of [60, 120] as const) {
    const dt = 1000 / hz
    const make = (startAt: number, dir: -1 | 1, speeds: readonly [number, number][]): WheelSample[] => {
      const out: WheelSample[] = []
      let at = startAt
      for (const [durMs, v] of speeds) {
        const steps = Math.max(1, Math.round(durMs / dt))
        for (let i = 0; i < steps; i += 1) {
          out.push({ at, dx: dir * v * dt, dy: 0, paneWidth: 560 })
          at += dt
        }
      }
      return out
    }
    const strong: readonly [number, number][] = [[16, 1.8], [32, 3.4], [32, 3.8], [16, 3.0]]
    const light: readonly [number, number][] = [[32, 0.9], [96, 1.15], [64, 1.0]]
    for (const gapMs of [60, 130, 180, 250, 400]) {
      for (const [label, secondProfile] of [["light", light], ["strong", strong]] as const) {
        const s1 = make(0, 1, strong)
        const end1 = s1[s1.length - 1]!.at
        const s2Same = make(end1 + gapMs, 1, secondProfile)
        assert.deepEqual(runSamples([...s1, ...s2Same], 0, 5).switches, [1, 1], `${hz}Hz ${label} same after ${gapMs}ms gap`)
        const s2Opp = make(end1 + gapMs, -1, secondProfile)
        assert.deepEqual(runSamples([...s1, ...s2Opp], 1, 5).switches, [1, -1], `${hz}Hz ${label} opposite after ${gapMs}ms gap`)
      }
    }
  }
})

test("Row 3289: short fast flick and 120 Hz light second swipes into ongoing run-out switch cleanly", () => {
  for (const hz of [60, 120] as const) {
    const dt = 1000 / hz
    const swipe = (startAt: number, segs: readonly [number, number][], tailTau: number): WheelSample[] => {
      const out: WheelSample[] = []
      let at = startAt
      let lastV = 0
      for (const [durMs, v] of segs) {
        const steps = Math.max(1, Math.round(durMs / dt))
        for (let i = 0; i < steps; i += 1) { out.push({ at, dx: v * dt, dy: 0, paneWidth: 560 }); at += dt; lastV = v }
      }
      const tailStart = at
      const v0 = lastV * 0.88
      while (at - tailStart <= 900) {
        const v = v0 * Math.exp(-(at - tailStart) / tailTau)
        if (v * dt < 0.5) break
        out.push({ at, dx: v * dt, dy: 0, paneWidth: 560 })
        at += dt
      }
      return out
    }
    const lightSegs: readonly [number, number][] = [[32, 0.9], [96, 1.15], [64, 1.0]]
    const flickSegs: readonly [number, number][] = [[16, 2.7], [16, 4.2], [16, 2.1], [16, 1.2]]
    const s1 = swipe(0, lightSegs, 210)
    const lightIntoRunout = [...s1.filter(s => s.at < 340), ...swipe(340, lightSegs, 210)]
    assert.deepEqual(runSamples(lightIntoRunout, 0, 5).switches, [1, 1], `${hz}Hz light 2nd swipe into light run-out`)
    const flickIntoRunout = [...s1.filter(s => s.at < 340), ...swipe(340, flickSegs, 210)]
    assert.deepEqual(runSamples(flickIntoRunout, 0, 5).switches, [1, 1], `${hz}Hz short fast flick into run-out`)
  }
})

test("Row 3289: ordinary mouse wheel (vertical stays native; Shift+wheel rapid clicks step once per click)", () => {
  // Ordinary vertical mouse wheel (deltaY = 120) never switches and never calls preventDefault, even right after a horizontal switch.
  const switchThenVertical: WheelSample[] = [
    { at: 0, dx: 80, dy: 0, paneWidth: 560 },
    { at: 16, dx: 80, dy: 0, paneWidth: 560 }, // switches +1
    { at: 48, dx: 0, dy: 120, paneWidth: 560 },
    { at: 96, dx: 0, dy: 120, paneWidth: 560 },
    { at: 144, dx: 0, dy: -120, paneWidth: 560 },
  ]
  const verticalRes = runSamples(switchThenVertical, 0, 5)
  assert.deepEqual(verticalRes.switches, [1])
  assert.deepEqual(verticalRes.prevented.slice(2), [false, false, false])

  // Ordinary mouse wheel with Shift held: 30ms bounce is ignored, while rapid 55-180ms clicks each step once.
  const shiftBounce: WheelSample[] = [
    { at: 0, dx: 120, dy: 0, paneWidth: 560, shiftKey: true },
    { at: 30, dx: 120, dy: 0, paneWidth: 560, shiftKey: true },
  ]
  assert.deepEqual(runSamples(shiftBounce, 0, 5).switches, [1])

  for (const gap of [55, 70, 90, 110, 119, 150, 400]) {
    const pair: WheelSample[] = [
      { at: 0, dx: 100, dy: 0, paneWidth: 560, shiftKey: true },
      { at: gap, dx: 100, dy: 0, paneWidth: 560, shiftKey: true },
    ]
    assert.deepEqual(runSamples(pair, 0, 5).switches, [1, 1], `Shift+wheel +${gap}ms must switch twice`)
  }

  const shiftClicks: WheelSample[] = [
    { at: 0, dx: 120, dy: 0, paneWidth: 560, shiftKey: true },
    { at: 90, dx: 120, dy: 0, paneWidth: 560, shiftKey: true },
    { at: 180, dx: 120, dy: 0, paneWidth: 560, shiftKey: true },
    { at: 240, dx: -120, dy: 0, paneWidth: 560, shiftKey: true },
  ]
  assert.deepEqual(runSamples(shiftClicks, 0, 5).switches, [1, 1, 1, -1])
})

test("Row 3289: crisp flicks peaking on frame 0 or 1, cross-strength, and 2-frame flicks after 40-600ms pauses switch cleanly", () => {
  const crispShapes: Array<{ readonly name: string; readonly frameMs: number; readonly active: readonly number[] }> = [
    { name: "f0 [70,60,50,35] 60Hz", frameMs: 16, active: [70, 60, 50, 35] },
    { name: "f1 [45,65,55,40] 60Hz", frameMs: 16, active: [45, 65, 55, 40] },
    { name: "f1 [55,65,50,35] 60Hz", frameMs: 16, active: [55, 65, 50, 35] },
    { name: "120Hz [28,44,48,42,34,24]", frameMs: 8, active: [28, 44, 48, 42, 34, 24] },
  ]
  for (const shape of crispShapes) {
    for (const pause of [40, 60, 100, 200, 350, 400, 600]) {
      const s1: WheelSample[] = shape.active.map((dx, i) => ({ at: i * shape.frameMs, dx, dy: 1, paneWidth: 560 }))
      const lastAt = s1[s1.length - 1]!.at
      const s2: WheelSample[] = shape.active.map((dx, i) => ({ at: lastAt + pause + i * shape.frameMs, dx, dy: 1, paneWidth: 560 }))
      assert.deepEqual(runSamples([...s1, ...s2], 0, 5).switches, [1, 1], `${shape.name} same +${pause}ms`)
    }
  }

  // Strong -> light, light -> light (no tail), and 2-frame [75, 75] flicks after 60-350ms pauses.
  const light60 = [18, 22, 24, 24, 24, 24, 22, 18]
  const strong60 = [38, 62, 74, 62]
  for (const pause of [60, 100, 200, 350]) {
    for (const [label, a1, a2] of [
      ["strong->light", strong60, light60],
      ["light->light", light60, light60],
      ["2-frame [75,75]", [75, 75], [75, 75]],
    ] as const) {
      const s1: WheelSample[] = a1.map((dx, i) => ({ at: i * 16, dx, dy: 1, paneWidth: 560 }))
      const lastAt = s1[s1.length - 1]!.at
      const s2: WheelSample[] = a2.map((dx, i) => ({ at: lastAt + pause + i * 16, dx, dy: 1, paneWidth: 560 }))
      assert.deepEqual(runSamples([...s1, ...s2], 0, 5).switches, [1, 1], `${label} +${pause}ms`)
    }
  }
})

test("Row 3289: one continuous steady drag without falling speed never double-switches", () => {
  const steadyDrag: WheelSample[] = Array.from({ length: 25 }, (_, i) => ({
    at: i * 16,
    dx: 22,
    dy: 0,
    paneWidth: 560,
  }))
  assert.deepEqual(runSamples(steadyDrag, 0, 5).switches, [1])
})

test("Row 3289: a 150–350ms stall or late-delivered bundle mid-run-out never makes a second step (60 Hz and 120 Hz)", () => {
  for (const stallMs of [150, 250, 350]) {
    const stalledRunout: WheelSample[] = [
      { at: 0, dx: 45, dy: 1, paneWidth: 560 },
      { at: 16, dx: 60, dy: 1, paneWidth: 560 },
      { at: 32, dx: 65, dy: 1, paneWidth: 560 }, // switches +1
      // Gaps >= wheelGestureIdleMs (220ms) carry the outer frame-clock `stalled` flag; 150ms passes even without it.
      { at: 32 + stallMs, dx: 46, dy: 0, paneWidth: 560, stalled: stallMs >= wheelGestureIdleMs },
      { at: 48 + stallMs, dx: 38, dy: 0, paneWidth: 560 },
      { at: 64 + stallMs, dx: 30, dy: 0, paneWidth: 560 },
      { at: 80 + stallMs, dx: 24, dy: 0, paneWidth: 560 },
      { at: 96 + stallMs, dx: 18, dy: 0, paneWidth: 560 },
      { at: 112 + stallMs, dx: 12, dy: 0, paneWidth: 560 },
    ]
    assert.deepEqual(runSamples(stalledRunout, 0, 5).switches, [1], `${stallMs}ms stall must not double-switch`)
  }

  // 200ms stall with late-bundled 8ms delivery of decaying tail events.
  const lateBundle: WheelSample[] = [
    { at: 0, dx: 50, dy: 0, paneWidth: 560 },
    { at: 16, dx: 65, dy: 0, paneWidth: 560 },
    { at: 32, dx: 55, dy: 0, paneWidth: 560 }, // switches +1
    { at: 232, dx: 38, dy: 0, paneWidth: 560 },
    { at: 240, dx: 32, dy: 0, paneWidth: 560 },
    { at: 248, dx: 26, dy: 0, paneWidth: 560 },
    { at: 256, dx: 22, dy: 0, paneWidth: 560 },
    { at: 272, dx: 18, dy: 0, paneWidth: 560 },
    { at: 288, dx: 14, dy: 0, paneWidth: 560 },
  ]
  assert.deepEqual(runSamples(lateBundle, 0, 5).switches, [1])
})

test("Row 3289: 8ms pairs, single tiny quantized tick, zero-delta finger-up, gentle slow-drag ripple, and >= 4px bounce never double-switch", () => {
  // 1) One tiny quantized tick mid-tail followed by normal decaying run-out (including 8ms pairs).
  const oneTinyTickAnd8msPairs: WheelSample[] = [
    { at: 0, dx: 45, dy: 0, paneWidth: 560 },
    { at: 16, dx: 60, dy: 0, paneWidth: 560 },
    { at: 32, dx: 55, dy: 0, paneWidth: 560 }, // switches +1
    { at: 48, dx: 42, dy: 0, paneWidth: 560 },
    { at: 64, dx: 32, dy: 0, paneWidth: 560 },
    { at: 80, dx: 2, dy: 0, paneWidth: 560 },  // one tiny quantized tick
    { at: 120, dx: 26, dy: 0, paneWidth: 560 },
    { at: 128, dx: 24, dy: 0, paneWidth: 560 }, // 8ms pair
    { at: 136, dx: 22, dy: 0, paneWidth: 560 }, // 8ms pair
    { at: 152, dx: 20, dy: 0, paneWidth: 560 },
    { at: 168, dx: 18, dy: 0, paneWidth: 560 },
    { at: 184, dx: 16, dy: 0, paneWidth: 560 },
    { at: 200, dx: 14, dy: 0, paneWidth: 560 },
    { at: 216, dx: 12, dy: 0, paneWidth: 560 },
  ]
  assert.deepEqual(runSamples(oneTinyTickAnd8msPairs, 0, 5).switches, [1])

  // 2) Zero-delta finger-up sentinel (Windows precision touchpad) before decaying momentum never double-switches.
  const zeroSentinel: WheelSample[] = [
    { at: 0, dx: 80, dy: 0, paneWidth: 560 },
    { at: 16, dx: 120, dy: 0, paneWidth: 560 }, // switches +1
    { at: 32, dx: 90, dy: 0, paneWidth: 560 },
    { at: 48, dx: 0, dy: 0, paneWidth: 560 },   // finger-up sentinel
    { at: 64, dx: 76, dy: 0, paneWidth: 560 },
    { at: 80, dx: 68, dy: 0, paneWidth: 560 },
    { at: 96, dx: 60, dy: 0, paneWidth: 560 },
    { at: 112, dx: 52, dy: 0, paneWidth: 560 },
  ]
  assert.deepEqual(runSamples(zeroSentinel, 0, 5).switches, [1])

  // 3) Single continuous slow drag with natural +-10% speed ripples never double-switches.
  const slowDragDeltas = [
    18, 20, 22, 22, 22, 22, 22, // crosses 140 -> switches +1
    21, 19, 20, 21, 19, 18, 19, 17, 16, 17, 15, 14, 12, 10, 8, 6, 4,
  ]
  const slowDrag: WheelSample[] = slowDragDeltas.map((dx, i) => ({
    at: i * 16,
    dx,
    dy: 0,
    paneWidth: 560,
  }))
  assert.deepEqual(runSamples(slowDrag, 0, 5).switches, [1])

  // 4) Small opposite bounce (4..12px) during lift followed by continuing forward run-out must NOT switch a second time.
  for (const bounce of [-4, -8, -12]) {
    const bounceThenForward: WheelSample[] = [
      { at: 0, dx: 50, dy: 0, paneWidth: 560 },
      { at: 16, dx: 60, dy: 0, paneWidth: 560 },
      { at: 32, dx: 50, dy: 0, paneWidth: 560 }, // switches +1
      { at: 48, dx: bounce, dy: 0, paneWidth: 560 }, // small opposite bounce
      { at: 64, dx: 45, dy: 0, paneWidth: 560 },
      { at: 80, dx: 40, dy: 0, paneWidth: 560 },
      { at: 96, dx: 35, dy: 0, paneWidth: 560 },
      { at: 112, dx: 30, dy: 0, paneWidth: 560 },
    ]
    assert.deepEqual(runSamples(bounceThenForward, 0, 5).switches, [1], `bounce ${bounce}px must not reopen forward run-out`)
  }
})

test("Row 3289: real-browser frame-interval jitter (+-6ms) during a second swipe after a 65ms gap still switches", () => {
  const jitteredSecondSwipe: WheelSample[] = [
    { at: 0, dx: 42, dy: 1, paneWidth: 712 },
    { at: 18, dx: 62, dy: 1, paneWidth: 712 },
    { at: 35, dx: 72, dy: 1, paneWidth: 712 },
    { at: 55, dx: 60, dy: 1, paneWidth: 712 }, // switches +1 (threshold 178)
    { at: 74, dx: 36, dy: 0, paneWidth: 712 },
    { at: 95, dx: 20, dy: 0, paneWidth: 712 },
    { at: 118, dx: 10, dy: 0, paneWidth: 712 },
    { at: 158, dx: 5, dy: 0, paneWidth: 712 },
    { at: 224, dx: 3, dy: 0, paneWidth: 712 },
    // 66ms quiet gap, then second swipe with real browser frame-interval jitter (18ms -> 24ms) while dx grows 42 -> 62 -> 72.
    { at: 290, dx: 42, dy: 1, paneWidth: 712 },
    { at: 308, dx: 62, dy: 1, paneWidth: 712 },
    { at: 332, dx: 72, dy: 1, paneWidth: 712 },
    { at: 354, dx: 60, dy: 1, paneWidth: 712 },
    { at: 374, dx: 36, dy: 0, paneWidth: 712 },
    { at: 394, dx: 20, dy: 0, paneWidth: 712 },
  ]
  assert.deepEqual(runSamples(jitteredSecondSwipe, 0, 5).switches, [1, 1])
})

test("Row 3289: consecutive swipes under loaded 20-26 FPS (38-50ms) and mixed frame intervals switch cleanly while single hard 25 FPS run-out stays at 1 pane", () => {
  const swipeDeltas = [52, 68, 72, 64, 48, 28, 18, 12, 8, 5, 4, 3, 2, 2, 2, 2]

  // 1) Consecutive same-direction swipes at 38, 40, 45, and 50 ms cadence (20-26 FPS) must switch 3 times.
  for (const frameDt of [38, 40, 45, 50]) {
    const samples: WheelSample[] = []
    let at = 0
    for (let rep = 0; rep < 3; rep += 1) {
      for (const dx of swipeDeltas) {
        samples.push({ at, dx, dy: 0, paneWidth: 560 })
        at += frameDt
      }
    }
    assert.deepEqual(runSamples(samples, 0, 5).switches, [1, 1, 1], `3x swipe at ${frameDt}ms must switch 3 times`)
  }

  // 2) Mixed loaded-machine frame intervals (20 permutations): 1 swipe always = 1, 2 swipes always = 2.
  const baseMix = [17, 42, 17, 60, 33, 24, 48, 16, 39, 52]
  let mixSeed = 3289
  const mixRand = () => { mixSeed = (mixSeed * 48271) % 2147483647; return mixSeed / 2147483647 }
  for (let order = 0; order < 20; order += 1) {
    const pattern = [...baseMix]
    for (let i = pattern.length - 1; i > 0; i -= 1) {
      const j = Math.floor(mixRand() * (i + 1))
      ;[pattern[i], pattern[j]] = [pattern[j]!, pattern[i]!]
    }
    let at1 = 0
    const single = swipeDeltas.map((dx, i) => {
      const s: WheelSample = { at: at1, dx, dy: 0, paneWidth: 560 }
      at1 += pattern[i % pattern.length]!
      return s
    })
    assert.deepEqual(runSamples(single, 0, 5).switches, [1], `mixed-frame single #${order + 1} must switch once`)

    let at2 = 0
    const pair = [...swipeDeltas, ...swipeDeltas].map((dx, i) => {
      const s: WheelSample = { at: at2, dx, dy: 0, paneWidth: 560 }
      at2 += pattern[i % pattern.length]!
      return s
    })
    assert.deepEqual(runSamples(pair, 0, 5).switches, [1, 1], `mixed-frame 2x #${order + 1} must switch twice`)
  }

  // 3) Single hard swipe at 25 FPS (40ms) with long decaying run-out must never move a second pane.
  for (const active of [[70, 90, 85, 70], [120, 160, 140, 110], [200, 320, 280, 220]]) {
    const samples: WheelSample[] = []
    let at = 0
    for (const dx of active) { samples.push({ at, dx, dy: 1, paneWidth: 560 }); at += 40 }
    let mag = active[active.length - 1]! * 0.8
    while (at <= 1800 && mag >= 1) {
      samples.push({ at, dx: Math.round(mag), dy: 0, paneWidth: 560 })
      at += 40
      mag *= 0.78
    }
    assert.deepEqual(runSamples(samples, 0, 5).switches, [1], `hard 25fps swipe ${active.join(",")} must switch strictly once`)
  }
})
