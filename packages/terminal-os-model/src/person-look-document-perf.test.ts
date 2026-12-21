// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { ResolvedPersonDoc } from "@chariox/terminal-domain"

import { builtInLook, lookKit } from "./person-look.js"
import { lookOfDocument, lookWithPreview, ownTheme } from "./person-look-document.js"

const layout = { desktop: { dock: { apps: {} } }, phone: { dock: { apps: {} } } }
const doc = (appearance: ResolvedPersonDoc["appearance"], themes: ResolvedPersonDoc["themes"] = {}): ResolvedPersonDoc => ({ themes, appearance, layout })

test("lookOfDocument and ownTheme avoid Object.entries, Object.fromEntries, and Array.find/includes allocations", () => {
  const originalEntries = Object.entries
  const originalFromEntries = Object.fromEntries
  const originalFind = Array.prototype.find
  const originalIncludes = Array.prototype.includes

  let entriesCalls = 0
  let fromEntriesCalls = 0
  let findCalls = 0
  let includesCalls = 0

  let measuring = true
  const pause = <T>(fn: () => T): T => {
    const prev = measuring
    measuring = false
    try { return fn() } finally { measuring = prev }
  }
  const isolatedKit: typeof lookKit = {
    themes: lookKit.themes,
    defaultThemeId: lookKit.defaultThemeId,
    services: lookKit.services,
    tokenByName: name => pause(() => lookKit.tokenByName(name)),
    builtInLook: id => pause(() => lookKit.builtInLook(id)),
    themeDeclarations: document => pause(() => lookKit.themeDeclarations(document)),
    resolvedTokenValue: (document, name) => pause(() => lookKit.resolvedTokenValue(document, name)),
  }

  Object.entries = function (obj: object) {
    if (measuring) entriesCalls += 1
    return originalEntries.call(Object, obj)
  } as typeof Object.entries
  Object.fromEntries = function (entries: Iterable<readonly [PropertyKey, unknown]>) {
    if (measuring) fromEntriesCalls += 1
    return originalFromEntries.call(Object, entries)
  } as typeof Object.fromEntries
  Array.prototype.find = function (this: unknown[], ...args: Parameters<typeof originalFind>) {
    if (measuring) findCalls += 1
    return originalFind.apply(this, args)
  } as typeof Array.prototype.find
  Array.prototype.includes = function (this: unknown[], ...args: Parameters<typeof originalIncludes>) {
    if (measuring) includesCalls += 1
    return originalIncludes.apply(this, args)
  } as typeof Array.prototype.includes

  try {
    const builtIn = lookOfDocument(doc({ active: "nord", overrides: {} }), isolatedKit)
    assert.deepEqual(builtIn, pause(() => builtInLook("nord")))

    const withOverrides = lookOfDocument(doc({ active: "nord", overrides: { nord: { accent: "#00ff00", "pane-keyword": "#111111" } } }), isolatedKit)
    const preview = lookWithPreview(doc({ active: "nord", overrides: {} }), { accent: "#00ff00", "pane-keyword": "#111111" }, isolatedKit)
    assert.deepEqual(preview.declarations, withOverrides.declarations)

    const custom = ownTheme("mine", {
      name: "Mine",
      base: "dark",
      tokens: {
        global: { accent: "#123456", nonsense: "#ffffff" },
        services: { panes: { keyword: "#654321" }, unknown: { x: "#000000" } },
      },
      assets: { fonts: {}, cursors: {}, tiles: {} },
    }, isolatedKit)
    assert.ok(custom)
    assert.equal(custom.tokens.global?.accent, "#123456")
    assert.equal(custom.tokens.global?.nonsense, undefined)
    assert.equal(custom.tokens.services?.panes?.keyword, "#654321")
    assert.equal((custom.tokens.services as Record<string, unknown> | undefined)?.unknown, undefined)

    assert.equal(entriesCalls, 0)
    assert.equal(fromEntriesCalls, 0)
    assert.equal(findCalls, 0)
    assert.equal(includesCalls, 0)
  } finally {
    Object.entries = originalEntries
    Object.fromEntries = originalFromEntries
    Array.prototype.find = originalFind
    Array.prototype.includes = originalIncludes
  }
})
