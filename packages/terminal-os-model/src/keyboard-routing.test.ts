// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"

import { shouldFocusPromptForKey, shouldSelectPromptForKey } from "./keyboard-routing.js"

const button = { tagName: "BUTTON" }
const input = { tagName: "INPUT", inputType: "text" }

test("typing and editing outside text fields targets the prompt", () => {
  assert.equal(shouldFocusPromptForKey({ key: "a" }, button), true)
  assert.equal(shouldFocusPromptForKey({ key: "?" }, button), true)
  assert.equal(shouldFocusPromptForKey({ key: " " }, button), true)
  assert.equal(shouldFocusPromptForKey({ key: "Backspace" }, button), true)
  assert.equal(shouldFocusPromptForKey({ key: "v", metaKey: true }, button), true)
  assert.equal(shouldFocusPromptForKey({ key: "Dead", altKey: true }, button), true)
})

test("row 1808: Ctrl/Cmd+A outside text fields selects the prompt instead of the whole page", () => {
  assert.equal(shouldSelectPromptForKey({ key: "a", ctrlKey: true }, button), true)
  assert.equal(shouldSelectPromptForKey({ key: "A", metaKey: true }, { tagName: "BODY" }), true)
  for (const target of [input, { tagName: "TEXTAREA" }, { tagName: "SELECT" }, { tagName: "DIV", isContentEditable: true }]) {
    assert.equal(shouldSelectPromptForKey({ key: "a", ctrlKey: true }, target), false)
  }
  assert.equal(shouldSelectPromptForKey({ key: "a", ctrlKey: true, shiftKey: true }, button), false)
  assert.equal(shouldSelectPromptForKey({ key: "a", ctrlKey: true, altKey: true }, button), false)
  assert.equal(shouldSelectPromptForKey({ key: "a", ctrlKey: true }, button, { modalOpen: true }), false)
  assert.equal(shouldSelectPromptForKey({ key: "a", ctrlKey: true }, button, { shortcut: true }), false)
  assert.equal(shouldSelectPromptForKey({ key: "a", ctrlKey: true, defaultPrevented: true }, button), false)
})

test("other text fields and editing controls keep their keys", () => {
  for (const target of [input, { tagName: "TEXTAREA" }, { tagName: "SELECT" }, { tagName: "DIV", isContentEditable: true }]) {
    assert.equal(shouldFocusPromptForKey({ key: "a" }, target), false)
  }
  assert.equal(shouldFocusPromptForKey({ key: "a" }, button, { modalOpen: true }), false)
  assert.equal(shouldFocusPromptForKey({ key: "a" }, button, { shortcut: true }), false)
  assert.equal(shouldFocusPromptForKey({ key: "a", defaultPrevented: true }, button), false)
  assert.equal(shouldFocusPromptForKey({ key: "ArrowLeft" }, button), false)
  assert.equal(shouldFocusPromptForKey({ key: "k", metaKey: true }, button), false)
  assert.equal(shouldFocusPromptForKey({ key: "Enter" }, button), false)
})
