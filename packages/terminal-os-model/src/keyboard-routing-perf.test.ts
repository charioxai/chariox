// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { isTextEntry, shouldFocusPromptForKey } from "./keyboard-routing.js"

test("keyboard-routing avoids Array.includes and redundant case conversions on hot keydown paths", () => {
  const originalIncludes = Array.prototype.includes
  const originalToLowerCase = String.prototype.toLowerCase
  const originalToUpperCase = String.prototype.toUpperCase

  let includesCalls = 0
  let lowerCalls = 0
  let upperCalls = 0

  Array.prototype.includes = function (this: unknown[], ...args: Parameters<typeof originalIncludes>) {
    includesCalls += 1
    return originalIncludes.apply(this, args)
  } as typeof Array.prototype.includes
  String.prototype.toLowerCase = function (this: string) {
    lowerCalls += 1
    return originalToLowerCase.call(this)
  }
  String.prototype.toUpperCase = function (this: string) {
    upperCalls += 1
    return originalToUpperCase.call(this)
  }

  try {
    assert.equal(isTextEntry({ tagName: "TEXTAREA" }), true)
    assert.equal(isTextEntry({ tagName: "SELECT" }), true)
    assert.equal(isTextEntry({ tagName: "INPUT", inputType: "text" }), true)
    assert.equal(isTextEntry({ tagName: "INPUT" }), true)
    assert.equal(isTextEntry({ tagName: "DIV" }), false)

    assert.equal(shouldFocusPromptForKey({ key: "Backspace" }, { tagName: "DIV" }), true)
    assert.equal(shouldFocusPromptForKey({ key: "Delete" }, { tagName: "DIV" }), true)
    assert.equal(shouldFocusPromptForKey({ key: "Enter" }, { tagName: "DIV" }), false)
    assert.equal(shouldFocusPromptForKey({ key: "ArrowDown" }, { tagName: "DIV" }), false)
    assert.equal(shouldFocusPromptForKey({ key: "a" }, { tagName: "DIV" }), true)
    assert.equal(shouldFocusPromptForKey({ key: "v", metaKey: true }, { tagName: "DIV" }), true)
    assert.equal(shouldFocusPromptForKey({ key: "V", ctrlKey: true }, { tagName: "DIV" }), true)
    assert.equal(shouldFocusPromptForKey({ key: "c", metaKey: true }, { tagName: "DIV" }), false)

    assert.equal(includesCalls, 0)
    assert.equal(lowerCalls, 0)
    assert.equal(upperCalls, 0)
  } finally {
    Array.prototype.includes = originalIncludes
    String.prototype.toLowerCase = originalToLowerCase
    String.prototype.toUpperCase = originalToUpperCase
  }

  // Case-insensitive fallbacks still work cleanly.
  assert.equal(isTextEntry({ tagName: "textarea" }), true)
  assert.equal(isTextEntry({ tagName: "input", inputType: "CHECKBOX" }), false)
})
