// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { materialStyles } from "./material-styles.js"
import { phoneTypeStyles } from "./phone-type-styles.js"
import { settingsWindowStyles } from "./settings-window-styles.js"

test("Row 2639: phone Settings page titles share the 24px titleLarge scale while subheadings stay body size", () => {
  const { document } = new JSDOM(`<style>${phoneTypeStyles}</style><div class="terminal-os"><div class="shell">
    <div class="settings-window">
      <h3 class="settings-window-section" id="page-title">Accounts</h3>
      <div class="settings-account-group-head"><h3 class="settings-window-section" id="provider-sub">Antigravity</h3></div>
      <h3 class="settings-window-section" id="later-section">Phone calls</h3>
    </div>
  </div></div>`).window
  const media = [...document.styleSheets[0]!.cssRules].find(r => r.cssText.includes("max-width: 700px")) as CSSMediaRule
  const titleRule = [...media.cssRules].find(r => r.cssText.includes("24px")) as CSSStyleRule
  assert.ok(titleRule, "phoneTypeStyles has a 24px large title rule")
  assert.equal(document.getElementById("page-title")!.matches(titleRule.selectorText), true, "top-level Settings page h3 must match 24px title rule")
  assert.equal(document.getElementById("provider-sub")!.matches(titleRule.selectorText), false, "nested provider subheading must not be promoted to 24px")
  assert.equal(document.getElementById("later-section")!.matches(titleRule.selectorText), false, "subsequent h3 section heading must not be promoted to 24px")
})

test("Row 2639: phone Customize page promotes its header title to 24px without promoting its first group heading", () => {
  const { document } = new JSDOM(`<style>${phoneTypeStyles}</style><div class="terminal-os"><div class="shell">
    <div class="settings-window workflow-settings appearance-page customize-page">
      <div class="customize-title">
        <h3 class="settings-window-section kernel-choice-name" id="customize-title">Everything</h3>
      </div>
      <h3 class="settings-window-section" id="customize-group-first">Surfaces</h3>
      <h3 class="settings-window-section" id="customize-group-second">Text</h3>
    </div>
  </div></div>`).window
  const media = [...document.styleSheets[0]!.cssRules].find(r => r.cssText.includes("max-width: 700px")) as CSSMediaRule
  const titleRule = [...media.cssRules].find(r => r.cssText.includes("24px")) as CSSStyleRule
  assert.ok(titleRule, "phoneTypeStyles has a 24px large title rule")
  assert.equal(document.getElementById("customize-title")!.matches(titleRule.selectorText), true, "Customize header title must match 24px title rule")
  assert.equal(document.getElementById("customize-group-first")!.matches(titleRule.selectorText), false, "Customize first group heading must not be promoted to 24px")
  assert.equal(document.getElementById("customize-group-second")!.matches(titleRule.selectorText), false, "Customize later group heading must not be promoted to 24px")
})

test("Row 2639: bottom-bordered Settings rows clear border-radius in Opal themes and Apps signed-in-sites note adds top spacing", () => {
  assert.match(
    settingsWindowStyles,
    /:is\(\.settings-kernel-management-row,\s*\.settings-terminal-management-row\)\s*\{[^}]*border-radius:\s*0/,
    "management rows with border-bottom must clear border-radius so dividers stay straight",
  )
  assert.match(
    materialStyles,
    /\[data-dictation-settings\],\s*\[data-call-agent-settings\]\)\s*\.nav-row-compact[^{]*\{[^}]*border-radius:\s*0/,
    "Opal materialStyles must keep border-radius: 0 on flat bottom-bordered Voice/Apps Settings rows",
  )
  assert.match(
    settingsWindowStyles,
    /\[data-settings-browser-sites\]\s*>\s*small\.nav-row-count\s*\{[^}]*padding-top:/,
    "Settings > Apps signed-in-sites status note must have top spacing below the Browser row divider",
  )
})
