// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Batch 6 (#31 Settings -> Apps & #33 Settings -> Skills): phone action controls must meet the 44px touch target.
import test from "node:test"
import assert from "node:assert/strict"
import { phoneServiceStyles } from "./phone-service-styles.js"

test("phone Settings > Apps action buttons and menu triggers meet the 44px touch target", () => {
  assert.match(
    phoneServiceStyles,
    /\.settings-shell\s+\.settings-app-action\.settings-app-action\s*\{[^}]*height:\s*auto;\s*min-height:\s*var\(--touch-target\);/,
    "Settings > Apps Open/Restart/Sign out buttons must grow to var(--touch-target) on phone viewports",
  )
  assert.match(
    phoneServiceStyles,
    /\.settings-shell\s+\.settings-app-more\.settings-app-more\s*\{[^}]*width:\s*var\(--touch-target\);\s*min-width:\s*var\(--touch-target\);/,
    "Settings > Apps row menu trigger must be at least var(--touch-target) wide on phone viewports",
  )
})

test("phone Settings > Skills row menu trigger column and button meet the 44px touch target", () => {
  assert.match(
    phoneServiceStyles,
    /\.skills-design\s+:is\(\.skills-row,\.skills-group-head\)\s*\{[^}]*grid-template-columns:[^;]*var\(--touch-target\);/,
    "Skills row action column must widen to var(--touch-target) on phone viewports",
  )
  assert.match(
    phoneServiceStyles,
    /\.skills-design\s+:is\(\.skills-row,\.skills-group-head\)\s*>\s*\.window-action\s*\{[^}]*width:\s*var\(--touch-target\);\s*min-width:\s*var\(--touch-target\);/,
    "Skills row action button must be var(--touch-target) wide on phone viewports",
  )
})
