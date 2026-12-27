// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { createElement } from "react"
import { renderToStaticMarkup } from "react-dom/server"
import { skillsStyles } from "./skills-styles.js"
import { InstallForm } from "./skills-forms.js"

test("row 2700: phone Skills controls meet 44px touch targets without :has()", () => {
  const phone = /@media \(max-width: 700px\) \{([\s\S]*?)\n\}/.exec(skillsStyles)?.[1]
  assert.ok(phone, "skillsStyles defines a @media (max-width: 700px) block")
  assert.match(phone, /var\(--touch-target\)/, "phone block uses --touch-target")
  assert.match(phone, /\.skills-row-main/, "phone block sizes .skills-row-main")
  assert.match(phone, /\.skills-row\s*>\s*\.window-action/, "phone block sizes row overflow buttons")
  assert.match(phone, /\.skills-group-head\s*>\s*\.window-action/, "phone block sizes package overflow buttons")
  assert.match(phone, /\.ui-select\.ui-select\.ui-select-compact/, "phone block overrides compact select specificity")
  assert.match(phone, /\.button-inverted\.button-compact\.button-compact/, "phone block overrides compact inverted button specificity")
  assert.match(phone, /\.ui-input\.ui-input\.ui-input/, "phone block overrides utility input specificity")
  assert.doesNotMatch(phone, /:has\(/, "phone block uses no :has() selectors")
})

test("row 2700: InstallForm source input renders a visible placeholder hint", () => {
  const html = renderToStaticMarkup(createElement(InstallForm, {
    catalog: { kind: "catalog", revision: 1, packages: [], skills: [], native: [], metadata_budget_percent: 0 },
    scope: { kind: "chariox" },
    disabled: false,
    preset: { kind: "install", packageId: null },
    stage: () => {},
  }))
  assert.match(html, /aria-label="Absolute folder on the machine"[^>]*placeholder="\/path\/to\/skill-folder"|placeholder="\/path\/to\/skill-folder"[^>]*aria-label="Absolute folder on the machine"/)
})
