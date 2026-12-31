// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Overview, Desks and Shortcuts sheets read as the prototype draws them after the token pass (review P3 @ 4ef8b396e3): the serif
// headings, the monospace key bindings, the minimized window's brown status and the sheet widths (920, 960 and 620 px at the defaults).
import assert from "node:assert/strict"
import test from "node:test"
import { tokens } from "@chariox/terminal-os-model"

import { overviewStyles } from "./overview-styles.js"

const defaults = new Map(tokens.map(token => [token.name, token.default]))
/** A declaration of a rule in the overview sheet. */
function declared(selector: string, property: string): string {
  const at = overviewStyles.indexOf(`${selector} {`)
  assert.ok(at >= 0, `${selector} is in the overview sheet`)
  const rule = overviewStyles.slice(at, overviewStyles.indexOf("}", at))
  const value = new RegExp(`[{;]\\s*${property}:\\s*([^;]+);`).exec(rule)?.[1]
  assert.ok(value, `${selector} declares ${property}`)
  return value.trim()
}
/** The px a `min(calc(...), 94vw)` width resolves to at the token defaults, on a wide screen. */
function widthPx(value: string): number {
  const inner = /^min\(calc\((.+)\), 94vw\)$/.exec(value)?.[1]
  assert.ok(inner, value)
  const arithmetic = inner.replace(/var\(--([\w-]+)\)/g, (_, name: string) => String(Number.parseFloat(defaults.get(name) ?? "NaN")))
  assert.match(arithmetic, /^[\d\s+*/().-]+$/)
  return Math.round(Function(`return (${arithmetic})`)() as number)
}

test("Overview and Shortcuts headings are the serif, key bindings monospace, as in the prototype", () => {
  assert.equal(declared(".terminal-os .overview-sheet h2, .terminal-os .shortcut-sheet h2", "font-family"), "var(--serif-font)")
  assert.match(defaults.get("serif-font") ?? "", /^"Newsreader", Georgia, serif$/)
  assert.equal(declared(".terminal-os .key-binding", "font-family"), "var(--mono-font)")
  assert.match(defaults.get("mono-font") ?? "", /monospace$/)
})

test("a minimized window's status keeps its own brown, not the accent", () => {
  assert.equal(declared(".terminal-os .window-card.minimized .window-status", "color"), "color-mix(in srgb, var(--accent) 80%, var(--ink))")
})

test("the sheets keep the prototype's widths at the default tokens", () => {
  assert.equal(widthPx(declared(".terminal-os .overview-sheet", "width")), 920)
  assert.equal(widthPx(declared(".terminal-os .desk-overview-sheet", "width")), 960)
  assert.equal(widthPx(declared(".terminal-os .shortcut-sheet", "width")), 620)
})

test("window cards clamp their column and wrap narrow title + status badge so phone cards never clip text or badges", () => {
  assert.equal(declared(".terminal-os .window-card", "grid-template-columns"), "minmax(0, 1fr)")
  assert.equal(declared(".terminal-os .window-card", "overflow"), "hidden")
  assert.equal(declared(".terminal-os .window-card-title", "min-width"), "0")
  assert.equal(declared(".terminal-os .window-status", "flex"), "0 0 auto")
  assert.equal(declared(".terminal-os .window-status", "white-space"), "nowrap")
  const mediaIdx = overviewStyles.indexOf("@media (max-width: 700px)")
  assert.notEqual(mediaIdx, -1, "overviewStyles includes a phone <= 700px media rule")
  const phoneBlock = overviewStyles.slice(mediaIdx)
  assert.match(phoneBlock, /\.window-card-title\s*\{[^}]*flex-wrap:\s*wrap/, "phone window cards wrap title + status badge onto separate lines")
  assert.match(phoneBlock, /\.window-status\s*\{[^}]*margin-left:\s*0/, "phone status badge aligns cleanly at the start of its wrapped row")
})
