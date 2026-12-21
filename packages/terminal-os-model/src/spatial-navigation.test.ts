// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"

import { adjacentOrderedId } from "./spatial-navigation.js"

test("ordered navigation works for Desks, tabs, and visible windows without wrapping", () => {
  const desks = [{ id: "desk-1" }, { id: "desk-2" }, { id: "desk-3" }]
  assert.equal(adjacentOrderedId(desks, "desk-2", -1), "desk-1")
  assert.equal(adjacentOrderedId(desks, "desk-2", 1), "desk-3")
  assert.equal(adjacentOrderedId(desks, "desk-1", -1), null)
  assert.equal(adjacentOrderedId(desks, "desk-3", 1), null)
  assert.equal(adjacentOrderedId(desks, null, 1), "desk-1")
  assert.equal(adjacentOrderedId(desks, null, -1), "desk-3")
  assert.equal(adjacentOrderedId(desks, "missing", 1), null)
  assert.equal(adjacentOrderedId([], null, 1), null)
})
