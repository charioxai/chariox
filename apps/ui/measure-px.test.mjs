// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { atLeastPx, atMostPx, roundTenthPx } from "./measure-px.mjs"

test("roundTenthPx and atLeastPx accept sub-tenth browser rounding and reject a tenth below", () => {
  assert.equal(roundTenthPx(43.99993896484375), 44)
  assert.equal(atLeastPx(43.99993896484375, 44), true)
  assert.equal(atLeastPx(43.99994, 44), true)
  assert.equal(atLeastPx(43.95, 44), true)
  assert.equal(atLeastPx(43.9499, 44), false)
  assert.equal(atLeastPx(43.9, 44), false)
  assert.equal(atLeastPx(43, 44), false)
  assert.equal(atMostPx(412.00006, 412), true)
  assert.equal(atMostPx(412.0499, 412), true)
  assert.equal(atMostPx(412.1, 412), false)
  assert.equal(Object.is(roundTenthPx(-0.0001), 0), true)
  assert.throws(() => roundTenthPx(Number.NaN), TypeError)
  assert.throws(() => roundTenthPx(Number.POSITIVE_INFINITY), TypeError)
})

test("atLeastPx and atMostPx compare the difference of two measured values across tenth boundaries", () => {
  assert.equal(atMostPx(100.051, 100.049), true)
  assert.equal(atLeastPx(100.049, 100.051), true)
  assert.equal(atMostPx(100.149, 100.049), false)
  assert.equal(atLeastPx(100.049, 100.149), false)
  assert.throws(() => atMostPx(10, Number.NaN), TypeError)
  assert.throws(() => atLeastPx(10, Number.POSITIVE_INFINITY), TypeError)
})
