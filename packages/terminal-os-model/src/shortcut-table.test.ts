// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"

import { canonicalChord, pageKeysUsedOnPurpose, reservedKeys, reservedModifierSets } from "./reserved-keys.js"
import { actionForKey, defaultShortcutBindings, detectKeyPlatform, formatShortcut, shortcutLabels, shortcutTable, type ShortcutAction } from "./shortcuts.js"

const actions = Object.keys(shortcutTable) as ShortcutAction[]

test("the OS is detected once from the browser's own facts", () => {
  assert.equal(detectKeyPlatform({ platform: "MacIntel" }), "mac")
  assert.equal(detectKeyPlatform({ platform: "iPad", userAgent: "iPad" }), "mac")
  assert.equal(detectKeyPlatform({ platform: "Win32" }), "windows")
  assert.equal(detectKeyPlatform({ userAgentDataPlatform: "Windows", platform: "" }), "windows")
  assert.equal(detectKeyPlatform({ platform: "Linux x86_64" }), "linux")
  assert.equal(detectKeyPlatform({ userAgentDataPlatform: "macOS", platform: "" }), "mac")
  assert.equal(detectKeyPlatform({ platform: "", userAgent: "Mozilla/5.0 (X11; CrOS x86_64)" }), "linux")
})

test("one table lists every shortcut with its macOS and Windows/Linux keys", () => {
  assert.deepEqual(Object.keys(shortcutLabels).sort(), [...actions].sort())
  for (const action of actions) {
    assert.ok(shortcutTable[action].label.length > 0, action)
    assert.ok(shortcutTable[action].mac.length > 0 && shortcutTable[action].pc.length > 0, action)
  }
  assert.deepEqual(Object.keys(defaultShortcutBindings("windows")).sort(), [...actions].sort())
  assert.deepEqual(defaultShortcutBindings("windows"), defaultShortcutBindings("linux"))
})

test("macOS keys use Command and never a bare Control chord; Windows/Linux keys never use the Windows or Meta key", () => {
  for (const action of actions) {
    // ⌥↑/⌥↓ move focus inside a stack on both OSes: Command+↑/↓ stays the previous and next window.
    if (action === "focusPaneAbove" || action === "focusPaneBelow") continue
    assert.ok(shortcutTable[action].mac.split("+").includes("Meta"), `${action} on macOS uses Command`)
    assert.equal(shortcutTable[action].pc.split("+").includes("Meta"), false, `${action} on Windows/Linux must not need the Windows key`)
  }
})

test("no two actions share keys on one OS", () => {
  for (const platform of ["mac", "windows"] as const) {
    const seen = new Map<string, string>()
    for (const action of actions) {
      const keys = defaultShortcutBindings(platform)[action]
      assert.equal(seen.get(keys), undefined, `${platform}: ${action} and ${seen.get(keys)} share ${keys}`)
      seen.set(keys, action)
    }
  }
})

const columns = [{ platform: "mac", column: "mac" }, { platform: "windows", column: "pc" }] as const

test("no shortcut is on a key a browser, the OS or an input method reserves", () => {
  const problems: string[] = []
  for (const { platform, column } of columns) {
    const reserved = new Map(reservedKeys[column].map(entry => [entry.keys, entry]))
    for (const action of actions) {
      const keys = canonicalChord(shortcutTable[action][column])
      const hit = reserved.get(keys)
      if (hit === undefined) continue
      if (hit.release === "never") problems.push(`${platform}: ${action} uses ${keys}, which the page cannot cancel (${hit.source})`)
      else if (!pageKeysUsedOnPurpose[column][keys]) problems.push(`${platform}: ${action} uses ${keys}, owned by ${hit.source}, and no reason is given for keeping it`)
    }
  }
  assert.deepEqual(problems, [])
})

test("whole families of chords stay out of the table: Option alone and the Windows key, AltGr, bare Shift", () => {
  for (const { platform, column } of columns) {
    for (const action of actions) {
      const modifiers = shortcutTable[action][column].split("+").slice(0, -1).filter(part => ["Control", "Alt", "Shift", "Meta"].includes(part))
      for (const family of reservedModifierSets[column]) {
        assert.equal(family.modifiers.length === modifiers.length && family.modifiers.every(name => modifiers.includes(name)), false, `${platform}: ${action} uses ${modifiers.join("+")} (${family.source})`)
      }
    }
  }
})

test("a key listed as used on purpose is on the reserved list and some shortcut still uses it", () => {
  for (const { column } of columns) {
    const used = new Set(actions.map(action => canonicalChord(shortcutTable[action][column])))
    for (const [keys, reason] of Object.entries(pageKeysUsedOnPurpose[column])) {
      assert.ok(reason.length > 20, keys)
      assert.equal(reservedKeys[column].find(entry => entry.keys === keys)?.release, "page", `${keys} is not a page-releasable reserved key`)
      assert.ok(used.has(keys), `${keys} is allowed but no shortcut uses it`)
    }
  }
})

test("every reserved key is written in the form a key press produces", () => {
  const form = /^((Control|Alt|Shift|Meta)\+)*[^+]+$|^((Control|Alt|Shift|Meta)\+)*\+$/
  for (const { column } of columns) {
    const seen = new Set<string>()
    for (const entry of reservedKeys[column]) {
      assert.equal(entry.keys, canonicalChord(entry.keys))
      assert.match(entry.keys, form)
      assert.ok(entry.source.length > 0, entry.keys)
      if (seen.has(entry.keys)) assert.fail(`${column}: ${entry.keys} is listed twice`)
      seen.add(entry.keys)
    }
  }
})

test("every Windows/Linux key has a modifier a page can see: Control, Alt or both with Shift", () => {
  for (const action of actions) {
    const parts = shortcutTable[action].pc.split("+")
    assert.ok(parts.length >= 2, action)
    assert.ok(parts.includes("Control") || parts.includes("Alt"), `${action}: ${shortcutTable[action].pc}`)
  }
})

test("the shortcut list shows the current OS's keys", () => {
  assert.equal(formatShortcut("Shift+Meta+K", "mac"), "⇧ ⌘ K")
  assert.equal(formatShortcut("Shift+Meta+K", "mac", "compact"), "⇧⌘K")
  assert.equal(formatShortcut("Alt+Shift+K", "windows", "compact"), "Alt+Shift+K")
  assert.equal(formatShortcut("Alt+Shift+K", "windows"), "Alt + Shift + K")
  assert.equal(formatShortcut("Control+K", "linux"), "Ctrl + K")
  assert.equal(formatShortcut("Alt+Shift+ArrowLeft", "windows"), "Alt + Shift + ←")
  assert.equal(formatShortcut("Alt+PageDown", "windows"), "Alt + Page Down")
})

test("Windows: the carry shortcut works with Alt and Shift, and a Mac chord does nothing", () => {
  const windows = defaultShortcutBindings("windows")
  const carry = shortcutTable.carryAgent.pc.split("+")
  const event = { key: carry.at(-1)!.length === 1 ? carry.at(-1)!.toLowerCase() : carry.at(-1)!, code: carry.at(-1)!.length === 1 ? `Key${carry.at(-1)}` : carry.at(-1)!, altKey: carry.includes("Alt"), shiftKey: carry.includes("Shift"), ctrlKey: carry.includes("Control") }
  assert.equal(actionForKey(event, windows), "carryAgent")
  assert.equal(actionForKey({ key: " ", code: "Space", metaKey: true, shiftKey: true }, windows), null)
  assert.equal(actionForKey({ key: " ", code: "Space", ctrlKey: true, shiftKey: true }, windows), null, "Ctrl+Shift+Space belongs to input methods")
})

test("focus between stacked panes is Alt+ArrowUp and Alt+ArrowDown on Windows and Linux, and Control+Command+I and K on a Mac (Option alone types characters there)", () => {
  const mac = defaultShortcutBindings("mac"), windows = defaultShortcutBindings("windows")
  assert.deepEqual([mac.focusPaneAbove, mac.focusPaneBelow], ["Control+Meta+I", "Control+Meta+K"])
  assert.deepEqual([windows.focusPaneAbove, windows.focusPaneBelow], ["Alt+ArrowUp", "Alt+ArrowDown"])
})

test("Control+ArrowUp and Control+ArrowDown are the previous and next window on Windows, as Command is on a Mac", () => {
  assert.equal(shortcutTable.previousDeskWindow.pc, "Control+ArrowUp")
  assert.equal(shortcutTable.nextDeskWindow.pc, "Control+ArrowDown")
  assert.equal(shortcutTable.previousDeskWindow.mac, "Meta+ArrowUp")
  assert.equal(shortcutTable.nextDeskWindow.mac, "Meta+ArrowDown")
})

// The Room pane arrangement's keys: macOS Control+Command, Windows/Linux Alt+Shift (never Control+Alt, which is AltGr). Reserved keys and clashes are refused by the tests above.
test("the Room pane arrangement has its keys on both OSes", () => {
  const mac = defaultShortcutBindings("mac"), windows = defaultShortcutBindings("windows")
  assert.deepEqual([mac.cycleColumnWidth, mac.moveColumnLeft, mac.moveColumnRight, mac.stackIntoLeft, mac.stackIntoRight, mac.hidePane, mac.newPane, mac.toggleRoomOverview, mac.toggleRoomPanesFullscreen],
    ["Control+Meta+V", "Control+Meta+-", "Control+Meta+=", "Alt+Shift+Meta+ArrowLeft", "Alt+Shift+Meta+ArrowRight", "Control+Meta+H", "Control+Meta+X", "Alt+Meta+O", "Control+Meta+U"])
  for (const action of ["cycleColumnWidth", "moveColumnLeft", "moveColumnRight", "stackIntoLeft", "stackIntoRight", "hidePane", "newPane", "toggleRoomOverview", "toggleRoomPanesFullscreen"] as const) {
    assert.ok(windows[action].startsWith("Alt+Shift+"), `${action}: ${windows[action]}`)
  }
})
