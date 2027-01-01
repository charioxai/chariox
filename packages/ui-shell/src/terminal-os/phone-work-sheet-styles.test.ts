// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { structure } from "@chariox/terminal-os-model"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"
import { materialSurfaces } from "./material-surface-styles.js"

test("phone sheet rules that apply outside .terminal-os use only :root structure variables", () => {
  const rootConstants = new Set(Object.keys(structure).map(name => `var(--${name})`))
  const rules = [...phoneWorkSheetStyles.matchAll(/([^{}]+)\{([^{}]*)\}/g)].filter(rule => !rule[1]!.includes(".terminal-os"))
  assert.ok(rules.some(rule => rule[1]!.includes("dialog.ds-modal")))
  for (const [, selector, body] of rules) {
    assert.deepEqual((body!.match(/var\(--[\w-]+\)/g) ?? []).filter(variable => !rootConstants.has(variable)), [], selector!.trim())
  }
})

test("row 2989: phone sheets stay solid over cards behind them even when [data-look] defines translucent --lens/--mist", () => {
  assert.match(
    phoneWorkSheetStyles,
    /\.terminal-os\[data-look\] \.shell \.shell-overlay\[data-has-phone-sheet="true"\] > \[data-phone-sheet\][\s\S]*?\.terminal-os\[data-look\] \.shell \[data-phone-sheet\] > \.phone-sheet-controls\s*\{\s*background:\s*var\(--tint,\s*var\(--panel\)\);\s*backdrop-filter:\s*none;/,
  )
})

test("phone sheet Back bar does not inherit rounded button corners or top-shine shadow from materialSurfaces", () => {
  assert.doesNotMatch(
    materialSurfaces,
    /\.phone-sheet-controls/,
    "materialSurfaces must not apply --button-curve or --glass-shine-top to .phone-sheet-controls inside [data-phone-sheet]",
  )
})
