// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"
import {
  assignWindowToSlot,
  makeArrangementDraft,
  removeWindowFromSlots,
  resizeCustomArrangement,
  selectArrangement,
} from "./desk-arrangement.js"

test("supports both asymmetric three-window presets", () => {
  const empty = makeArrangementDraft(null, ["a", "b", "c"])
  assert.deepEqual(selectArrangement(empty, "1-2", ["a", "b", "c"]), {
    preset: "1-2", left: 1, right: 2, slots: ["a", "b", "c"], freeform: null,
  })
  assert.deepEqual(selectArrangement(empty, "2-1", ["a", "b", "c"]), {
    preset: "2-1", left: 2, right: 1, slots: ["a", "b", "c"], freeform: null,
  })
})

test("custom grid supports four rows on each side", () => {
  let draft = selectArrangement(makeArrangementDraft(null, []), "custom", [])
  draft = resizeCustomArrangement(draft, "left", 4, [])
  draft = resizeCustomArrangement(draft, "right", 4, [])
  assert.equal(draft.slots.length, 8)
  assert.equal(draft.left, 4)
  assert.equal(draft.right, 4)
})

test("moving between occupied slots swaps and tray removal frees a slot", () => {
  const draft = { preset: "2-2", left: 2, right: 2, slots: ["a", "b", "c", null] }
  assert.deepEqual(assignWindowToSlot(draft, "a", 2).slots, ["c", "b", "a", null])
  assert.deepEqual(assignWindowToSlot(draft, "d", 1).slots, ["a", "d", "c", null])
  assert.deepEqual(removeWindowFromSlots(draft, "b").slots, ["a", null, "c", null])
})
