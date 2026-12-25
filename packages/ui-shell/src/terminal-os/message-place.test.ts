// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A message covers nothing a person can press, as long as there is room for it anywhere.
import assert from "node:assert/strict"
import test from "node:test"
import { freePlace, type Box } from "./message-place.js"

const area: Box = { left: 0, top: 0, right: 1000, bottom: 700 }
const covers = (at: { left: number; top: number }, box: Box) => at.left < box.right && box.left < at.left + 400 && at.top < box.bottom && box.top < at.top + 44

test("a message lies at the top in the middle when nothing is there", () => {
  assert.deepEqual(freePlace(area, 400, 44, []), { left: 300, top: 8 })
})

test("a message goes beside, then below the buttons it would cover", () => {
  const middle: Box = { left: 450, top: 0, right: 550, bottom: 40 }, bar: Box = { left: 0, top: 0, right: 1000, bottom: 90 }
  const beside = freePlace(area, 400, 44, [middle]), below = freePlace(area, 400, 44, [bar])
  assert.equal(beside.top, 8); assert.ok(!covers(beside, middle))
  assert.equal(below.left, 300); assert.ok(!covers(below, bar))
})

test("without any free place a message covers as little as it can and stays on the screen", () => {
  const rows = Array.from({ length: 35 }, (_, row): Box => ({ left: 0, top: row * 20, right: 1000, bottom: row * 20 + 18 }))
  const at = freePlace(area, 400, 44, rows)
  assert.ok(at.left >= 0 && at.left + 400 <= 1000 && at.top >= 0 && at.top + 44 <= 700)
  assert.ok(rows.filter(box => covers(at, box)).length <= 3)
})
