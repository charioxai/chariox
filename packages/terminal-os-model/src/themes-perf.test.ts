// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { defaultThemeId, normalizeThemeId, themeById } from "./themes.js"

test("themeById and normalizeThemeId resolve built-in themes in O(1) without array .find()/.some() scans", () => {
  const origFind = Array.prototype.find
  const origSome = Array.prototype.some
  let findCalls = 0
  let someCalls = 0

  Array.prototype.find = function findWrap<T>(this: T[], cb: (v: T, i: number, a: T[]) => unknown, thisArg?: unknown): T | undefined {
    findCalls += 1
    return origFind.call(this, cb, thisArg) as T | undefined
  } as typeof Array.prototype.find
  Array.prototype.some = function someWrap<T>(this: T[], cb: (v: T, i: number, a: T[]) => unknown, thisArg?: unknown): boolean {
    someCalls += 1
    return origSome.call(this, cb, thisArg)
  } as typeof Array.prototype.some

  try {
    assert.equal(normalizeThemeId("dracula"), "dracula")
    assert.equal(normalizeThemeId("unknown-id"), defaultThemeId)
    assert.equal(themeById("dracula").id, "dracula")
    assert.equal(themeById("unknown-id").id, defaultThemeId)
    assert.equal(findCalls, 0, "themeById must use indexed O(1) Map lookup, not Array.prototype.find")
    assert.equal(someCalls, 0, "normalizeThemeId must use indexed O(1) Map lookup, not Array.prototype.some")
  } finally {
    Array.prototype.find = origFind
    Array.prototype.some = origSome
  }
})
