// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { ResolvedPersonDoc } from "@chariox/terminal-domain"

import { builtInLook, defaultThemeFor, lookKit, lookStorageKey } from "./person-look.js"
import { lookOfDocument } from "./person-look-document.js"
import { canonicalChord, reservedKeys } from "./reserved-keys.js"
import { resetLookKeys } from "./reset-look-keys.js"
import { defaultShortcutBindings, rebindShortcut, shortcutFromKey } from "./shortcuts.js"

const layout = { desktop: { dock: { apps: {} } }, phone: { dock: { apps: {} } } }
const doc = (appearance: ResolvedPersonDoc["appearance"], themes: ResolvedPersonDoc["themes"] = {}): ResolvedPersonDoc => ({ themes, appearance, layout })

test("B2 the look is the active theme with its own overrides; another theme's overrides do not apply", () => {
  assert.deepEqual(lookOfDocument(doc({ overrides: {} }), lookKit), builtInLook("original"), "no choice is Original")
  assert.deepEqual(lookOfDocument(doc({ active: "nord", overrides: {} }), lookKit), builtInLook("nord"))
  const look = lookOfDocument(doc({ active: "nord", overrides: { nord: { accent: "#00ff00", "pane-keyword": "#111111" }, dracula: { ink: "#ff0000" } } }), lookKit)
  const declared = new Map(look.declarations)
  assert.equal(declared.get("accent"), "#00ff00")
  assert.equal(declared.get("pane-keyword"), "#111111", "a service token is overridden by its full name")
  assert.equal(declared.get("ink"), new Map(builtInLook("nord").declarations).get("ink"))
})

test("B2 a theme that is not there, or not paintable, falls back to Original; values of the wrong type are left out", () => {
  assert.deepEqual(lookOfDocument(doc({ active: "gone", overrides: {} }), lookKit), builtInLook("original"))
  assert.deepEqual(lookOfDocument(doc({ active: "mine", overrides: {} }, { mine: { tokens: { global: { accent: "#123456" }, services: {} }, assets: { fonts: {}, cursors: {}, tiles: {} } } }), lookKit), builtInLook("original"), "an own theme with no light or dark base")
  const look = lookOfDocument(doc({ active: "nord", overrides: { nord: { accent: "red; background: url(x)", paper: 7, nonsense: "#000000" } } }), lookKit)
  assert.deepEqual(look.declarations, builtInLook("nord").declarations)
})

test("B2 the stored copy names registry tokens only; a built-in id alone reads as that theme", () => {
  const nord = builtInLook("nord")
  assert.deepEqual(lookStorageKey.parse(lookStorageKey.serialize(nord)), nord)
  assert.deepEqual(lookStorageKey.parse(JSON.stringify({ theme: "dracula" })), builtInLook("dracula"))
  assert.equal(lookStorageKey.parse(JSON.stringify({ ...nord, declarations: [["background-image", "url(x)"]] })), undefined)
  assert.equal(lookStorageKey.parse(JSON.stringify({ theme: "mine" })), undefined)
  assert.equal(lookStorageKey.parse("{"), undefined)
})

test("B2 Reset look's default follows the device's mode: the first built-in theme of that base", () => {
  assert.equal(defaultThemeFor("light"), "original")
  assert.equal(defaultThemeFor("dark"), "catppuccin-mocha")
})

test("B2 Reset look keys sit in each OS's shortcut family, are reserved, and no shortcut can be rebound onto them", () => {
  assert.equal(shortcutFromKey({ key: "Backspace", altKey: true, shiftKey: true, metaKey: true }), resetLookKeys.mac)
  assert.equal(shortcutFromKey({ key: "Backspace", altKey: true, shiftKey: true }), resetLookKeys.pc)
  for (const column of ["mac", "pc"] as const) {
    assert.equal(reservedKeys[column].find(entry => entry.keys === canonicalChord(resetLookKeys[column]))?.release, "never", column)
  }
  for (const platform of ["mac", "linux"] as const) {
    const keys = platform === "mac" ? resetLookKeys.mac : resetLookKeys.pc
    const refused = rebindShortcut(defaultShortcutBindings(platform), "newRoom", keys)
    assert.equal(refused.kind, "refused")
    assert.match(refused.kind === "refused" ? refused.reason : "", /Reset look/)
  }
})
