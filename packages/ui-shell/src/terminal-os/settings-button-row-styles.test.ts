// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1529: the glass bar belongs to the buttons at the foot of a dialog. Buttons between the rows of a Settings page have none.
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { materialSurfaces } from "./material-surface-styles.js"

test("only a dialog's buttons sit on a glass bar, not those on a Settings page", () => {
  const { document } = new JSDOM(`<style>${materialSurfaces}</style><div class="terminal-os" data-look="opal"><div class="shell">
    <section class="settings-shell"><div class="dialog-actions" id="page"></div></section>
    <div class="phone-service-section" role="dialog"><div class="dialog-actions" id="phone-page"></div></div>
    <div class="app-popup" role="dialog"><div class="dialog-actions" id="popup"></div></div>
  </div></div>`).window
  const bars = [...document.styleSheets[0]!.cssRules].filter(rule => rule.cssText.includes("--glass-shine-top") && rule.cssText.includes(".dialog-actions")) as CSSStyleRule[]
  assert.equal(bars.length, 1)
  const onBar = (id: string) => document.getElementById(id)!.matches(bars[0]!.selectorText)
  assert.deepEqual([onBar("popup"), onBar("page"), onBar("phone-page")], [true, false, false])
})
