// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { environmentStyles } from "./environment-styles.js"

test("row 2698: phone Environment controls meet 44px touch targets without :has()", () => {
  const phone = /@media \(max-width: 700px\) \{([\s\S]*?)\n\}/.exec(environmentStyles)?.[1]
  assert.ok(phone, "environmentStyles defines a @media (max-width: 700px) block")
  assert.match(phone, /var\(--touch-target\)/, "phone block uses --touch-target")
  assert.match(phone, /\.env-row/, "phone block widens the .env-row remove track")
  assert.match(phone, /\.env-cell-remove\s+\.window-action/, "phone block sizes row remove buttons")
  assert.match(phone, /\.env-cell-status\s+\.env-import/, "phone block sizes row import/accept buttons")
  assert.match(phone, /\.ui-input\.ui-input\.ui-input/, "phone block overrides utility input specificity")
  assert.match(phone, /\.ui-select\.ui-select/, "phone block overrides utility select specificity")
  assert.match(phone, /\.button-secondary\.button-secondary/, "phone block overrides utility secondary button specificity")
  assert.match(phone, /\.button-compact\.button-compact/, "phone block overrides utility compact button specificity")
  assert.match(phone, /\.button-inverted\.button-inverted/, "phone block overrides utility inverted button specificity")
  assert.doesNotMatch(phone, /:has\(/, "phone block uses no :has() selectors")
})
