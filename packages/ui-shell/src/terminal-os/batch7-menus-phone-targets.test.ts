// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Batch 7 (#45 Workspace editor, #46 Notification source search, #47 Agent trigger menu): phone 44px touch targets.
import test from "node:test"
import assert from "node:assert/strict"
import { notificationMenuStyles } from "./notification-menu-styles.js"
import { promptBarStyles } from "./prompt-bar-styles.js"

test("phone Notification Source search and Agent Trigger fields meet 44px touch targets", () => {
  assert.match(
    notificationMenuStyles,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.notification-source-menu\s+\.notification-source-search\s*\{[^}]*min-height:\s*var\(--touch-target\);/,
    "Notification source search input must reach var(--touch-target) on phone",
  )
  assert.match(
    notificationMenuStyles,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.agent-trigger-menu\s+:is\(input:not\(\[type=checkbox\]\),\s*select,\s*summary,\s*button\),\s*\.terminal-os\s+\.agent-trigger-menu\s+\.ui-input\.ui-input\.ui-input\s*\{[^}]*height:\s*auto;\s*min-height:\s*var\(--touch-target\);/,
    "Agent trigger inputs (including .ui-input.ui-input.ui-input), selects, summary, and buttons must reach var(--touch-target) on phone",
  )
})

test("phone Prompt Workspace editor input meets 44px touch target", () => {
  assert.match(
    promptBarStyles,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.prompt-bar\s+\.prompt-setting-workspace\.editing\s*\{[^}]*min-height:\s*var\(--touch-target\);/,
    "Workspace editor wrapper must reach var(--touch-target) on phone",
  )
  assert.match(
    promptBarStyles,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.prompt-bar\s+\.prompt-setting-workspace\.editing\s+input\s*\{[^}]*min-height:\s*var\(--touch-target\);/,
    "Workspace editor input must reach var(--touch-target) on phone",
  )
})
