// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { renderToStaticMarkup } from "react-dom/server"
import { Switch } from "../design-system/Switch.js"
import { materialSurfaces } from "./material-surface-styles.js"
import { phoneQuickStyles } from "./phone-quick-styles.js"
import { phoneServiceStyles } from "./phone-service-styles.js"
import { terminalOsStyles } from "./styles.js"

test("shared Switch markup (input[type=checkbox][role=switch]) is styled as a Chariox switch everywhere", () => {
  const markup = renderToStaticMarkup(<Switch aria-label="Location" checked={false} onChange={() => {}} />)
  assert.match(markup, /type="checkbox"/)
  assert.match(markup, /role="switch"/)

  const roleSwitchPattern = /:is\(\.device-switch,\s*input\[type="checkbox"\]\[role="switch"\]\)/
  assert.match(terminalOsStyles, roleSwitchPattern, "terminalOsStyles must style input[type=checkbox][role=switch] as a Chariox switch")
  assert.match(phoneQuickStyles, roleSwitchPattern, "phoneQuickStyles must style input[type=checkbox][role=switch] on phone")
  assert.match(materialSurfaces, roleSwitchPattern, "materialSurfaces must style unchecked input[type=checkbox][role=switch] in Opal/glass themes")
})

test("phone Settings touch targets cover Apps actions, Accounts options, and management row buttons at >= --touch-target", () => {
  assert.doesNotMatch(
    phoneServiceStyles,
    /button:not\(\.settings-app-action\)/,
    "phone Settings must not exempt .settings-app-action buttons from min-height: var(--touch-target)",
  )
  assert.doesNotMatch(
    phoneServiceStyles,
    /\.settings-kernel-management-row\s*>\s*button[^{]*\{\s*min-height:\s*var\(--density-row\)/,
    "phone Settings management-row buttons must not shrink below var(--touch-target)",
  )
  assert.match(
    phoneServiceStyles,
    /\.settings-shell\s+:is\(\.nav-row-trailing-action,\s*\.settings-app-more\)\s*\{[^}]*min-width:\s*var\(--touch-target\)/,
    "phone Settings trailing options buttons (.nav-row-trailing-action, .settings-app-more) must be at least var(--touch-target) wide",
  )
})
