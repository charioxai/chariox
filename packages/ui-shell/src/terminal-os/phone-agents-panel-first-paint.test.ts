// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { phoneShellStyles } from "./phone-shell-styles.js"

test("phone Agents Panel keeps time labels uncut ([data-has-time=true] width: auto) and paints rows 1-8 on Frame 1", () => {
  assert.match(
    phoneShellStyles,
    /\.agents-panel\[data-phone-start-panel\]\s+\.room-agent-primary\[data-idle-dot="true"\]\s*\{\s*--room-agent-state-width:\s*var\(--density-row-compact\);/,
    "idle-dot rows set compact state width via --room-agent-state-width",
  )
  assert.match(
    phoneShellStyles,
    /\.agents-panel\[data-phone-start-panel\]\s+\.room-agent-state\[data-has-time="true"\]\s*\{\s*width:\s*auto;\s*min-width:\s*var\(--density-row-compact\);\s*flex:\s*none;\s*\}/,
    "time-bearing agent state must override width/flex so '3m' never truncates to '3..'",
  )
  assert.match(
    phoneShellStyles,
    /\.agents-panel\[data-phone-start-panel\]\s+\.agents-item\s*\{\s*content-visibility:\s*auto;\s*contain-intrinsic-size:/,
    "off-screen rows keep content-visibility: auto and contain-intrinsic-size (Wave 15)",
  )
  assert.match(
    phoneShellStyles,
    /\.agents-panel\[data-phone-start-panel\]\s+\.agents-item:nth-child\(-n \+ 8\)\s*\{\s*content-visibility:\s*visible;\s*\}/,
    "first 8 rows override content-visibility to visible so they always paint on Frame 1 with their header",
  )
})
