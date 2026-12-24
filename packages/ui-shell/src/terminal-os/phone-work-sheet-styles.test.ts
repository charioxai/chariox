// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { structure } from "@chariox/terminal-os-model"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"

test("phone sheet rules that apply outside .terminal-os use only :root structure variables", () => {
  const rootConstants = new Set(Object.keys(structure).map(name => `var(--${name})`))
  const rules = [...phoneWorkSheetStyles.matchAll(/([^{}]+)\{([^{}]*)\}/g)].filter(rule => !rule[1]!.includes(".terminal-os"))
  assert.ok(rules.some(rule => rule[1]!.includes("dialog.ds-modal")))
  for (const [, selector, body] of rules) {
    assert.deepEqual((body!.match(/var\(--[\w-]+\)/g) ?? []).filter(variable => !rootConstants.has(variable)), [], selector!.trim())
  }
})
