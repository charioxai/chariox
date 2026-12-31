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
  assert.equal(shouldFocusPromptForKey({ key: " " }, { tagName: "DIV" }), true)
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

test("row 2924: five live leaks and non-prompt controls never hijack keys to the prompt", () => {
  // 1. Space on a dock/top-bar button stays with the button (printable letter outside Space still types when button isn't a text field).
  assert.equal(shouldFocusPromptForKey({ key: " " }, { tagName: "BUTTON" }), false)
  assert.equal(shouldFocusPromptForKey({ key: " " }, { tagName: "A", hasHref: true }), false)
  assert.equal(shouldFocusPromptForKey({ key: " " }, { tagName: "DIV" }), true)
  // 2. Settings switch (<input type=checkbox role=switch>) & radio/range/color keep all keys.
  assert.equal(shouldFocusPromptForKey({ key: " " }, { tagName: "INPUT", inputType: "checkbox", role: "switch" }), false)
  assert.equal(shouldFocusPromptForKey({ key: "x" }, { tagName: "INPUT", inputType: "checkbox", role: "switch" }), false)
  assert.equal(shouldFocusPromptForKey({ key: "x" }, { tagName: "INPUT", inputType: "range" }), false)
  // 3. File input (<input type=file>) keeps all keys.
  assert.equal(shouldFocusPromptForKey({ key: "x" }, { tagName: "INPUT", inputType: "file" }), false)
  assert.equal(shouldFocusPromptForKey({ key: " " }, { tagName: "INPUT", inputType: "file" }), false)
  // 4. Resize handle (<div role=separator tabIndex=0>) and sliders/spinbuttons keep all keys.
  assert.equal(shouldFocusPromptForKey({ key: "x" }, { tagName: "DIV", role: "separator" }), false)
  assert.equal(shouldFocusPromptForKey({ key: " " }, { tagName: "DIV", role: "separator" }), false)
  assert.equal(shouldFocusPromptForKey({ key: "x" }, { tagName: "DIV", role: "slider" }), false)
  assert.equal(shouldFocusPromptForKey({ key: "x" }, { tagName: "DIV", role: "searchbox" }), false)
  assert.equal(shouldFocusPromptForKey({ key: "x" }, { tagName: "DIV", role: "spinbutton" }), false)
  // 5. Terminal screen / browser surface / notes / screenshot editor / embedded iframes keep all keys.
  assert.equal(shouldFocusPromptForKey({ key: "x" }, { tagName: "DIV", inProtectedSurface: true }), false)
  assert.equal(shouldFocusPromptForKey({ key: " " }, { tagName: "DIV", inProtectedSurface: true }), false)
  assert.equal(shouldFocusPromptForKey({ key: "a" }, { tagName: "IFRAME" }), false)
  assert.equal(shouldFocusPromptForKey({ key: "a" }, { tagName: "EMBED" }), false)
  assert.equal(shouldFocusPromptForKey({ key: "a" }, { tagName: "OBJECT" }), false)
  // Navigation & Escape never open prompt; Backspace/Delete/Cmd+A never open a hidden empty prompt.
  assert.equal(shouldFocusPromptForKey({ key: "Escape" }, { tagName: "DIV" }), false)
  assert.equal(shouldFocusPromptForKey({ key: "PageDown" }, { tagName: "DIV" }), false)
  assert.equal(shouldFocusPromptForKey({ key: "Backspace" }, { tagName: "DIV" }, { hiddenEmpty: true }), false)
  assert.equal(shouldFocusPromptForKey({ key: "Delete" }, { tagName: "DIV" }, { hiddenEmpty: true }), false)
  assert.equal(shouldSelectPromptForKey({ key: "a", ctrlKey: true }, { tagName: "DIV" }, { hiddenEmpty: true }), false)
  // IME Process & Dead keys still target the prompt outside protected surfaces.
  assert.equal(shouldFocusPromptForKey({ key: "Process" }, { tagName: "DIV" }), true)
  assert.equal(shouldFocusPromptForKey({ key: "Dead" }, { tagName: "DIV" }), true)

  // Break 3: bare Alt+letter/digit (Linux/Windows) never opens prompt; macOS Option symbols (@ $ [ { | \), non-ASCII accents & Dead keys still work.
  assert.equal(shouldFocusPromptForKey({ key: "f", altKey: true }, { tagName: "BODY" }), false, "Alt+f must not open prompt")
  assert.equal(shouldFocusPromptForKey({ key: "x", altKey: true }, { tagName: "BODY" }), false, "Alt+x must not open prompt")
  assert.equal(shouldFocusPromptForKey({ key: "F", altKey: true, shiftKey: true }, { tagName: "BODY" }), false, "Alt+Shift+F must not open prompt")
  assert.equal(shouldFocusPromptForKey({ key: "1", altKey: true }, { tagName: "BODY" }), false, "Alt+1 must not open prompt")
  for (const sym of ["@", "$", "[", "{", "|", "\\"]) {
    assert.equal(shouldFocusPromptForKey({ key: sym, altKey: true }, { tagName: "BODY" }), true, `Option+${sym} must open shown prompt`)
    assert.equal(shouldFocusPromptForKey({ key: sym, altKey: true }, { tagName: "BODY" }, { hiddenEmpty: true }), true, `Option+${sym} must open hidden prompt`)
  }
  assert.equal(shouldFocusPromptForKey({ key: "é", altKey: true }, { tagName: "BODY" }), true, "Option-composed accent still writes")
  assert.equal(shouldFocusPromptForKey({ key: "Dead", altKey: true }, { tagName: "BODY" }), true, "Option dead key still focuses for composition")
  // Shell shortcuts with Alt+Shift+sign (handled in capture via defaultPrevented or shortcut flag) never write into the prompt.
  for (const sign of [",", ".", "/"]) {
    assert.equal(shouldFocusPromptForKey({ key: sign, altKey: true, shiftKey: true, defaultPrevented: true }, { tagName: "BODY" }), false)
    assert.equal(shouldFocusPromptForKey({ key: sign, altKey: true, shiftKey: true }, { tagName: "BODY" }, { shortcut: true }), false)
  }
})
