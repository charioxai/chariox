// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { Token } from "./registry.js"
import { tokenValueFits } from "./token-value.js"

const token = (type: Token["type"]): Token => ({ name: "sample", layer: "global", service: null, type, default: "" })

test("tokenValueFits validates font, shadow, and border tokens without map/every chains", () => {
  const origMap = Array.prototype.map
  const origEvery = Array.prototype.every
  let mapCalls = 0
  let everyCalls = 0
  Array.prototype.map = function (this: unknown, ...args: Parameters<typeof origMap>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("token-value.js:")) mapCalls++
    return origMap.apply(this, args)
  } as typeof origMap
  Array.prototype.every = function (this: unknown, ...args: Parameters<typeof origEvery>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("token-value.js:")) everyCalls++
    return origEvery.apply(this, args)
  } as typeof origEvery

  try {
    assert.equal(tokenValueFits(token("font"), '"Inter", system-ui, sans-serif'), true)
    assert.equal(tokenValueFits(token("shadow"), "0 8px 20px rgb(0 0 0 / 40%), inset 0 0 0 1px #fff"), true)
    assert.equal(tokenValueFits(token("border"), "1px solid #d5d0c9"), true)
    assert.equal(tokenValueFits(token("shadow"), "0 0 var(--x)"), false)
    assert.equal(mapCalls, 0, "tokenValueFits should scan comma-separated values without Array.prototype.map")
    assert.equal(everyCalls, 0, "tokenValueFits should validate parts with indexed loops instead of Array.prototype.every")
  } finally {
    Array.prototype.map = origMap
    Array.prototype.every = origEvery
  }
})
