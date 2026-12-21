// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"
import { shouldCollapseInnerPanel } from "./inner-panel-collapse.js"

test("a narrow window collapses its inner panel until the user expands it", () => {
  assert.equal(shouldCollapseInnerPanel({ width: 423 }), true)
  assert.equal(shouldCollapseInnerPanel({ width: 423, expandedByUser: true }), false)
  assert.equal(shouldCollapseInnerPanel({ width: 600 }), false)
})

test("a user-collapsed panel stays collapsed after the window grows", () => {
  assert.equal(shouldCollapseInnerPanel({ width: 600, collapsedByUser: true }), true)
})
