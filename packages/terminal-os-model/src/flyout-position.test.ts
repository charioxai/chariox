// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { adjacentFlyoutLeft } from "./flyout.js"

test("a nested flyout stays inside the right viewport edge", () => {
  assert.equal(adjacentFlyoutLeft({ left: 381, right: 595 }, 232, 665), 143)
})

test("a nested flyout keeps opening right when it fits", () => {
  assert.equal(adjacentFlyoutLeft({ left: 278, right: 514 }, 214, 1159), 520)
})

test("a flyout wider than the available space clamps to both viewport edges", () => {
  assert.equal(adjacentFlyoutLeft({ left: 90, right: 110 }, 300, 280), 8)
})
