// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { phoneShellStyles } from "./phone-shell-styles.js"

test("phone Agents Panel keeps time labels uncut ([data-has-time=true] width: auto) and paints rows 1-8 on Frame 1", () => {
  assert.match(
    phoneShellStyles,
    /\.agents-panel\[data-phone-start-panel\]\s+:where\(\.room-agent-primary\[data-idle-dot="true"\]\)\s*>\s*\.room-agent-state:not\(\[data-has-time="true"\]\)\s*\{\s*width:\s*var\(--density-row-compact\);/,
    "dot-only width constraint must exclude rows with a time label so '3m' never truncates to '3..'",
  )
  assert.match(
    phoneShellStyles,
    /\.agents-panel\[data-phone-start-panel\]\s+\.room-agent-state\[data-has-time="true"\]\s*\{\s*width:\s*auto;\s*min-width:\s*var\(--density-row-compact\);\s*flex:\s*none;\s*\}/,
    "time-bearing agent state must expand to fit its full text label",
  )
  assert.match(
    phoneShellStyles,
    /\.agents-panel\[data-phone-start-panel\]\s+\.agents-item:nth-child\(n \+ 9\)\s*\{\s*content-visibility:\s*auto;/,
    "content-visibility: auto must apply only from row 9 onward so rows 1-8 always paint on Frame 1 with their header",
  )
  assert.doesNotMatch(
    phoneShellStyles,
    /\.agents-panel\[data-phone-start-panel\]\s+\.agents-item\s*\{\s*content-visibility:\s*auto;/,
    "must not apply content-visibility: auto to the first 8 rows inside the sliding Start drawer",
  )
})
