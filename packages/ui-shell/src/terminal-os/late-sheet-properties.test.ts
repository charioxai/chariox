// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The rules the first sheets gave up to the late sheets (row 883: the overview, carry, tab arrangement, interaction card and
// Settings sheets load with their chunk) keep every property they had: a late rule may change a value, never drop one
// (review P2 @ d7d10b003d: the Keyboard shortcuts list lost its scroll and clipped the lower bindings).
import assert from "node:assert/strict"
import test from "node:test"

import { carryStyles } from "./carry-styles.js"
import { interactionCardStyles } from "./interaction-card-styles.js"
import { overviewStyles } from "./overview-styles.js"
import { settingsWindowStyles } from "./settings-window-styles.js"
import { tabArrangementStyles } from "./tab-arrangement-styles.js"

const sheets = { carryStyles, interactionCardStyles, overviewStyles, settingsWindowStyles, tabArrangementStyles } as const

/** The declarations of every top-level rule with exactly `selector` in `css`, later ones over earlier ones. */
function declared(css: string, selector: string): Map<string, string> {
  const found = new Map<string, string>()
  const wanted = selector.replace(/\s+/g, " ").trim()
  for (const match of css.matchAll(/(?:^|\n)\s*([^{}@\n][^{}@]*?)\s*\{([^{}]*)\}/g)) {
    if (match[1]!.replace(/\s+/g, " ").trim() !== wanted) continue
    for (const declaration of match[2]!.split(";")) {
      const colon = declaration.indexOf(":")
      if (colon > 0) found.set(declaration.slice(0, colon).trim(), declaration.slice(colon + 1).trim())
    }
  }
  return found
}

// Each rule the first sheets dropped (d7d10b003d), the late sheet that now holds it, and the properties it had there.
const moved: readonly (readonly [keyof typeof sheets, string, readonly string[]])[] = [
  ["overviewStyles", ".terminal-os .window-card > strong", ["margin-top"]],
  ["overviewStyles", ".terminal-os .window-card > small", ["overflow", "color", "text-overflow", "white-space"]],
  ["overviewStyles", ".terminal-os .shortcut-list", ["flex", "min-height", "overflow", "padding"]],
  ["overviewStyles", ".terminal-os .shortcut-row", ["display", "min-height", "align-items", "justify-content", "gap", "margin-inline", "padding-inline", "border-bottom", "border-bottom-color", "border-radius"]],
  ["overviewStyles", ".terminal-os .key-binding", ["height", "padding", "border", "border-radius", "background", "color", "font-weight", "cursor"]],
  ["overviewStyles", ".terminal-os .shortcut-help", ["flex", "margin", "padding", "border-top", "color"]],
  ["tabArrangementStyles", ".terminal-os .tab-arrangement-popover", ["cursor"]],
  ["settingsWindowStyles", ".terminal-os .settings-shell > .room-workspace", ["background"]],
  ["settingsWindowStyles", ".terminal-os .settings-shell .inner-panel-tabs button", ["text-transform"]],
  ["settingsWindowStyles", ".terminal-os .settings-view", ["overflow"]],
  ["settingsWindowStyles", ".terminal-os .settings-window", ["display", "grid-template-columns", "gap", "align-content", "padding", "color"]],
  ["settingsWindowStyles", ".terminal-os .settings-window > :not(dialog)", ["min-width", "max-width"]],
  ["settingsWindowStyles", ".terminal-os .settings-window-title", ["margin", "color", "font-weight"]],
  ["settingsWindowStyles", ".terminal-os .settings-window-section", ["margin", "color", "font-weight"]],
  ["settingsWindowStyles", ".terminal-os .settings-window > .settings-window-section:not(:first-child)", ["margin-top"]],
  ["settingsWindowStyles", ".terminal-os .settings-window-rule", ["margin", "border", "border-top"]],
  ["settingsWindowStyles", ".terminal-os .settings-shell .inner-panel-tabs", ["align-content", "grid-auto-rows", "overflow-y"]],
  ["settingsWindowStyles", ".terminal-os .settings-shell .inner-panel-tabs button", ["text-transform"]],
  ["settingsWindowStyles", ".terminal-os .settings-shell .inner-panel-tabs .settings-window-rule", ["margin"]],
  ["settingsWindowStyles", ".terminal-os .settings-sidebar-group", ["padding", "font-weight", "overflow", "text-overflow", "white-space"]],
  ["settingsWindowStyles", ".terminal-os .settings-window > small.nav-row-count, .terminal-os .settings-kernels > small.nav-row-count", ["color"]],
  ["settingsWindowStyles", ".terminal-os .settings-window > .nav-row-primary .icon:last-child, .terminal-os .settings-window :is(.nav-row-compact, [data-menu-anchor], .settings-account-add) > .icon", ["width", "height", "color"]],
  ["settingsWindowStyles", ".terminal-os .settings-window > .nav-row-primary .icon:last-child", ["margin-left"]],
  ["settingsWindowStyles", ".terminal-os [data-dictation-settings] .nav-row-compact + .settings-window-rule", ["display"]],
  ["overviewStyles", ".terminal-os .shortcut-sheet [role=\"alert\"]", ["color"]],
  ["carryStyles", ".terminal-os .carry-token", ["pointer-events", "cursor"]],
  ["carryStyles", ".terminal-os .carry-token-close", ["position", "top", "right", "display", "width", "height", "place-items", "padding", "border", "border-radius", "background", "color", "cursor", "opacity", "transition"]],
  ["carryStyles", ".terminal-os .carry-token-close .icon", ["width", "height"]],
  ["carryStyles", ".terminal-os .carry-token:hover .carry-token-close, .terminal-os .carry-token:focus-within .carry-token-close", ["opacity"]],
]

test("the Keyboard shortcuts list scrolls inside its sheet: the lazy .shortcut-list grows, can shrink and scrolls", () => {
  const list = declared(overviewStyles, ".terminal-os .shortcut-list")
  assert.equal(list.get("flex"), "1 1 auto")
  assert.equal(list.get("min-height"), "0")
  assert.equal(list.get("overflow"), "auto")
})

test("no rule moved to a late sheet lost a property it had in the first sheets", () => {
  const lost = moved.flatMap(([sheet, selector, properties]) => {
    const late = declared(sheets[sheet], selector)
    return properties.filter(property => !late.has(property)).map(property => `${sheet} ${selector} { ${property} }`)
  })
  assert.deepEqual(lost, [])
})
