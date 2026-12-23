// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserAuthenticationGenerationFence } from "./browser-authentication-generation.js"

test("BrowserAuthenticationGenerationFence.advanceTo ignores non-finite and non-safe-integer values", () => {
  const fence = new BrowserAuthenticationGenerationFence()
  assert.equal(fence.current(), 0)
  assert.equal(fence.advance(), 1)
  assert.equal(fence.advanceTo(Number.POSITIVE_INFINITY), 1)
  assert.equal(fence.advanceTo(Number.NaN), 1)
  assert.equal(fence.advanceTo(2.5), 1)
  assert.equal(fence.advanceTo(Number.MAX_SAFE_INTEGER + 1), 1)
  assert.equal(fence.advanceTo(5), 5)
  assert.equal(fence.advanceTo(3), 5)
  assert.equal(fence.advance(), 6)
})
