// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The stacking order the shell is drawn in, read from its own sheets: a carried agent (its token, floating panel and resize handle)
// stays above the dock and the agents panel it is dragged across, and the Desk arrangement popover above the windows
// (review P2 @ 4ef8b396e3: the tokenized values had put them at 100 and 20, under the dock's 150 and the panel's 140).
import assert from "node:assert/strict"
import test from "node:test"
import { layers } from "@chariox/terminal-os-model"

import { carryStyles } from "./carry-styles.js"
import { dockStyles } from "./dock-styles.js"
import { tabArrangementStyles } from "./tab-arrangement-styles.js"

/** The z-index a rule declares, with the layer constants and calc() arithmetic resolved as the browser resolves them. */
function zIndexOf(sheet: string, selector: string): number {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&").replace(/ \\\{$/, "\\s*\\{")
  const match = new RegExp(escaped).exec(sheet)
  assert.ok(match !== null, `${selector} is in its sheet`)
  const at = match.index
  const value = /z-index:\s*([^;]+);/.exec(sheet.slice(at, sheet.indexOf("}", at)))?.[1]
  assert.ok(value, `${selector} declares a z-index`)
  const arithmetic = value.replace(/var\(--([\w-]+)\)/g, (_, name: string) => String((layers as Record<string, number>)[name] ?? NaN)).replace(/calc/g, "")
  assert.match(arithmetic, /^[\d\s+*/().-]+$/, `${selector}: ${value}`)
  return Function(`return (${arithmetic})`)() as number
}

test("a carried agent and the Desk arrangement popover stack above the dock and the agents panel, as before the token pass", () => {
  const dock = zIndexOf(dockStyles, ".terminal-os .dock {"), dockEdge = zIndexOf(dockStyles, ".terminal-os .dock-edge {"), panel = zIndexOf(dockStyles, ".terminal-os .agents-panel {")
  const carry = zIndexOf(carryStyles, ".terminal-os .carry-layer"), handle = zIndexOf(carryStyles, ".terminal-os .carry-resize-handle")
  const arrangement = zIndexOf(tabArrangementStyles, ".terminal-os .desk-arrangement-popover {")
  assert.equal(carry, 500, "the carry layer keeps 500, under its own options menus (510/520)")
  assert.ok(carry > dock && carry > dockEdge && carry > panel, `carry ${carry} over dock ${dock}, dock edge ${dockEdge} and agents panel ${panel}`)
  assert.equal(handle, 30, "the resize handle keeps 30 inside the carried panel")
  assert.equal(arrangement, 150, "the arrangement popover keeps 150")
})
