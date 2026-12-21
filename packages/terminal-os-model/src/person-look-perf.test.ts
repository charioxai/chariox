// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { builtInLook, defaultLook } from "./person-look.js"

test("builtInLook and defaultLook cache immutable built-in PersonLook results per theme id", () => {
  const firstOriginal = builtInLook("original")
  const secondOriginal = builtInLook("original")
  const fallbackOriginal = builtInLook("non-existent-theme")
  const def = defaultLook()

  assert.strictEqual(secondOriginal, firstOriginal, "builtInLook must return cached immutable PersonLook for the same theme")
  assert.strictEqual(fallbackOriginal, firstOriginal, "unknown theme fallback must reuse the cached default PersonLook")
  assert.strictEqual(def, firstOriginal, "defaultLook must reuse the cached default PersonLook")

  const firstMocha = builtInLook("catppuccin-mocha")
  assert.strictEqual(builtInLook("catppuccin-mocha"), firstMocha)
  assert.notStrictEqual(firstMocha, firstOriginal)
})
