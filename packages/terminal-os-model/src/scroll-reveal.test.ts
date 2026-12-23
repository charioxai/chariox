// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { scrollTopToRevealItem } from "./scroll-reveal.js"

test("scrolls only enough to reveal an item below the panel viewport", () => {
  assert.equal(scrollTopToRevealItem({
    scrollTop: 0,
    viewportTop: 232,
    viewportBottom: 354,
    itemTop: 392,
    itemBottom: 418,
  }), 64)
})

test("scrolls upward only when the selected item is above the viewport", () => {
  assert.equal(scrollTopToRevealItem({
    scrollTop: 80,
    viewportTop: 232,
    viewportBottom: 354,
    itemTop: 206,
    itemBottom: 232,
  }), 54)
})

test("keeps the scroll position when the item is already visible", () => {
  assert.equal(scrollTopToRevealItem({
    scrollTop: 40,
    viewportTop: 232,
    viewportBottom: 354,
    itemTop: 260,
    itemBottom: 286,
  }), 40)
})
