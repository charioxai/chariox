// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"
import { resizeFloatingWindow } from "./responsive-layout.js"

test("a focused compact window keeps its displayed size when the desk becomes wide", () => {
  const compactViewport = { width: 680, height: 658 }
  const wideViewport = { width: 714, height: 662 }
  const initial = { x: 8, y: 8, w: 310, h: 412 }
  const compact = resizeFloatingWindow(initial, null, compactViewport, {
    compact: true,
    wasCompact: false,
    focused: true,
  })
  const wide = resizeFloatingWindow(compact, compactViewport, wideViewport, {
    compact: false,
    wasCompact: true,
    focused: true,
  })

  assert.equal(compact.w, 668)
  assert.ok(wide.w >= compact.w)
  assert.equal(Math.round(wide.w), 698)
})

test("hidden windows retain their saved bounds while the compact window is focused", () => {
  const viewport = { width: 680, height: 658 }
  const bounds = { x: 48, y: 32, w: 420, h: 300 }
  assert.deepEqual(resizeFloatingWindow(bounds, null, viewport, {
    compact: true,
    wasCompact: false,
    focused: false,
  }), bounds)
})
