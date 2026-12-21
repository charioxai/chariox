// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"

import { advanceWheelGesture, nestedScrollCanConsume, type WheelAxis, type WheelGesture } from "./room-canvas-wheel.js"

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

const overflowFor = (node: TestScrollNode, axis: WheelAxis) => node[axis === "x" ? "overflowX" : "overflowY"]

test("a vertically scrollable pane interior does not block horizontal Room navigation", () => {
  const canvas = scrollNode(null, { width: 400, clientWidth: 200, overflowX: "auto" })
  const terminal = scrollNode(canvas, { height: 300, clientHeight: 100, overflowY: "auto" })
  const workPile = scrollNode(canvas, { height: 300, clientHeight: 100, overflowY: "auto" })

  assert.equal(nestedScrollCanConsume(terminal, canvas, "x", 1, overflowFor), false)
  assert.equal(nestedScrollCanConsume(workPile, canvas, "x", 1, overflowFor), false)
  assert.equal(nestedScrollCanConsume(terminal, canvas, "y", 1, overflowFor), true)
})

test("an inner horizontal scroller consumes until its edge, then yields to the Room", () => {
  const canvas = scrollNode(null, { width: 400, clientWidth: 200, overflowX: "auto" })
  const inner = scrollNode(canvas, { width: 300, clientWidth: 100, overflowX: "auto" })
  const content = scrollNode(inner)

  assert.equal(nestedScrollCanConsume(content, canvas, "x", 1, overflowFor), true)
  inner.scrollLeft = 200
  assert.equal(nestedScrollCanConsume(content, canvas, "x", 1, overflowFor), false)
  assert.equal(nestedScrollCanConsume(content, canvas, "x", -1, overflowFor), true)
  inner.scrollLeft = 0
  assert.equal(nestedScrollCanConsume(content, canvas, "x", -1, overflowFor), false)
})

test("the nearest horizontal scroller hands off at its edge", () => {
  const canvas = scrollNode(null, { width: 400, clientWidth: 200, overflowX: "auto" })
  const outer = scrollNode(canvas, { width: 300, clientWidth: 100, overflowX: "auto" })
  const inner = scrollNode(outer, { left: 200, width: 300, clientWidth: 100, overflowX: "auto" })

  assert.equal(nestedScrollCanConsume(inner, canvas, "x", 1, overflowFor), false)
})

function navigate(events: (readonly [number, number])[], start = 0) {
  let gesture: WheelGesture | null = null
  let tile = start
  events.forEach(([at, delta]) => {
    const next = advanceWheelGesture(gesture, {
      at,
      magnitude: Math.abs(delta),
      axis: "x",
      direction: Math.sign(delta),
    })
    gesture = next.gesture
    if (next.navigate) tile = Math.max(0, Math.min(2, tile + Math.sign(delta)))
  })
  return tile
}

test("decaying momentum advances only one tile", () => {
  assert.equal(navigate([[0, 60], [50, 40], [100, 25], [150, 15], [200, 8]]), 1)
})

test("a new strong swipe works before old momentum fully stops", () => {
  assert.equal(navigate([[0, 60], [50, 4], [100, 4], [150, 4], [200, 4], [225, 80]]), 2)
})

test("initial acceleration remains one gesture", () => {
  assert.equal(navigate([[0, 4], [50, 12], [100, 30], [180, 35]]), 1)
})

test("a new reverse swipe works during decaying momentum", () => {
  assert.equal(navigate([[0, 60], [50, 4], [100, 4], [150, 4], [200, 4], [225, -80]]), 0)
})

test("the final tile is not a dead end", () => {
  assert.equal(navigate([[0, 60], [50, 4], [100, 4], [150, 4], [200, 4], [225, -80]], 2), 1)
})

test("a gesture after an idle gap always advances", () => {
  assert.equal(navigate([[0, 60], [130, 60]]), 2)
})

test("decaying momentum never skips a tile across 500 timing profiles", () => {
  let seed = 1977
  const random = () => {
    seed = (seed * 48271) % 2147483647
    return seed / 2147483647
  }
  for (let run = 0; run < 500; run += 1) {
    const events: [number, number][] = [[0, 80]]
    let at = 0
    let magnitude = 80
    for (let index = 0; index < 9; index += 1) {
      at += 20 + Math.round(random() * 40)
      magnitude *= .52 + random() * .38
      events.push([at, magnitude])
    }
    assert.equal(navigate(events), 1)
  }
})

test("a deliberate restart works across 500 momentum timings", () => {
  let seed = 811
  const random = () => {
    seed = (seed * 48271) % 2147483647
    return seed / 2147483647
  }
  for (let run = 0; run < 500; run += 1) {
    const direction = random() > .5 ? 1 : -1
    const start = direction > 0 ? 0 : 2
    const expected = direction > 0 ? 2 : 0
    const restartAt = 170 + Math.round(random() * 80)
    const events: [number, number][] = [[0, 60 * direction], [50, 4 * direction], [100, 4 * direction], [150, 4 * direction], [restartAt, (24 + random() * 76) * direction]]
    assert.equal(navigate(events, start), expected)
  }
})

test("a strong gesture on the other axis is not blocked by old momentum", () => {
  let gesture: WheelGesture | null = null
  const position = { x: 0, y: 0 }
  const events: [number, WheelAxis, number][] = [
    [0, "x", 60],
    [50, "x", 4],
    [100, "x", 4],
    [150, "x", 4],
    [200, "x", 4],
    [225, "y", 80],
  ]
  events.forEach(([at, axis, delta]) => {
    const next = advanceWheelGesture(gesture, {
      at,
      magnitude: Math.abs(delta),
      axis,
      direction: Math.sign(delta),
    })
    gesture = next.gesture
    if (next.navigate) position[axis] += Math.sign(delta)
  })
  assert.deepEqual(position, { x: 1, y: 1 })
})
