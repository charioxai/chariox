// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { clampFloatingPromptPosition, computeFloatingPromptWidth, FLOATING_PROMPT_MAX_WIDTH, FLOATING_PROMPT_MIN_WIDTH } from "./floating-prompt.js"

test("row 2924: computeFloatingPromptWidth starts at minWidth for whole controls, grows horizontally with text, and caps at maxWidth", () => {
  assert.equal(computeFloatingPromptWidth({ textWidth: 0, availableWidth: 1200 }), FLOATING_PROMPT_MIN_WIDTH)
  const mid = computeFloatingPromptWidth({ textWidth: 440, availableWidth: 1200 })
  assert.ok(mid > FLOATING_PROMPT_MIN_WIDTH && mid < FLOATING_PROMPT_MAX_WIDTH, `expected mid width, got ${mid}`)
  assert.equal(computeFloatingPromptWidth({ textWidth: 900, availableWidth: 1200 }), FLOATING_PROMPT_MAX_WIDTH)
  assert.equal(computeFloatingPromptWidth({ textWidth: 900, availableWidth: 420 }), 420)
})

test("row 2924: clampFloatingPromptPosition keeps floating prompt inside all 4 corners across 1440, 1920, and 2560", () => {
  const insets = { top: 44, left: 76, right: 14, bottom: 32 }
  const size = { width: 420, height: 110 }
  for (const viewport of [{ width: 1440, height: 900 }, { width: 1920, height: 1080 }, { width: 2560, height: 1440 }]) {
    const corners = [
      { x: 0, y: 0 },
      { x: viewport.width, y: 0 },
      { x: 0, y: viewport.height },
      { x: viewport.width, y: viewport.height },
    ]
    for (const pointer of corners) {
      const pos = clampFloatingPromptPosition({ pointer, focusedWindow: null, viewport, insets, size })
      assert.ok(pos.left >= insets.left, `left ${pos.left} < ${insets.left}`)
      assert.ok(pos.left + size.width <= viewport.width - insets.right, `right overflow at ${viewport.width}`)
      assert.ok(pos.top >= insets.top, `top ${pos.top} < ${insets.top}`)
      assert.ok(pos.top + size.height <= viewport.height - insets.bottom, `bottom overflow at ${viewport.height}`)
    }
  }
})

test("row 2924: outside or unmoved pointer centers floating prompt inside focused window", () => {
  const insets = { top: 44, left: 76, right: 14, bottom: 32 }
  const size = { width: 390, height: 90 }
  const focusedWindow = { left: 200, top: 100, width: 1000, height: 700 }
  const pos = clampFloatingPromptPosition({
    pointer: null,
    focusedWindow,
    viewport: { width: 1440, height: 900 },
    insets,
    size,
  })
  assert.deepEqual(pos, { left: 505, top: 405 })
})
