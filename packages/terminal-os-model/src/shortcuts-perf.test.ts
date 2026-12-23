// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { actionForKey, defaultShortcutBindings, type ShortcutBindings } from "./shortcuts.js"

test("actionForKey indexes ShortcutBindings once per reference in O(1) instead of scanning all keys per keystroke", () => {
  const raw = defaultShortcutBindings("mac")
  let propertyReads = 0
  const bindings = new Proxy(raw, {
    get(target, prop, receiver) {
      if (typeof prop === "string") propertyReads += 1
      return Reflect.get(target, prop, receiver)
    },
  }) as ShortcutBindings

  const plainA = { key: "a", code: "KeyA", ctrlKey: false, altKey: false, shiftKey: false, metaKey: false }
  const cmdK = { key: "k", code: "KeyK", ctrlKey: false, altKey: false, shiftKey: false, metaKey: true }
  for (let i = 0; i < 100; i += 1) {
    assert.equal(actionForKey(plainA, bindings), null)
    assert.equal(actionForKey(cmdK, bindings), "commandCenter")
  }

  const keyCount = Object.keys(raw).length
  assert.ok(propertyReads <= keyCount * 2, `expected <= ${keyCount * 2} binding reads across 200 keystrokes (O(1) lookup), got ${propertyReads}`)
})
