// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"
import { arrangementGlyph } from "./arrangement-glyph.js"

test("stacked and side-by-side symbols describe different axes", () => {
  assert.deepEqual(arrangementGlyph(2, 0, "stacked"), { kind: "grid", columns: [2] })
  assert.deepEqual(arrangementGlyph(1, 1), { kind: "grid", columns: [1, 1] })
})

test("custom symbol is independent of the edited grid dimensions", () => {
  assert.deepEqual(arrangementGlyph(1, 1, "custom"), arrangementGlyph(4, 3, "custom"))
  assert.notDeepEqual(arrangementGlyph(2, 2), arrangementGlyph(2, 2, "custom"))
})

test("single view and freeform desk retain distinct symbols", () => {
  assert.deepEqual(arrangementGlyph(1, 0, "single"), { kind: "grid", columns: [1] })
  assert.deepEqual(arrangementGlyph(0, 0, "freeform"), { kind: "freeform" })
})
