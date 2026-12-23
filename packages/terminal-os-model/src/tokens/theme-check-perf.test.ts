// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { checkThemeDocument } from "./theme-check.js"

test("checkThemeDocument avoids Object.entries and Object.keys allocations while validating documents", () => {
  const originalEntries = Object.entries
  const originalKeys = Object.keys

  let entriesCalls = 0
  let keysCalls = 0

  Object.entries = function (obj: object) {
    entriesCalls += 1
    return originalEntries.call(Object, obj)
  } as typeof Object.entries
  Object.keys = function (obj: object) {
    keysCalls += 1
    return originalKeys.call(Object, obj)
  } as typeof Object.keys

  try {
    const valid = checkThemeDocument({
      schema: 1,
      id: "warm-sand",
      name: "Warm Sand",
      base: "light",
      tokens: {
        global: { accent: "#75513c", ink: "#25211f" },
        services: { panes: { keyword: "#123456" } },
      },
    })
    assert.equal(valid.ok, true)

    const invalid = checkThemeDocument({
      schema: 1,
      id: "bad-theme",
      name: "Bad",
      base: "dark",
      tokens: {
        extra: {},
        global: { accent: "url(x)", bogus: "#000" },
        services: { unknown: {}, panes: { keyword: "not-a-color" } },
      },
    })
    assert.equal(invalid.ok, false)
    if (!invalid.ok) assert.ok(invalid.problems.length >= 4)

    assert.equal(entriesCalls, 0)
    assert.equal(keysCalls, 0)
  } finally {
    Object.entries = originalEntries
    Object.keys = originalKeys
  }
})
