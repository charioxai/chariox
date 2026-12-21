// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"

import { actionForKey, defaultShortcutBindings, restoredShortcutBindings, shortcutFromKey, shortcutLabels } from "./shortcuts.js"

const mac = defaultShortcutBindings("mac")
test("retired desktop shortcuts are not restored from saved preferences", () => {
  const bindings = restoredShortcutBindings("mac", { tileWindows: "Meta+T", cascadeWindows: "Meta+C", windowOverview: "Meta+O" })
  assert.equal((bindings as Record<string, string | undefined>).windowOverview, undefined)
  assert.equal((bindings as Record<string, string | undefined>).tileWindows, undefined)
  assert.equal((bindings as Record<string, string | undefined>).cascadeWindows, undefined)
})

// The prototype's Shift+Command+H and Shift+Command+F are Chrome's home page and presentation mode; they moved to Control+Command (owner, 2026-11-10), the words stay.
test("the prototype's shell shortcuts keep their words, and the arrow keys their keys", () => {
  const prototype = {
    previousRoomPane: ["Meta+ArrowLeft", "Previous agent in Room"],
    nextRoomPane: ["Meta+ArrowRight", "Next agent in Room"],
    toggleTopBar: ["Control+Meta+T", "Toggle fixed top bar"],
    toggleFullscreen: ["Control+Meta+Z", "Full screen"],
  } as const
  for (const [action, [keys, label]] of Object.entries(prototype)) {
    assert.equal(mac[action as keyof typeof mac], keys, action)
    assert.equal(shortcutLabels[action as keyof typeof shortcutLabels], label, action)
  }
})

test("a Control chord is not a Command chord: each OS answers only its own keys", () => {
  assert.equal(actionForKey({ key: "k", code: "KeyK", metaKey: true }, mac), "commandCenter")
  assert.equal(actionForKey({ key: "k", code: "KeyK", ctrlKey: true }, mac), null)
  const custom = { ...mac, newRoom: "Control+K" }
  assert.equal(actionForKey({ key: "k", code: "KeyK", ctrlKey: true }, custom), "newRoom")
})

test("punctuation and digits are named by key position, whatever Shift or Alt types", () => {
  assert.equal(shortcutFromKey({ key: "_", code: "Minus", altKey: true, shiftKey: true }), "Alt+Shift+-")
  assert.equal(shortcutFromKey({ key: "(", code: "Digit9", altKey: true, shiftKey: true }), "Alt+Shift+9")
  assert.equal(shortcutFromKey({ key: "{", code: "BracketLeft", altKey: true, shiftKey: true }), "Alt+Shift+[")
  assert.equal(shortcutFromKey({ key: "л", code: "KeyK", metaKey: true }), "Meta+K")
})
