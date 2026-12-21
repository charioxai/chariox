// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { ResolvedPersonDoc } from "@chariox/kernel-client/person-doc"

import { newPersonDocCopy, resolvedPersonDoc, writePersonDoc } from "./person-doc-copy.js"
import {
  buildCreateThemeWrites,
  buildSaveBuiltInAsNewThemeWrites,
  type ThemeSource,
} from "./person-doc-themes.js"

function baseDoc(): ResolvedPersonDoc {
  const copy = newPersonDocCopy("person-1", "0000000000000001")
  const updated = writePersonDoc(copy, [
    { path: "appearance.active", value: "original" },
    { path: "appearance.overrides.original.accent", value: "#2563eb" },
    { path: "appearance.overrides.original.pane-keyword", value: "#c084fc" },
    { path: "appearance.overrides.original.ap-text", value: "#e2e8f0" },
    { op: "add", path: "themes.my-theme" },
    { path: "themes.my-theme.name", value: "My Theme" },
    { path: "themes.my-theme.base", value: "dark" },
    { path: "themes.my-theme.tokens.global.accent", value: "#111111" },
  ], 1000)
  return resolvedPersonDoc(updated)
}

function largeSource(): ThemeSource {
  const global: Record<string, string> = {}
  for (let i = 0; i < 40; i += 1) global[`tok-${i}`] = `#${String(i).padStart(6, "0")}`
  const panes: Record<string, string> = {}
  for (let i = 0; i < 20; i += 1) panes[`key-${i}`] = `#a${String(i).padStart(5, "0")}`
  return {
    base: "light",
    tokens: { global, services: { panes } },
  }
}

test("buildCreateThemeWrites and buildSaveBuiltInAsNewThemeWrites avoid Object.entries tuple churn and unnecessary write copies", () => {
  const doc = baseDoc()
  const source = largeSource()
  const origEntries = Object.entries
  let entriesCalls = 0
  Object.entries = ((value: object) => {
    entriesCalls += 1
    return origEntries(value)
  }) as typeof Object.entries

  try {
    const created = buildCreateThemeWrites(doc, {
      name: "Ocean Breeze",
      fromId: "original",
      resolvedFrom: source,
    })
    assert.equal(created.ok, true)
    assert.equal(entriesCalls, 0, "assembleThemeWrites must iterate token/override records without Object.entries tuple arrays")

    const noOverridesDoc: ResolvedPersonDoc = {
      ...doc,
      appearance: { active: "neutral", overrides: {} },
    }
    const saved = buildSaveBuiltInAsNewThemeWrites(noOverridesDoc, {
      builtInId: "neutral",
      name: "Calm Neutral",
      resolvedFrom: source,
    })
    assert.equal(saved.ok, true)
    assert.equal(entriesCalls, 0)
  } finally {
    Object.entries = origEntries
  }
})
