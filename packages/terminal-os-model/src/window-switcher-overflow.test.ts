// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { observeWindowSwitcherOverflow } from "./window-switcher-overflow.js"

test("a compressed row stays visible and returns when its minimum width fits again", () => {
  const area = { clientWidth: 200 }
  const strip = { scrollWidth: 200 }
  const states: boolean[] = []
  let resized: () => void = () => {}
  const stop = observeWindowSwitcherOverflow({
    area,
    strip,
    onChange: (collapsed) => states.push(collapsed),
    observeResize: (callback) => {
      resized = callback
      return () => {}
    },
    observeContent: () => () => {},
    requestFrame: (callback) => callback(),
  })

  // The browser shrinks the chips until the row reaches its minimum width.
  area.clientWidth = strip.scrollWidth = 100
  resized()
  assert.deepEqual(states, [false])

  area.clientWidth = 90
  resized()
  assert.deepEqual(states, [false, true])

  area.clientWidth = strip.scrollWidth = 110
  resized()
  stop()
  assert.deepEqual(states, [false, true, false])
})

test("adding a window collapses a switcher that no longer fits", () => {
  const area = { clientWidth: 100 }
  const strip = { scrollWidth: 80 }
  const states: boolean[] = []
  let contentChanged: () => void = () => {}
  const stop = observeWindowSwitcherOverflow({
    area,
    strip,
    onChange: (collapsed) => states.push(collapsed),
    // The observer's first notice measures the strip as it is when observing starts.
    observeResize: (callback) => {
      callback()
      return () => {}
    },
    observeContent: (callback) => {
      contentChanged = callback
      return () => {}
    },
    requestFrame: (callback) => callback(),
  })

  strip.scrollWidth = 120
  contentChanged()
  stop()

  assert.deepEqual(states, [false, true])
})

test("LOAF-LAYOUT the strip is measured by its resize observer's first notice; only a page without one asks for a frame", () => {
  const frames: (() => void)[] = []
  const options = { area: { clientWidth: 100 }, strip: { scrollWidth: 80 }, onChange: () => {}, observeContent: () => () => {}, requestFrame: (callback: () => void) => { frames.push(callback) } }
  observeWindowSwitcherOverflow({ ...options, observeResize: () => () => {} })()
  assert.equal(frames.length, 0, "the observer's first notice comes after the browser has laid the strip out")
  observeWindowSwitcherOverflow({ ...options, observeResize: () => undefined })()
  assert.equal(frames.length, 1)
})
