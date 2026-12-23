// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { clampCarryRect, placeCarryRect, resizeCarryRect } from "./carry-geometry.js"
import { actionForKey, defaultShortcutBindings, shortcutFromKey } from "./shortcuts.js"

test("the carried pane opens beside the cursor and stays within the desktop viewport", () => {
  const viewport = { width: 1440, height: 900 }
  assert.deepEqual(placeCarryRect({ x: 800, y: 300 }, viewport), { x: 822, y: 276, width: 390, height: 180 })
  assert.deepEqual(placeCarryRect({ x: 1420, y: 890 }, viewport), { x: 1008, y: 710, width: 390, height: 180 })
  assert.deepEqual(clampCarryRect({ x: -20, y: -10, width: 2000, height: 1000 }, viewport), { x: 10, y: 10, width: 1420, height: 880 })
})

test("each carried resize edge preserves the opposite edge and its minimum size", () => {
  const rect = { x: 500, y: 300, width: 390, height: 250 }, viewport = { width: 1440, height: 900 }
  assert.deepEqual(resizeCarryRect(rect, "nw", { x: 400, y: 200 }, viewport), { x: 580, y: 370, width: 310, height: 180 })
  assert.deepEqual(resizeCarryRect(rect, "se", { x: 1000, y: 1000 }, viewport), { x: 500, y: 300, width: 930, height: 590 })
})

test("the editable carried-pane shortcut recognizes the browser's Space key", () => {
  const event = { key: " ", code: "Space", metaKey: true, shiftKey: true }
  assert.equal(shortcutFromKey(event), "Shift+Meta+Space")
  assert.equal(actionForKey(event, defaultShortcutBindings("mac")), "carryAgent")
})


test("reopening a resized carried pane positions its retained dimensions beside the cursor", () => {
  assert.deepEqual(placeCarryRect({ x: 1000, y: 300 }, { width: 1440, height: 900 }, { width: 500, height: 280 }), { x: 478, y: 276, width: 500, height: 280 })
})
