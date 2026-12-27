// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { machinesStyles } from "./machines/machines-styles.js"
import { uninstallAppConfirmStyles } from "./uninstall-app-confirm-styles.js"

test("row 2723: phone Uninstall App sheet and Machines confirmation/creation controls meet 44px touch targets without :has()", () => {
  const uninstallPhone = /@media \(max-width: 700px\) \{([\s\S]*?)\n\}/.exec(uninstallAppConfirmStyles)?.[1]
  assert.ok(uninstallPhone, "uninstallAppConfirmStyles defines a @media (max-width: 700px) block")
  assert.match(uninstallPhone, /\.uninstall-app-checkbox[^}]*min-height:\s*var\(--touch-target\)/, "raises Uninstall App checkbox row to 44px")
  assert.match(uninstallPhone, /\.dialog-actions\s*>\s*button[^}]*min-height:\s*var\(--touch-target\)/, "raises Uninstall App actions to 44px")
  assert.doesNotMatch(uninstallPhone, /:has\(/, "uninstallAppConfirmStyles phone block uses no :has()")

  const machinesMedia = [...machinesStyles.matchAll(/@media \(max-width: 700px\) \{([\s\S]*?)\n\}/g)]
  const machinesPhone = machinesMedia.at(-1)?.[1]
  assert.ok(machinesPhone, "machinesStyles defines a trailing @media (max-width: 700px) block")
  assert.match(machinesPhone, /\.health-confirmation/, "covers .health-confirmation actions")
  assert.match(machinesPhone, /\.pane-machine-creation-actions/, "covers .pane-machine-creation-actions buttons")
  assert.doesNotMatch(machinesPhone, /:has\(/, "machinesStyles phone block uses no :has()")
})
