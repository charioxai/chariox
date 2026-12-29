// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { overviewStyles } from "./overview-styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"

test("phone Start drawer, Apps search, and narrow Desk Overview delete button use var(--touch-target)", () => {
  assert.match(
    phoneShellStyles,
    /\.agents-panel\[data-phone-start-panel\] \[data-start-back\] \{[^}]*min-width: var\(--touch-target\);[^}]*min-height: var\(--touch-target\)/,
    "Phone Start drawer Back button uses var(--touch-target)",
  )
  assert.match(
    phoneShellStyles,
    /\.agents-panel\[data-phone-start-panel\] \.agents-search \{[^}]*min-height: var\(--touch-target\)/,
    "Phone Start drawer Search input uses var(--touch-target)",
  )
  assert.match(
    phoneShellStyles,
    /\.agents-panel\[data-phone-start-panel\] :is\(\.agents-filter, \.agents-new-room, \.assistants-machine-chip\) \{[^}]*min-height: var\(--touch-target\)/,
    "Phone Start drawer Filter, New Room, and Assistants machine chip use var(--touch-target)",
  )
  assert.match(
    phoneShellStyles,
    /\.apps-launcher-sheet\[data-phone-sheet\] > \.command-search \{[^}]*min-height: var\(--touch-target\)/,
    "Phone Apps launcher search input uses var(--touch-target)",
  )
  assert.match(
    overviewStyles,
    /@media \(max-width: 42\.5rem\) \{[\s\S]*\.desk-delete-button \{[^}]*width: var\(--touch-target\); height: var\(--touch-target\)/,
    "Narrow Desk Overview delete button uses var(--touch-target)",
  )
})
