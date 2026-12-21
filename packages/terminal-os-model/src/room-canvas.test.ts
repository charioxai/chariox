// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"
import { canvasGrid, visibleCanvasTiles } from "./room-canvas.js"

test("Dense agent navigation does not gain an empty scroll column from CSS rounding", () => {
  const viewport = 603
  const step = 193.667 + 5
  const visible = visibleCanvasTiles(viewport - 12 + 5, step)
  assert.equal(visible, 3)
  const scrollExtent = viewport + (4 - visible) * step
  const lastPaneEnd = 6 + 3 * step + 193.667
  assert.ok(Math.abs(scrollExtent - lastPaneEnd - 6) < .01)
})

test("fractional row sizes do not create an empty scroll row", () => {
  assert.equal(visibleCanvasTiles(623, 155.7501), 4)
})

test("genuinely partial tiles are not counted as fully visible", () => {
  assert.equal(visibleCanvasTiles(590, 198.667), 2)
  assert.equal(visibleCanvasTiles(190, 190), 1)
  assert.equal(visibleCanvasTiles(80, 190), 1)
})


test("a canvas shows two rows of minimum-width tiles for a handful of panes", () => {
  const grid = canvasGrid({ width: 900, height: 330 }, 4)
  assert.equal(grid.rows, 2)
  assert.ok(grid.columnWidth >= 185 && grid.columnWidth <= 900)
})

test("a short canvas keeps one row", () => {
  assert.equal(canvasGrid({ width: 900, height: 140 }, 2).rows, 1)
})

test("a single pane takes the canvas's width", () => {
  const grid = canvasGrid({ width: 600, height: 300 }, 1)
  assert.equal(grid.rows, 1)
  assert.equal(grid.columnWidth, 588)
})
