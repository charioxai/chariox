// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Batch 7 (#50 UsageLimitStripe & AgentUsageMenu): wrap actions cleanly and meet 44px touch targets on phone viewports.
import test from "node:test"
import assert from "node:assert/strict"
import { phoneShellStyles } from "./phone-shell-styles.js"

test("phone UsageLimitStripe wraps action buttons and meets 44px touch targets", () => {
  assert.match(
    phoneShellStyles,
    /\.agent-work-item\[data-work-choice="true"\]\s*\{[^}]*grid-template-columns:\s*auto\s+minmax\(0,\s*1fr\);/,
    "phone work-choice items stack actions on a full-width second row even outside a container query",
  )
  assert.match(
    phoneShellStyles,
    /\.agent-work-item\[data-work-choice="true"\]\s+\.work-actions\s*\{[^}]*grid-column:\s*1\s*\/\s*-1;[^}]*flex-wrap:\s*wrap;/,
    "phone work-choice action buttons wrap cleanly instead of clipping past the viewport edge",
  )
  assert.match(
    phoneShellStyles,
    /\.agent-work-item\[data-usage-limit-stripe\]\s+\.work-actions\s+button\s*\{[^}]*height:\s*auto;\s*min-height:\s*var\(--touch-target\);/,
    "phone UsageLimitStripe buttons reach var(--touch-target)",
  )
})

test("phone AgentUsageMenu threshold input and Set/Clear buttons meet 44px touch targets", () => {
  assert.match(
    phoneShellStyles,
    /\.agent-usage-menu\s+\.agent-usage-alert-input\s*\{[^}]*min-height:\s*var\(--touch-target\);/,
    "phone AgentUsageMenu input reaches var(--touch-target)",
  )
  assert.match(
    phoneShellStyles,
    /\.agent-usage-menu\s+\.agent-usage-alert-btn\s*\{[^}]*min-height:\s*var\(--touch-target\);\s*min-width:\s*var\(--touch-target\);/,
    "phone AgentUsageMenu Set/Clear buttons reach var(--touch-target)",
  )
})
