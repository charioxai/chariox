// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { builtInThemes } from "../themes/built-in.js"
import { resolvedTokenValue, themeDeclarations, type ThemeDocument } from "./theme-document.js"

test("themeDeclarations and resolvedTokenValue resolve tokens directly without rebuilding Maps or Object.entries()", () => {
  const theme = builtInThemes[0]!
  const origEntries = Object.entries
  const OriginalMap = globalThis.Map
  let entriesCalls = 0
  let mapConstructions = 0

  Object.entries = ((value: object) => {
    entriesCalls += 1
    return origEntries(value)
  }) as typeof Object.entries
  class CountingMap<K, V> extends OriginalMap<K, V> {
    constructor(entries?: readonly (readonly [K, V])[] | Iterable<readonly [K, V]> | null) {
      super(entries)
      mapConstructions += 1
    }
  }
  globalThis.Map = CountingMap as unknown as typeof Map

  try {
    const declarations = themeDeclarations(theme)
    assert.ok(declarations.length > 0)
    const desktop = resolvedTokenValue(theme, "desktop")
    const chrome = resolvedTokenValue(theme, "chrome")
    const link = resolvedTokenValue(theme, "pane-link")
    assert.ok(desktop.startsWith("#"))
    assert.ok(chrome.startsWith("#"))
    assert.ok(link.startsWith("#"))
    assert.equal(entriesCalls, 0, "themeDeclarations/resolvedTokenValue must not allocate Object.entries() arrays")
    assert.equal(mapConstructions, 0, "themeDeclarations/resolvedTokenValue must not rebuild a Map per lookup")
  } finally {
    Object.entries = origEntries
    globalThis.Map = OriginalMap
  }

  // Verify circular reference detection still throws with the cycle path.
  const cyclic: ThemeDocument = {
    schema: 1,
    id: "cyclic",
    name: "Cyclic",
    base: "light",
    tokens: { global: { ink: "var(--muted)", muted: "var(--ink)" } },
  }
  assert.throws(() => resolvedTokenValue(cyclic, "ink"), /reads itself/)
})
